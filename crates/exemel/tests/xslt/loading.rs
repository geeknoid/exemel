//! Collected event-reader transformations and their failure contracts.
#![cfg(feature = "xslt")]
#![expect(clippy::unwrap_used, reason = "regression assertions")]

use std::sync::atomic::{AtomicUsize, Ordering};

use std::collections::VecDeque;
use std::sync::Mutex;

use std::collections::BTreeMap;
use std::num::NonZero;

use bytesbuf::mem::Memory;
use bytesbuf::mem::testing::FixedBlockMemory;
use bytesbuf::{BytesBuf, BytesView};
use exemel::dom::Document;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::{EventKind, XmlEvent};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::{
    DtdPolicy, ReaderOptions,
    adapters::{EventReader, StringEventReader},
};
use exemel::xslt::TransformationItem;
use exemel::xslt::{
    CompilationError, OutputFormat, StreamingTransformationOptions, Stylesheet,
    StylesheetForStreaming, StylesheetOptions, TransformationOptions, TransformationResult,
};
use exemel::{Error, ErrorCategory, Position};
use std::error;
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::io;

const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
    <xsl:output method="xml" omit-xml-declaration="yes"/>
    <xsl:template match="/">
        <xsl:message>start</xsl:message>
        <results><xsl:apply-templates select="items/item"/></results>
        <xsl:message>done</xsl:message>
    </xsl:template>
    <xsl:template match="item">
        <xsl:message><xsl:value-of select="@id"/></xsl:message>
        <entry><xsl:value-of select="@id"/></entry>
    </xsl:template>
</xsl:stylesheet>"#;
const INPUT: &str = "<items><item id='7'/><item id='&#233;&amp;&lt;'/></items>";
const OUTPUT: &str = "<results><entry>7</entry><entry>\u{e9}&amp;&lt;</entry></results>";

fn memory() -> FixedBlockMemory {
    FixedBlockMemory::new(NonZero::new(1024).unwrap())
}

fn text(result: &TransformationResult) -> String {
    String::from_utf8(result.output().to_vec()).unwrap()
}

fn streaming() -> StylesheetForStreaming {
    StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

#[test]
fn defaults_return_complete_owned_output_and_ordered_messages() {
    let result = {
        let memory = memory();
        streaming()
            .transform_reader(StringEventReader::from_str(INPUT), &memory)
            .unwrap()
    };
    assert_eq!(text(&result), OUTPUT);
    assert_eq!(result.messages(), ["start", "7", "\u{e9}&<", "done"]);
    let (output, messages) = result.clone().into_parts();
    assert_eq!(output, result.output().clone());
    assert_eq!(messages, result.messages());
    assert_eq!(result.into_output(), output);
}

#[test]
fn borrowed_trait_object_and_dom_readers_share_the_contract() {
    let sheet = streaming();
    let memory = memory();
    let mut reader = StringEventReader::from_str(INPUT);
    assert_eq!(
        text(&sheet.transform_reader(&mut reader, &memory).unwrap()),
        OUTPUT
    );
    assert!(reader.next_event().is_none());
    let mut reader = StringEventReader::from_str(INPUT);
    let reader: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(
        text(&sheet.transform_reader(reader, &memory).unwrap()),
        OUTPUT
    );
    let doc = Document::parse(StringEventReader::from_str(INPUT)).unwrap();
    assert_eq!(
        text(&sheet.transform_reader(doc.events(), &memory).unwrap()),
        OUTPUT
    );
    assert_eq!(
        text(
            &sheet
                .transform_reader(StringEventReader::from_str(INPUT), &memory)
                .unwrap()
        ),
        OUTPUT
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_document_events_are_supported() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(INPUT)).unwrap();
    assert_eq!(
        text(
            &streaming()
                .transform_reader(doc.events(), &memory())
                .unwrap()
        ),
        OUTPUT
    );
}

#[test]
fn terminating_messages_are_retained_on_the_error() {
    let source = SHEET.replace(
        "<xsl:message>done</xsl:message>",
        r#"<xsl:message terminate="yes">stop now</xsl:message>"#,
    );
    let sheet = StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(&source)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let error = sheet
        .transform_reader(StringEventReader::from_str(INPUT), &memory())
        .unwrap_err();
    assert_eq!(error.messages(), ["start", "7", "\u{e9}&<", "stop now"]);
    assert_eq!(error.category(), error.error().category());
    assert_eq!(error.to_string(), error.error().to_string());
    assert!(error::Error::source(&error).is_none());
    let (cause, messages) = error.clone().into_parts();
    assert_eq!(&cause, error.error());
    assert_eq!(messages, error.messages());
    assert_eq!(
        sheet
            .transform_reader(StringEventReader::from_str(INPUT), &memory())
            .unwrap_err()
            .messages(),
        error.messages(),
    );
}

#[test]
fn malformed_input_cannot_return_a_partial_result() {
    let sheet = streaming();
    for xml in [
        "",
        "<items>",
        "<items><item",
        "<items/></extra>",
        "<items/>garbage",
        "<items/><other/>",
    ] {
        sheet
            .transform_reader(StringEventReader::from_str(xml), &memory())
            .expect_err(xml);
    }
    let input = format!("{INPUT}garbage");
    let error = sheet
        .transform_reader(StringEventReader::from_str(&input), &memory())
        .unwrap_err();
    assert!(error.messages().iter().any(|message| message == "start"));
    assert!(error.messages().iter().any(|message| message == "7"));
}

struct ScriptedReader {
    events: VecDeque<exemel::Result<usize>>,
    source: StringEventReader<'static>,
    position: usize,
    calls: AtomicUsize,
}

impl ScriptedReader {
    fn new() -> Self {
        let mut counter = StringEventReader::from_str(INPUT);
        let mut count = 0;
        while let Some(event) = counter.next_event() {
            event.unwrap();
            count += 1;
        }
        Self {
            events: (0..count).map(Ok).collect(),
            source: StringEventReader::from_str(INPUT),
            position: 0,
            calls: AtomicUsize::new(0),
        }
    }
}

impl EventReader<'static> for ScriptedReader {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let position = match self.events.pop_front()? {
            Ok(position) => position,
            Err(error) => return Some(Err(error)),
        };
        if position == usize::MAX {
            return Some(Ok(XmlEvent::new(EventKind::EndDocument)));
        }
        while self.position < position {
            self.source.next_event().unwrap().unwrap();
            self.position += 1;
        }
        self.position += 1;
        self.source.next_event()
    }
}

