#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "integration test assertions")]

use super::support::StreamingWriter;
use crate::xslt_collected::CollectTransform as _;
use bytesbuf::mem::testing::FixedBlockMemory;
use bytesbuf::mem::{GlobalPool, Memory};
use bytesbuf::{BytesBuf, BytesView};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::StreamingTransformationOptions;
use exemel::xslt::{OutputFormat, TransformationItem, TransformationOptions};
use std::collections::BTreeMap;
use std::num::NonZero;
use std::sync::Mutex;

#[derive(Debug)]
struct TrackingMemory<M> {
    inner: M,
    reservations: Mutex<BTreeMap<usize, usize>>,
}

impl<M: Memory> TrackingMemory<M> {
    fn new(inner: M) -> Self {
        Self {
            inner,
            reservations: Mutex::new(BTreeMap::new()),
        }
    }

    fn owns(&self, view: &BytesView) -> bool {
        view.slices().all(|(slice, _)| {
            let start = slice.as_ptr() as usize;
            self.reservations
                .lock()
                .unwrap()
                .range(..=start)
                .next_back()
                .is_some_and(|(_, end)| start + slice.len() <= *end)
        })
    }
}

impl<M: Memory> Memory for TrackingMemory<M> {
    fn reserve(&self, min_bytes: usize) -> BytesBuf {
        let mut buffer = self.inner.reserve(min_bytes);
        {
            let mut write = buffer.begin_vectored_write(None);
            for (slice, _) in write.slices_mut() {
                let start = slice.as_ptr() as usize;
                self.reservations
                    .lock()
                    .unwrap()
                    .insert(start, start + slice.len());
            }
        }
        buffer
    }
}

fn collect(views: Vec<BytesView>) -> Vec<u8> {
    let mut output = Vec::new();
    for mut view in views {
        view.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    output
}

#[test]
fn dec10_initial_text_and_pi_targets_reserve_only_bounded_pieces() {
    #[derive(Debug)]
    struct Requests {
        pool: GlobalPool,
        sizes: Mutex<Vec<usize>>,
    }
    impl Memory for Requests {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            self.sizes.lock().unwrap().push(min_bytes);
            self.pool.reserve(min_bytes)
        }
    }
    let text = format!("a{}", "é".repeat(45_000));
    let source = Document::parse(StringEventReader::from_str(&format!(
        "<r><value>{text}</value></r>"
    )))
    .unwrap();
    for (instruction, expected) in [
        (
            r#"<xsl:value-of select="r/value"/>"#,
            format!("{text}<tail></tail>"),
        ),
        (
            r#"<out><xsl:processing-instruction name="{r/value}">data</xsl:processing-instruction></out>"#,
            format!("<out><?{text} data?></out><tail></tail>"),
        ),
    ] {
        let sheet = super::support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/">{instruction}<tail/></xsl:template></xsl:stylesheet>"#,
    )).unwrap();
        let memory = Requests {
            pool: GlobalPool::new(),
            sizes: Mutex::new(Vec::new()),
        };
        let mut driver = sheet.transform_with_options(
            &source,
            TransformationOptions::new()
                .without_work_limit()
                .with_output_chunk_size(NonZero::new(4096).unwrap()),
            &memory,
        );
        let mut actual = Vec::new();
        for item in &mut driver {
            let TransformationItem::Output(chunk) = item.unwrap() else {
                panic!("unexpected message or request");
            };
            assert!(chunk.len() <= 4096);
            actual.extend(chunk.to_vec());
        }
        assert!(
            memory
                .sizes
                .lock()
                .unwrap()
                .iter()
                .all(|&minimum| minimum <= 8192),
            "one text instruction reserved its whole result instead of bounded pieces"
        );
        let actual = String::from_utf8(actual).unwrap();
        let actual = actual.strip_prefix(r#"<?xml version="1.0"?>"#).unwrap();
        assert_eq!(actual, expected);
    }
}

#[test]
fn dec10_deferred_carriage_returns_use_the_later_html_method() {
    let whitespace = "&#13;".repeat(513);
    let sheet = super::support::compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><xsl:text>{whitespace}</xsl:text><html><body/></html></xsl:template></xsl:stylesheet>"#,
    )).unwrap();
    let source = Document::new().unwrap();
    let actual = sheet.collect_transform(&source).unwrap().into_output();
    assert_eq!(
        actual,
        format!("{}<html><body></body></html>", "\r".repeat(513))
    );
}

