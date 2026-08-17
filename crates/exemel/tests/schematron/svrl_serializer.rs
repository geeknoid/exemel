#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use bytesbuf::BytesBuf;
use core::iter;

use bytesbuf::mem::testing::FixedBlockMemory;
use bytesbuf::mem::{GlobalPool, Memory};
use core::mem;
use exemel::ErrorCategory;
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::{
    Schematron, SvrlChunks, SvrlSerializer, ValidationItem, ValidationReport,
};
use exemel::stream::adapters::StringEventReader;
use std::future::poll_fn;
use std::iter::FusedIterator;
use std::num::NonZero;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

const SCHEMA: &str = r#"<schema>
  <pattern><rule context="item">
    <assert test="@id" id="required" role="error" diagnostics="d" properties="p">Need &lt;id&gt; &amp; value.</assert>
    <report test="@id">Found item.</report>
  </rule></pattern>
  <diagnostics><diagnostic id="d" xml:lang="en">A &amp; B</diagnostic></diagnostics>
  <properties><property id="p">less &lt; more &gt;</property></properties>
</schema>"#;

fn schema(source: &str) -> Schematron {
    Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

fn report() -> ValidationReport {
    let schema = schema(SCHEMA);
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<root><item/><item id='é😀'/></root>",
    ))
    .unwrap();
    schema
        .validate(&doc)
        .map(|item| match item.unwrap() {
            ValidationItem::Message(message) => message,
            ValidationItem::Document(request) => panic!("unexpected request: {request:?}"),
        })
        .collect()
}

fn append(chunks: SvrlChunks<'_>, output: &mut Vec<u8>) {
    fn fused(_: &impl FusedIterator) {}
    fused(&chunks);
    let mut chunks = chunks;
    for chunk in chunks.by_ref() {
        let mut chunk = chunk.unwrap();
        assert!(!chunk.is_empty());
        assert!(chunk.len() <= 65_536);
        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    assert!(chunks.next().is_none());
    assert!(chunks.next().is_none());
}

#[test]
fn incremental_and_collected_reports_serialize_identically() {
    for report in [ValidationReport::default(), report()] {
        let memory = GlobalPool::new();
        let mut serializer = SvrlSerializer::new(&memory);
        assert!(format!("{serializer:?}").contains("SvrlSerializer"));
        let mut output = Vec::new();
        for message in &report {
            append(serializer.push(message).unwrap(), &mut output);
            assert!(!output.ends_with(b"</svrl:schematron-output>"));
        }
        let chunks = serializer.finish().unwrap();
        assert!(format!("{chunks:?}").contains("SvrlChunks"));
        append(chunks, &mut output);
        assert_eq!(output, report.to_svrl().unwrap().as_bytes());
        ReadOnlyDocument::parse(StringEventReader::from_str(
            &(String::from_utf8(output).unwrap()),
        ))
        .unwrap();
    }
}

#[test]
fn findings_with_xml11_control_characters_are_refused_without_output() {
    let schema = schema(
        "<schema><pattern><rule context='r'><report test='true()'><value-of select='@a'/></report></rule></pattern></schema>",
    );
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<?xml version="1.1"?><r a="&#x1;"/>"#,
    ))
    .unwrap();
    let report: ValidationReport = schema
        .validate(&doc)
        .map(|item| match item.unwrap() {
            ValidationItem::Message(message) => message,
            ValidationItem::Document(request) => panic!("unexpected request: {request:?}"),
        })
        .collect();
    let message = report.messages().next().unwrap();
    let memory = GlobalPool::new();
    let mut serializer = SvrlSerializer::new(&memory);
    let error = serializer.push(message).unwrap_err();
    assert_eq!(
        error.context(),
        Some("SVRL finding contains a control character that XML 1.0 does not allow")
    );
    let mut output = Vec::new();
    append(serializer.finish().unwrap(), &mut output);
    assert_eq!(
        output,
        ValidationReport::default().to_svrl().unwrap().as_bytes(),
        "a refused finding writes nothing"
    );
    assert!(
        report
            .to_svrl()
            .unwrap()
            .starts_with(r#"<?xml version="1.1"?>"#)
    );
}

#[test]
fn dropping_push_or_finish_before_exhaustion_cancels_the_serializer() {
    let report = report();
    let message = report.messages().next().unwrap();
    for finishing in [false, true] {
        for polled in [false, true] {
            let memory = GlobalPool::new();
            let mut serializer = SvrlSerializer::new(&memory);
            let retained = if finishing {
                let mut chunks = serializer.finish().unwrap();
                let retained = polled.then(|| chunks.next().unwrap().unwrap());
                drop(chunks);
                retained
            } else {
                let mut chunks = serializer.push(message).unwrap();
                let retained = polled.then(|| chunks.next().unwrap().unwrap());
                drop(chunks);
                let error = serializer.push(message).unwrap_err();
                assert_eq!(error.category(), ErrorCategory::Cancelled);
                assert_eq!(serializer.finish().unwrap_err(), error);
                retained
            };
            drop(memory);
            if let Some(chunk) = retained {
                assert!(!chunk.is_empty());
            }
        }
    }
}

#[derive(Debug)]
struct CountingMemory {
    inner: FixedBlockMemory,
    reserved: AtomicUsize,
}

impl Memory for CountingMemory {
    fn reserve(&self, min_bytes: usize) -> BytesBuf {
        self.reserved.fetch_add(min_bytes, Ordering::Relaxed);
        self.inner.reserve(min_bytes)
    }
}