#[test]
fn incomplete_streams_and_missing_document_markers_are_rejected() {
    let sheet = streaming();
    let count = ScriptedReader::new().events.len();
    for keep in 0..count {
        let mut reader = ScriptedReader::new();
        reader.events.truncate(keep);
        sheet.transform_reader(reader, &memory()).unwrap_err();
    }
    let mut reader = ScriptedReader::new();
    reader.events.pop_front();
    sheet.transform_reader(reader, &memory()).unwrap_err();
}

#[test]
fn late_reader_errors_preserve_messages_and_stop_without_exposing_output() {
    let sheet = streaming();
    let expected =
        Error::invalid_encoding(Position::new(11, 2, 3)).with_context("late reader failure");
    for after_end in [false, true] {
        let mut reader = ScriptedReader::new();
        if !after_end {
            reader.events.pop_back();
        }
        reader.events.push_back(Err(expected.clone()));
        reader.events.push_back(Ok(usize::MAX));
        let error = sheet.transform_reader(&mut reader, &memory()).unwrap_err();
        assert_eq!(error.error(), &expected);
        let messages: &[&str] = if after_end {
            &["start", "7", "\u{e9}&<", "done"]
        } else {
            &["start", "7", "\u{e9}&<"]
        };
        assert_eq!(error.messages(), messages);
        assert_eq!(reader.events.len(), 1);
    }
    let mut reader = ScriptedReader::new();
    reader.events.push_back(Ok(usize::MAX));
    sheet.transform_reader(reader, &memory()).unwrap_err();
}

#[test]
fn first_error_and_first_eof_stop_reading() {
    let expected = Error::unexpected_eof(Position::START);
    let mut reader = ScriptedReader::new();
    reader.events.push_front(Err(expected.clone()));
    let error = streaming()
        .transform_reader(&mut reader, &memory())
        .unwrap_err();
    assert_eq!(error.error(), &expected);
    assert_eq!(error.messages(), [] as [&str; 0]);
    assert_eq!(reader.calls.load(Ordering::Relaxed), 1);
    let mut reader = ScriptedReader::new();
    let count = reader.events.len();
    streaming()
        .transform_reader(&mut reader, &memory())
        .unwrap();
    assert_eq!(reader.calls.load(Ordering::Relaxed), count + 1);
}