#[test]
fn navigator_owned_views_use_segmented_provider_and_outlive_every_input() {
    for method in ["xml", "html", "text"] {
        let expected;
        let mut views = Vec::new();
        {
            let memory = TrackingMemory::new(FixedBlockMemory::new(NonZero::new(3).unwrap()));
            let sheet = super::support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:output method="{method}" doctype-system="{}" cdata-section-elements="data"/>
                    <xsl:template match="/"><html attr="{{/r}}"><script><xsl:value-of select="/r"/></script>
                    <data><xsl:value-of select="/r"/></data><xsl:comment>c--d-</xsl:comment>
                    <xsl:processing-instruction name="pi">x?&gt;y</xsl:processing-instruction></html></xsl:template>
                </xsl:stylesheet>"#,
                "urn:doctype".repeat(600),
            ))
            .unwrap();
            let source = Document::parse(StringEventReader::from_str(
                &(format!("<r>{}</r>", "é&amp;&lt;]]&gt;&#13;".repeat(900))),
            ))
            .unwrap();
            let options = TransformationOptions::new()
                .without_work_limit()
                .with_output_chunk_size(NonZero::new(4096).unwrap());
            expected = sheet
                .collect_transform_with_options(&source, &options)
                .unwrap()
                .into_output();
            let mut driver = sheet.transform_with_options(&source, options, &memory);
            loop {
                match driver.next().transpose().unwrap() {
                    Some(TransformationItem::Output(view)) => {
                        assert!(!view.is_empty());
                        assert!(view.len() <= 4096);
                        assert!(memory.owns(&view));
                        views.push(view);
                    }
                    None => break,
                    Some(TransformationItem::Message(_)) => {}
                    Some(TransformationItem::Document(request)) => {
                        panic!("unexpected request: {}", request.location());
                    }
                }
            }
            assert!(
                views
                    .iter()
                    .any(|view| view.first_slice().len() < view.len())
            );
            assert_eq!(driver.next().transpose().unwrap(), None);
        };
        assert_eq!(collect(views), expected.as_bytes(), "{method}");
    }
}

const RECORD_SHEET: &str = r#"
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    <xsl:template match="/"><html><xsl:apply-templates select="items/item"/></html></xsl:template>
    <xsl:template match="item"><data><xsl:value-of select="value"/></data></xsl:template>
</xsl:stylesheet>"#;

#[test]
fn byte_and_event_drivers_preserve_owned_segmented_views_across_push_and_drop() {
    for format in [OutputFormat::Xml, OutputFormat::Html, OutputFormat::Text] {
        let mut byte_views = Vec::new();
        let mut event_views = Vec::new();
        let expected;
        {
            let memory = TrackingMemory::new(FixedBlockMemory::new(NonZero::new(1).unwrap()));

            let plan = super::support::compile_streaming(RECORD_SHEET).unwrap();
            let xml = format!(
                "<items><item><value>{}</value></item><item><value>last</value></item></items>",
                "é&amp;&lt;&gt;".repeat(800)
            );
            let mut output = Vec::new();
            plan.write_events(
                &mut StringEventReader::from_str(&xml),
                Some(format),
                &mut output,
            )
            .unwrap();
            expected = output;
            let mut bytes = plan
                .transform_bytes_with_options(
                    &StreamingTransformationOptions::new().with_output_format(format),
                    &memory,
                )
                .unwrap()
                .with_output_chunk_size(NonZero::new(4096).unwrap());
            assert!(
                memory.reservations.lock().unwrap().is_empty(),
                "factory produced output"
            );
            for input in xml.as_bytes().chunks(997) {
                for view in bytes.push(input).unwrap() {
                    let TransformationItem::Output(view) = view.unwrap() else {
                        panic!("unexpected message or document");
                    };
                    assert!(!view.is_empty() && view.len() <= 4096);
                    assert!(memory.owns(&view));
                    byte_views.push(view);
                }
            }
            {
                let mut operation = bytes.finish().unwrap();
                for view in operation.by_ref() {
                    let TransformationItem::Output(view) = view.unwrap() else {
                        panic!("unexpected message or document");
                    };
                    assert!(!view.is_empty() && view.len() <= 4096);
                    assert!(memory.owns(&view));
                    byte_views.push(view);
                }
                assert_eq!(operation.next(), None);
            };
            let mut events = plan
                .transform_events_with_options(
                    &StreamingTransformationOptions::new().with_output_format(format),
                    &memory,
                )
                .unwrap()
                .with_output_chunk_size(NonZero::new(4096).unwrap());
            let mut reader = StringEventReader::from_str(&xml);
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                for view in events.push(&event).unwrap() {
                    let TransformationItem::Output(view) = view.unwrap() else {
                        panic!("unexpected message or document");
                    };
                    assert!(!view.is_empty() && view.len() <= 4096);
                    assert!(memory.owns(&view));
                    event_views.push(view);
                }
            }
            events.finish().unwrap();
            assert!(
                byte_views
                    .iter()
                    .any(|view| view.first_slice().len() < view.len())
            );
            assert!(
                event_views
                    .iter()
                    .any(|view| view.first_slice().len() < view.len())
            );
        };
        assert_eq!(collect(byte_views), expected, "{format:?}");
        assert_eq!(collect(event_views), expected, "{format:?}");
    }
}