#[test]
fn large_escaped_values_are_lazy_segmented_and_owned() {
    let text = "é😀&amp;&lt;&gt;".repeat(30_000);
    let schema = schema(&format!(
        "<schema><pattern><rule context='r'><assert test='false()'>{text}</assert></rule></pattern></schema>"
    ));
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let ValidationItem::Message(message) = schema.validate(&doc).next().unwrap().unwrap() else {
        panic!("finding")
    };
    let expected: ValidationReport = iter::once(message.clone()).collect();
    let expected = expected.to_svrl().unwrap();
    let retained = {
        let mut retained = Vec::new();
        let memory = CountingMemory {
            inner: FixedBlockMemory::new(NonZero::new(7).unwrap()),
            reserved: AtomicUsize::new(0),
        };
        let mut serializer =
            SvrlSerializer::new(&memory).with_output_chunk_size(NonZero::new(4096).unwrap());
        let mut chunks = serializer.push(&message).unwrap();
        assert_eq!(memory.reserved.load(Ordering::Relaxed), 0);
        let first = chunks.next().unwrap().unwrap();
        assert_eq!(first.len(), 4096);
        assert!(memory.reserved.load(Ordering::Relaxed) <= 4096);
        assert!(first.slices().count() > 1);
        retained.push(first);
        for chunk in chunks {
            let chunk = chunk.unwrap();
            assert!(chunk.len() <= 65_536);
            retained.push(chunk);
        }
        retained.extend(serializer.finish().unwrap().map(Result::unwrap));
        retained
    };
    drop(message);
    drop(schema);
    drop(doc);
    let mut output = Vec::new();
    for mut chunk in retained {
        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn callers_can_suspend_between_chunks_of_one_finding() {
    let schema = schema(&format!(
        "<schema><pattern><rule context='r'><assert test='false()'>{}</assert></rule></pattern></schema>",
        "x&amp;é😀".repeat(4000)
    ));
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let ValidationItem::Message(message) = schema.validate(&doc).next().unwrap().unwrap() else {
        panic!("finding")
    };
    let expected: ValidationReport = iter::once(message.clone()).collect();
    let memory = GlobalPool::new();
    let mut serializer =
        SvrlSerializer::new(&memory).with_output_chunk_size(NonZero::new(4096).unwrap());
    let mut output = Vec::new();
    let suspensions = {
        let mut future = pin!(async {
            for chunk in serializer.push(&message).unwrap() {
                let mut chunk = chunk.unwrap();
                let mut pending = true;
                poll_fn(|cx| {
                    if mem::take(&mut pending) {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(())
                    }
                })
                .await;
                chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            append(serializer.finish().unwrap(), &mut output);
        });
        let mut suspensions = 0;
        while future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
        {
            suspensions += 1;
        }
        suspensions
    };
    assert!(suspensions > 4);
    assert_eq!(output, expected.to_svrl().unwrap().as_bytes());
}

#[test]
fn failed_validation_leaves_already_delivered_svrl_incomplete() {
    let schema = schema(
        r#"<schema>
          <pattern><rule context="r"><assert test="false()">main</assert></rule></pattern>
          <pattern documents="'missing.xml'"><rule context="aux">
            <assert test="false()">auxiliary</assert>
          </rule></pattern>
        </schema>"#,
    );
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let memory = GlobalPool::new();
    let mut serializer = SvrlSerializer::new(&memory);
    let mut validation = schema.validate(&doc);
    let mut output = Vec::new();
    let ValidationItem::Message(message) = validation.next().unwrap().unwrap() else {
        panic!("finding")
    };
    append(serializer.push(&message).unwrap(), &mut output);
    let ValidationItem::Document(request) = validation.next().unwrap().unwrap() else {
        panic!("document request")
    };
    request.unavailable().unwrap_err();
    validation.next().unwrap().unwrap_err();
    assert!(validation.next().is_none());
    drop(serializer);
    assert!(String::from_utf8_lossy(&output).contains("main"));
    assert!(!output.ends_with(b"</svrl:schematron-output>"));
    ReadOnlyDocument::parse(StringEventReader::from_str(
        &(String::from_utf8(output).unwrap()),
    ))
    .unwrap_err();
}

#[cfg(feature = "std")]
#[test]
fn byte_and_event_findings_feed_the_same_serializer_without_a_report() {
    use exemel::schematron::SchematronForStreaming;
    use exemel::stream::adapters::StringEventReader;

    let schema = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(SCHEMA)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let input = "<root><item/><item id='é😀'/></root>";
    let expected = report().to_svrl().unwrap();
    let memory = GlobalPool::new();
    for events in [false, true] {
        let mut serializer = SvrlSerializer::new(&memory);
        let mut output = Vec::new();
        if events {
            let mut reader = StringEventReader::from_str(input);
            let mut validation = schema.validate_events();
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                for message in validation.push(&event).unwrap() {
                    append(serializer.push(&message.unwrap()).unwrap(), &mut output);
                }
            }
            validation.finish().unwrap();
        } else {
            let mut validation = schema.byte_validator();
            for input in input.as_bytes().chunks(3) {
                for message in validation.push(input).unwrap() {
                    append(serializer.push(&message.unwrap()).unwrap(), &mut output);
                }
            }
            for message in validation.finish().unwrap() {
                append(serializer.push(&message.unwrap()).unwrap(), &mut output);
            }
        }
        append(serializer.finish().unwrap(), &mut output);
        assert_eq!(output, expected.as_bytes());
    }
}