#[test]
fn producer_limits_and_engine_restrictions_remain_independent() {
    let sheet = streaming();
    for options in [
        ReaderOptions::default().with_max_document_size(8),
        ReaderOptions::default().with_max_depth(1),
        ReaderOptions::default().with_max_attributes_per_element(0),
    ] {
        assert_eq!(
            sheet
                .transform_reader(
                    StringEventReader::from_str_with_options(INPUT, &options),
                    &memory()
                )
                .unwrap_err()
                .category(),
            ErrorCategory::ResourceLimit,
        );
    }
    let input = "<!DOCTYPE items [<!ENTITY value 'expanded'>]><items><item id='&value;'/></items>";
    for dtd in [DtdPolicy::Prohibit, DtdPolicy::Parse] {
        sheet
            .transform_reader(
                StringEventReader::from_str_with_options(
                    input,
                    &ReaderOptions::default().with_dtd(dtd),
                ),
                &memory(),
            )
            .unwrap_err();
    }
    for input in [
        "<wrong/>",
        "<items><item><nested><too-deep/></nested></item></items>",
        "<items xmlns='urn:test'/>",
    ] {
        sheet
            .transform_reader(StringEventReader::from_str(input), &memory())
            .expect_err(input);
    }
    let input = format!("<items>{}</items>", " ".repeat(128 * 1024 + 1));
    sheet
        .transform_reader(StringEventReader::from_str(&input), &memory())
        .unwrap_err();
}

#[test]
fn compilation_limits_and_streaming_support_use_core_api() {
    let options = StylesheetOptions::new().with_max_stylesheet_tree_bytes(1);
    assert_eq!(
        Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
            options.clone()
        )
        .unwrap_err()
        .category(),
        ErrorCategory::ResourceLimit
    );
    assert_eq!(
        StylesheetForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
            options
        )
        .unwrap_err()
        .category(),
        ErrorCategory::ResourceLimit
    );
    let source = SHEET.replace("select=\"items/item\"", "select=\"//item\"");
    Stylesheet::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    assert!(matches!(
        StylesheetForStreaming::compile(
            Document::parse(StringEventReader::from_str(&source)).unwrap()
        ),
        Err(CompilationError::Streaming(_))
    ));
}

#[test]
fn output_override_and_empty_output_are_preserved() {
    let sheet = streaming();
    let options = StreamingTransformationOptions::new().with_output_format(OutputFormat::Text);
    assert_eq!(options.output_format(), Some(OutputFormat::Text));
    let result = sheet
        .transform_reader_with_options(StringEventReader::from_str(INPUT), &options, &memory())
        .unwrap();
    assert_eq!(text(&result), "7\u{e9}&<");
    assert_eq!(result.messages(), ["start", "7", "\u{e9}&<", "done"]);
    let result = sheet
        .transform_reader_with_options(StringEventReader::from_str("<items/>"), &options, &memory())
        .unwrap();
    assert!(result.output().is_empty());
    assert_eq!(result.messages(), ["start", "done"]);
    let source = SHEET.replace(
        "<xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
        "",
    );
    let sheet = StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(&source)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    sheet
        .transform_reader(StringEventReader::from_str(INPUT), &memory())
        .unwrap_err();
    sheet
        .transform_reader_with_options(StringEventReader::from_str(INPUT), &options, &memory())
        .unwrap();
}

#[derive(Debug)]
struct TrackingMemory {
    inner: FixedBlockMemory,
    ranges: Mutex<BTreeMap<usize, usize>>,
}

impl TrackingMemory {
    fn new() -> Self {
        Self {
            inner: FixedBlockMemory::new(NonZero::new(3).unwrap()),
            ranges: Mutex::new(BTreeMap::new()),
        }
    }

    fn owns(&self, output: &BytesView) -> bool {
        output.slices().all(|(slice, _)| {
            let start = slice.as_ptr() as usize;
            self.ranges
                .lock()
                .unwrap()
                .range(..=start)
                .next_back()
                .is_some_and(|(_, end)| start + slice.len() <= *end)
        })
    }
}

impl Memory for TrackingMemory {
    fn reserve(&self, min_bytes: usize) -> BytesBuf {
        let mut result = self.inner.reserve(min_bytes);
        {
            let mut write = result.begin_vectored_write(None);
            for (slice, _) in write.slices_mut() {
                let start = slice.as_ptr() as usize;
                self.ranges
                    .lock()
                    .unwrap()
                    .insert(start, start + slice.len());
            }
        }
        result
    }
}