#[test]
fn transformation_items_compare_output_bytes_and_request_identity() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:message>notice</xsl:message><xsl:value-of select="/r"/>
        </xsl:template></xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r>retained output</r>")).unwrap();
    let global = GlobalPool::new();
    let segmented = FixedBlockMemory::new(NonZero::new(1).unwrap());
    let left = sheet
        .transform(&source, &global)
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    let right = sheet
        .transform(&source, &segmented)
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(left.len(), 2);
    assert_eq!(left, right);
    assert_ne!(left[0], left[1]);
    assert_ne!(left[1], left[0]);
    let replacement = Document::parse(StringEventReader::from_str("<r>different</r>")).unwrap();
    let different = sheet
        .transform(&replacement, &global)
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    assert_ne!(left[1], different[1]);

    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/><xsl:template match="/">
        <xsl:value-of select="document('same.xml')/r"/>
        </xsl:template></xsl:stylesheet>"#,
    )
    .unwrap();
    let mut first = sheet.transform(&source, &global);
    let mut second = sheet.transform(&source, &global);
    let first_item = first.next().unwrap().unwrap();
    let second_item = second.next().unwrap().unwrap();
    assert!(first_item.eq(&first_item));
    assert_ne!(first_item, second_item);
    assert_ne!(first_item, left[0]);
    for item in [first_item, second_item] {
        let TransformationItem::Document(request) = item else {
            panic!("expected independent document requests");
        };
        assert_eq!(request.location(), "same.xml");
        request
            .provide(Document::parse(StringEventReader::from_str("<r/>")).unwrap())
            .unwrap();
    }
    assert!(first.next().is_none());
    assert!(second.next().is_none());
}

#[test]
fn global_pool_keeps_retained_output_immutable_while_reusing_released_storage() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/>
            <xsl:template match="/"><xsl:value-of select="/r"/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let pinned;
    {
        let memory = TrackingMemory::new(GlobalPool::new());
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "original".repeat(1024))),
        ))
        .unwrap();
        let mut driver = sheet.transform(&source, &memory);
        let Some(TransformationItem::Output(view)) = driver.next().transpose().unwrap() else {
            panic!("missing output");
        };
        assert!(memory.owns(&view));
        pinned = view;
        drop(driver);
        let replacement = Document::parse(StringEventReader::from_str(
            &(format!("<r>{}</r>", "changed!".repeat(1024))),
        ))
        .unwrap();
        let mut reused = false;
        let mut previous = Vec::new();
        for _ in 0..8 {
            let mut driver = sheet.transform(&replacement, &memory);
            let mut current = Vec::new();
            while let Some(TransformationItem::Output(view)) = driver.next().transpose().unwrap() {
                assert!(memory.owns(&view));
                for (slice, _) in view.slices() {
                    let pointer = slice.as_ptr() as usize;
                    reused |= previous.contains(&pointer);
                    current.push(pointer);
                }
            }
            previous = current;
            assert_eq!(pinned, &"original".repeat(1024).as_bytes()[..pinned.len()]);
        }
        assert!(reused, "released provider allocations were never reused");
    };
    assert_eq!(pinned, &"original".repeat(1024).as_bytes()[..pinned.len()]);
}