#[test]
fn collecting_reuses_provider_memory_across_tiny_utf8_chunks() {
    let memory = TrackingMemory::new();
    let streaming = streaming();
    let regular = Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let input = Document::parse(StringEventReader::from_str(INPUT)).unwrap();
    for size in [1, 2, 7, 64] {
        let size = NonZero::new(size).unwrap();
        let options = TransformationOptions::new().with_output_chunk_size(size);
        let mut output = Vec::new();
        for item in regular.transform_with_options(&input, options, &memory) {
            if let TransformationItem::Output(bytes) = item.unwrap() {
                assert!(memory.owns(&bytes));
                assert!(bytes.len() <= size.get());
                output.extend(bytes.to_vec());
            }
        }
        assert_eq!(output, OUTPUT.as_bytes());
        let options = StreamingTransformationOptions::new().with_output_chunk_size(size);
        assert_eq!(options.output_chunk_size(), size);
        let result = streaming
            .transform_reader_with_options(StringEventReader::from_str(INPUT), &options, &memory)
            .unwrap();
        assert_eq!(text(&result), OUTPUT);
        assert!(memory.owns(result.output()));
        assert!(result.output().slices().count() > 1);
    }
}

#[cfg(feature = "std")]
#[test]
fn regular_transforms_use_explicit_documents_and_existing_collection_support() {
    use crate::xslt_collected::{CollectTransform, collect};
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let input = Document::parse(StringEventReader::from_str(INPUT)).unwrap();
    let result = sheet.collect_transform(&input).unwrap();
    assert_eq!(result.output(), OUTPUT);
    assert_eq!(result.messages(), ["start", "7", "\u{e9}&<", "done"]);
    let source = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
        <xsl:output method="xml" omit-xml-declaration="yes"/><xsl:param name="greeting" select="'hello'"/>
        <xsl:template match="/"><result><xsl:value-of select="$greeting"/></result></xsl:template>
    </xsl:stylesheet>"#;
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let options = TransformationOptions::new().with_param("greeting", "Hi");
    assert_eq!(
        collect(
            sheet.transform_with_options(
                &input,
                options.clone().with_output_format(OutputFormat::Text),
                &memory()
            ),
            &|_| Ok(None)
        )
        .unwrap()
        .output(),
        "Hi"
    );
    let calls = AtomicUsize::new(0);
    let expected = Error::invalid_state(Position::new(13, 2, 4)).with_context("work stopped");
    let meter = |_| {
        calls.fetch_add(1, Ordering::Relaxed);
        Err(expected.clone())
    };
    let options = TransformationOptions::new().with_work_meter(&meter);
    assert_eq!(
        sheet
            .collect_transform_with_options(&input, &options)
            .unwrap_err(),
        expected
    );
    assert!(calls.load(Ordering::Relaxed) > 0);
    let source = source.replace("method=\"xml\"", "method=\"html\"").replace(
        "<result><xsl:value-of select=\"$greeting\"/></result>",
        "<html><body><br/></body></html>",
    );
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    assert_eq!(
        sheet.collect_transform(&input).unwrap().output(),
        "<html><body><br></body></html>"
    );
}

#[cfg(feature = "std")]
#[test]
fn encoded_files_are_consumed_through_explicit_event_readers() {
    fn utf16(value: &str) -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(value.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }
    let fixture = crate::scratch_dir::ScratchDir::new();
    let sheet_path = fixture.path().join("sheet.xsl");
    let input_path = fixture.path().join("input.xml");
    fs::write(&sheet_path, utf16(SHEET)).unwrap();
    let sheet = StylesheetForStreaming::compile(
        IoEventReader::from_file(sheet_path)
            .and_then(Document::parse)
            .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let input = format!("<items>{}</items>", "<item id='é'/>".repeat(3000));
    fs::write(&input_path, utf16(&input)).unwrap();
    let result = sheet
        .transform_reader(IoEventReader::from_file(&input_path).unwrap(), &memory())
        .unwrap();
    assert_eq!(result.messages().len(), 3002);
    assert_eq!(result.messages().last().unwrap(), "done");
    assert!(text(&result).ends_with("<entry>é</entry></results>"));
    for bytes in [
        utf16(&format!("{input}<extra/>")),
        [utf16(&input), vec![0]].concat(),
    ] {
        fs::write(&input_path, bytes).unwrap();
        let error = sheet
            .transform_reader(IoEventReader::from_file(&input_path).unwrap(), &memory())
            .unwrap_err();
        assert!(error.messages().iter().any(|message| message == "é"));
    }
    assert_eq!(
        IoEventReader::from_file(fixture.path().join("missing.xml"))
            .unwrap_err()
            .io_error_kind(),
        Some(io::ErrorKind::NotFound)
    );
}
