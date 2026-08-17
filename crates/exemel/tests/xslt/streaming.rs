#![expect(clippy::unwrap_used, reason = "integration test assertions")]
#![expect(clippy::panic, reason = "test assertions")]

use super::support::StreamingWriter;
use super::support::streaming::{
    BackpressureWriter, CountWrite, Records, SHEET, collect_views, drain_input, drive_in_chunks,
    finish_bytes, memory, output_view, push_bytes, push_events_into, write_with_backpressure,
};
use core::num::NonZeroUsize;
use std::iter;
use std::mem;

use crate::xslt_collected::CollectTransform as _;
use bytesbuf::BytesView;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::dom::ElementHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator};
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::stream::DtdPolicy;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::{EventReader, IoEventReader, StringEventReader};
use exemel::xslt::StreamingTransformationOptions;
use exemel::xslt::TransformationOptions;
use exemel::xslt::{
    ByteTransformer, EventTransformer, OutputFormat, StylesheetForStreaming, StylesheetOptions,
    TransformationItem,
};
use std::cell::Cell;
use std::io::{self, Cursor, Read, Write};
use std::ptr;
use std::rc::Rc;
use std::str;

#[test]
fn stopped_campaign_streaming_rejects_computed_attributes_and_text_shapes() {
    for value in ["{{", "}}"] {
        let sheet = SHEET.replace(r#"fixed="yes""#, &format!(r#"fixed="{value}""#));
        let error = super::support::compile_streaming(&sheet).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("namespaced or computed literal attribute"),
            "{error}"
        );
    }
    for text in [
        r#"<xsl:text disable-output-escaping="yes">raw</xsl:text>"#,
        r"<xsl:text>raw<!--comment--></xsl:text>",
    ] {
        let sheet = SHEET.replace(
            r#"<entry fixed="yes">"#,
            &format!(r#"<entry fixed="yes">{text}"#),
        );
        let error = super::support::compile_streaming(&sheet).unwrap_err();
        assert!(
            error.to_string().contains("unsupported XSLT instruction"),
            "{error}"
        );
    }
    let root_text = SHEET.replace("<results>", "<results><xsl:text>root text</xsl:text>");
    let error = super::support::compile_streaming(&root_text).unwrap_err();
    assert!(
        error.to_string().contains("unsupported XSLT instruction"),
        "{error}"
    );
    let invalid_selection = SHEET.replace(r#"select="name""#, r#"select="name/@id""#);
    let error = super::support::compile_streaming(&invalid_selection).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("value-of requires @ATTRIBUTE or FIELD"),
        "{error}"
    );
}

#[test]
fn streaming_stylesheet_keeps_non_xml_whitespace_text() {
    let sheet = SHEET.replace(
        r#"<entry fixed="yes">"#,
        "<entry fixed=\"yes\"><v>&#160;</v>",
    );
    let plan = super::support::compile_streaming(&sheet).unwrap();
    let output = drain_events(
        &plan,
        StringEventReader::from_str("<items><item id='7'><name>n</name></item></items>"),
    );
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<results><entry fixed=\"yes\"><v>\u{a0}</v><id>7</id><label>n</label></entry></results>"
    );
    for unsupported in [
        SHEET.replace(
            r#"<xsl:template match="/"><results>"#,
            "<xsl:template match=\"/\">&#160;<results>",
        ),
        SHEET.replace(
            r#"<xsl:apply-templates select="items/item"/>"#,
            r#"<xsl:apply-templates select="items/item">&#160;</xsl:apply-templates>"#,
        ),
    ] {
        super::support::compile_streaming(&unsupported).unwrap_err();
    }
}

#[test]
fn streaming_compilation_caps_literal_element_nesting() {
    let nested = |levels: usize| {
        SHEET.replace(
            r#"<entry fixed="yes">"#,
            &format!(
                r#"<entry fixed="yes">{}{}"#,
                "<e>".repeat(levels),
                "</e>".repeat(levels)
            ),
        )
    };
    // The record template body is depth 0 and `entry` is depth 1, so 78 more levels reach 79.
    super::support::compile_streaming(nested(78)).unwrap();
    let error = super::support::compile_streaming(nested(79)).unwrap_err();
    assert!(error.is_depth_limit_exceeded(), "{error}");
    assert!(
        error.to_string().contains("streaming template nesting"),
        "{error}"
    );
}

fn drain_events<'input>(
    plan: &StylesheetForStreaming,
    mut reader: impl EventReader<'input>,
) -> Vec<u8> {
    let mut transform = plan.transform_events(memory()).unwrap();
    let mut output = Vec::new();
    let mut views = Vec::new();
    push_events_into(&mut transform, &mut reader, &mut views).unwrap();
    transform.finish().unwrap();
    for mut chunk in views {
        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    output
}

fn push_events<'input>(
    transform: &mut EventTransformer<'_>,
    reader: &mut (impl EventReader<'input> + ?Sized),
) -> exemel::Result<()> {
    push_events_into(transform, reader, &mut Vec::new())
}

const FORMATS: [(OutputFormat, &str); 3] = [
    (OutputFormat::Xml, "xml"),
    (OutputFormat::Html, "html"),
    (OutputFormat::Text, "text"),
];

#[test]
fn streaming_templates_ignore_referenced_tab_and_cr_whitespace() {
    for whitespace in ["&#9;", "&#13;", "&#9;&#13;&#10; "] {
        let sheet = SHEET.replace(
            r#"<xsl:template match="/"><results>"#,
            &format!(r#"<xsl:template match="/">{whitespace}<results>"#),
        );
        let plan = super::support::compile_streaming(sheet).unwrap();
        assert_eq!(
            drive_in_chunks(
                &plan,
                iter::once(b"<items><item id='7'><name>Ada</name></item></items>".as_slice())
            ),
            b"<results><entry fixed=\"yes\"><id>7</id><label>Ada</label></entry></results>",
        );
    }
}

#[test]
fn pushed_options_apply_format_and_chunk_bounds() {
    use exemel::xslt::StreamingTransformationOptions;
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let input = "<items><item id='7'><name>é</name></item></items>";
    for size in [1, 2, 7] {
        let options = StreamingTransformationOptions::new()
            .with_output_format(OutputFormat::Text)
            .with_output_chunk_size(NonZeroUsize::new(size).unwrap());
        let mut events = plan
            .transform_events_with_options(&options, memory())
            .unwrap();
        assert_eq!(events.output_chunk_size().get(), size);
        let mut chunks = Vec::new();
        push_events_into(
            &mut events,
            &mut StringEventReader::from_str(input),
            &mut chunks,
        )
        .unwrap();
        events.finish().unwrap();
        assert!(chunks.iter().all(|chunk| chunk.len() <= size));
        assert_eq!(collect_views(chunks), "7é".as_bytes());
        let mut bytes = plan
            .transform_bytes_with_options(&options, memory())
            .unwrap();
        assert_eq!(bytes.output_chunk_size().get(), size);
        let mut chunks = Vec::new();
        for chunk in input.as_bytes().chunks(1) {
            push_bytes(&mut bytes, chunk, &mut chunks).unwrap();
        }
        finish_bytes(bytes, &mut chunks).unwrap();
        assert!(chunks.iter().all(|chunk| chunk.len() <= size));
        assert_eq!(collect_views(chunks), "7é".as_bytes());
        let result = plan
            .transform_reader_with_options(StringEventReader::from_str(input), &options, memory())
            .unwrap();
        assert_eq!(result.output().to_vec(), "7é".as_bytes());
    }
}

#[test]
fn explicit_reader_options_preserve_validation_and_limits() {
    use exemel::stream::{DtdPolicy, ReaderOptions};
    use exemel::xslt::StreamingTransformationOptions;
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let output = StreamingTransformationOptions::new().with_output_format(OutputFormat::Text);
    let reader = ReaderOptions::default()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_depth(3)
        .with_max_text_len(64 * 1024)
        .with_max_attributes_per_element(64);
    for invalid in [
        ReaderOptions::default(),
        reader.with_max_depth(4),
        reader.with_max_text_len(64 * 1024 + 1),
        reader.with_max_attributes_per_element(65),
        reader.with_namespaces(false),
        reader.with_entity_references_as_events(true),
        reader.with_recover(true),
    ] {
        assert!(
            plan.transform_bytes_with_reader_options(&output, &invalid, memory())
                .is_err(),
            "accepted invalid options: {invalid:?}"
        );
    }
    let mut bytes = plan
        .transform_bytes_with_reader_options(&output, &reader, memory())
        .unwrap();
    let mut chunks = Vec::new();
    push_bytes(&mut bytes, b"<items><item id='7'/></items>", &mut chunks).unwrap();
    finish_bytes(bytes, &mut chunks).unwrap();
    assert_eq!(collect_views(chunks), b"7");
    let limited = reader.with_max_document_size(8);
    let mut bytes = plan
        .transform_bytes_with_reader_options(&output, &limited, memory())
        .unwrap();
    assert!(push_bytes(&mut bytes, b"<items><item/></items>", &mut Vec::new()).is_err());
}

#[test]
fn byte_transform_document_limit_counts_encoded_input_once() {
    use exemel::stream::{DtdPolicy, ReaderOptions};
    use exemel::xslt::StreamingTransformationOptions;

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let output = StreamingTransformationOptions::new().with_output_format(OutputFormat::Text);
    let input = b"<?xml version='1.0' encoding='ISO-8859-1'?><items><item><name>\xe9\xe9\xe9\xe9</name></item></items>";
    for chunk_size in [1, input.len()] {
        let reader = ReaderOptions::default()
            .with_dtd(DtdPolicy::Prohibit)
            .with_max_depth(3)
            .with_max_text_len(64 * 1024)
            .with_max_attributes_per_element(64)
            .with_max_document_size(input.len());
        let mut bytes = plan
            .transform_bytes_with_reader_options(&output, &reader, memory())
            .unwrap();
        let mut chunks = Vec::new();
        for chunk in input.chunks(chunk_size) {
            push_bytes(&mut bytes, chunk, &mut chunks).unwrap();
        }
        finish_bytes(bytes, &mut chunks).unwrap();
        assert_eq!(collect_views(chunks), "éééé".as_bytes());

        let mut bytes = plan
            .transform_bytes_with_reader_options(
                &output,
                &reader.with_max_document_size(input.len() - 1),
                memory(),
            )
            .unwrap();
        assert!(push_bytes(&mut bytes, input, &mut Vec::new()).is_err());
    }
}

#[track_caller]
fn assert_format_output(
    plan: &StylesheetForStreaming,
    xml: &str,
    format: Option<OutputFormat>,
    expected: &str,
) {
    let mut synchronous = Vec::new();
    plan.write_events(
        &mut StringEventReader::from_str(xml),
        format,
        &mut synchronous,
    )
    .unwrap();
    assert_eq!(synchronous, expected.as_bytes(), "{format:?}");
    for retain in [false, true] {
        let mut output = Vec::new();
        let mut retained = Vec::new();
        let options = format.map_or_else(StreamingTransformationOptions::default, |format| {
            StreamingTransformationOptions::new().with_output_format(format)
        });
        let mut events = plan
            .transform_events_with_options(&options, memory())
            .unwrap();
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            drain_input(events.push(&event).unwrap(), |mut chunk| {
                if retain {
                    retained.push(chunk);
                } else {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            })
            .unwrap();
        }
        events.finish().unwrap();
        output.extend(collect_views(retained));
        assert_eq!(
            output,
            expected.as_bytes(),
            "events {format:?}, retain={retain}"
        );

        let mut output = Vec::new();
        let mut retained = Vec::new();
        let mut bytes = plan
            .transform_bytes_with_options(&options, memory())
            .unwrap();
        for byte in xml.as_bytes().chunks(1) {
            drain_input(bytes.push(byte).unwrap(), |mut chunk| {
                if retain {
                    retained.push(chunk);
                } else {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            })
            .unwrap();
        }
        let mut final_views = Vec::new();
        finish_bytes(bytes, &mut final_views).unwrap();
        output.extend(collect_views(retained));
        output.extend(collect_views(final_views));
        assert_eq!(
            output,
            expected.as_bytes(),
            "bytes {format:?}, retain={retain}"
        );
    }
}

#[test]
fn declared_and_overridden_formats_share_exact_serialization() {
    let sheet_text = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="xml" omit-xml-declaration="yes"/>
<xsl:template match="/"><html><xsl:apply-templates select="items/item"/></html></xsl:template>
<xsl:template match="item"><head title="&quot;&amp;&lt;&gt;"><br/><input checked="checked" disabled="no"/><script><xsl:value-of select="name"/></script><style><xsl:text>a &gt; b &amp;&amp; c &lt; d</xsl:text></style><p><xsl:value-of select="@id"/></p></head></xsl:template>
</xsl:stylesheet>"#;
    let xml = "<items><item id='a&amp;b'><name>&lt;&amp; café😀</name></item></items>";
    let expected = [
        concat!(
            "<html><head title=\"&quot;&amp;&lt;&gt;\"><br></br>",
            "<input checked=\"checked\" disabled=\"no\"></input>",
            "<script>&lt;&amp; café😀</script>",
            "<style>a &gt; b &amp;&amp; c &lt; d</style>",
            "<p>a&amp;b</p></head></html>"
        ),
        concat!(
            "<html><head title=\"&quot;&amp;<>\">",
            "<META http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">",
            "<br><input checked disabled=\"no\"><script><& café😀</script>",
            "<style>a > b && c < d</style><p>a&amp;b</p></head></html>"
        ),
        "<& café😀a > b && c < da&b",
    ];
    for (declared, name) in FORMATS {
        let sheet = super::support::compile(
            sheet_text.replace("method=\"xml\"", &format!("method=\"{name}\"")),
        )
        .unwrap();
        let plan = super::support::compile_streaming(
            sheet_text.replace("method=\"xml\"", &format!("method=\"{name}\"")),
        )
        .unwrap();
        let index = FORMATS
            .iter()
            .position(|(format, _)| *format == declared)
            .unwrap();
        assert_format_output(&plan, xml, None, expected[index]);
        let eager = sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_output();
        // The streaming XML writer escapes `>` in this attribute. The eager writer leaves it literal.
        let eager = if declared == OutputFormat::Xml {
            eager.replace(
                "title=\"&quot;&amp;&lt;>\"",
                "title=\"&quot;&amp;&lt;&gt;\"",
            )
        } else {
            eager
        };
        assert_eq!(eager, expected[index]);
        for ((format, _), oracle) in FORMATS.into_iter().zip(expected) {
            assert_format_output(&plan, xml, Some(format), oracle);
        }
    }
}

#[test]
fn all_formats_handle_empty_sources_empty_records_and_declarations() {
    for (format, name) in FORMATS {
        let plan = super::support::compile_streaming(
            SHEET
                .replace("method=\"xml\"", &format!("method=\"{name}\""))
                .replace(" omit-xml-declaration=\"yes\"", ""),
        )
        .unwrap();
        for (xml, records) in [
            ("<items/>", ""),
            (
                "<items><item/></items>",
                "<entry fixed=\"yes\"><id></id><label></label></entry>",
            ),
            (
                "<items><item/><item/></items>",
                concat!(
                    "<entry fixed=\"yes\"><id></id><label></label></entry>",
                    "<entry fixed=\"yes\"><id></id><label></label></entry>"
                ),
            ),
        ] {
            let expected = match format {
                OutputFormat::Xml => format!("<?xml version=\"1.0\"?><results>{records}</results>"),
                OutputFormat::Html => format!("<results>{records}</results>"),
                OutputFormat::Text => String::new(),
            };
            assert_format_output(&plan, xml, None, &expected);
            assert_format_output(&plan, xml, Some(format), &expected);
        }
    }
}

#[test]
fn html_wrapper_context_is_preserved_across_records_and_retained_views() {
    let xml =
        "<items><item><name>&lt;&amp;雪</name></item><item><name>é&gt;😀</name></item></items>";
    for (wrapper, record, expected) in [
        (
            "head",
            "<title><xsl:value-of select=\"name\"/></title>",
            concat!(
                "<head><META http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">",
                "<title>&lt;&amp;雪</title><title>é&gt;😀</title></head>"
            ),
        ),
        (
            "script",
            "<br><xsl:value-of select=\"name\"/></br>",
            "<script><br>&lt;&amp;雪<br>é&gt;😀</script>",
        ),
        (
            "style",
            "<br><xsl:value-of select=\"name\"/></br>",
            "<style><br>&lt;&amp;雪<br>é&gt;😀</style>",
        ),
    ] {
        let text = format!(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="html"/>
<xsl:template match="/"><{wrapper}><xsl:apply-templates select="items/item"/></{wrapper}></xsl:template>
<xsl:template match="item">{record}</xsl:template>
</xsl:stylesheet>"#
        );
        let sheet = super::support::compile(&text).unwrap();
        assert_format_output(
            &super::support::compile_streaming(text).unwrap(),
            xml,
            None,
            expected,
        );
        assert_eq!(
            sheet
                .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
                .unwrap()
                .into_output(),
            expected
        );
    }
}

#[test]
fn unspecified_methods_require_an_override_before_any_input_or_output() {
    struct Unread;
    impl EventReader<'static> for Unread {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            panic!("missing format read the source");
        }
    }
    struct Unwritten;
    impl Write for Unwritten {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            panic!("missing format wrote to the destination");
        }
        fn flush(&mut self) -> io::Result<()> {
            panic!("missing format flushed the destination");
        }
    }
    for output in [
        "",
        "<xsl:output/>",
        "<xsl:output omit-xml-declaration=\"yes\"/>",
    ] {
        let plan = super::support::compile_streaming(SHEET.replace(
            "<xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
            output,
        ))
        .unwrap();
        for error in [
            plan.transform_bytes(memory()).unwrap_err(),
            plan.transform_events(memory()).unwrap_err(),
            plan.write_events(&mut Unread, None, &mut Unwritten)
                .unwrap_err(),
        ] {
            assert!(error.to_string().contains("explicit"), "{error}");
        }
        for (format, _) in FORMATS {
            let expected = match format {
                OutputFormat::Xml if !output.contains("omit-xml-declaration") => {
                    "<?xml version=\"1.0\"?><results><entry fixed=\"yes\"><id>雪</id><label>&lt;&amp;</label></entry></results>"
                }
                OutputFormat::Xml | OutputFormat::Html => {
                    "<results><entry fixed=\"yes\"><id>雪</id><label>&lt;&amp;</label></entry></results>"
                }
                OutputFormat::Text => "雪<&",
            };
            assert_format_output(
                &plan,
                "<items><item id='雪'><name>&lt;&amp;</name></item></items>",
                Some(format),
                expected,
            );
        }
    }
}

#[test]
fn event_record_readers_match_general_output() {
    struct ShortReads<'a>(&'a [u8]);
    impl Read for ShortReads<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = buf.len().min(1);
            self.0.read(&mut buf[..len])
        }
    }

    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        "<items/>",
        "<items><item id='a&amp;b'><name>café</name><name>ignored</name></item><item id='2'><name><![CDATA[C&D]]>!</name></item></items>",
    ] {
        let expected = sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_output();
        assert_eq!(
            drain_events(&plan, StringEventReader::from_str(xml)),
            expected.as_bytes()
        );
        assert_eq!(
            drain_events(
                &plan,
                IoEventReader::from_reader(ShortReads(xml.as_bytes()))
            ),
            expected.as_bytes()
        );
    }
    let encoded = b"<?xml version='1.0' encoding='ISO-8859-1'?><items><item><name>caf\xe9</name></item></items>";
    assert_eq!(
        drain_events(&plan, IoEventReader::from_reader(ShortReads(encoded))),
        drain_events(
            &plan,
            StringEventReader::from_str("<items><item><name>café</name></item></items>")
        )
    );
}

#[test]
fn write_events_accepts_borrowed_readers_and_trait_objects() {
    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        "<items/>",
        "<items><item id='a&amp;b'><name>café</name><name>ignored</name></item><item id='2'><name><![CDATA[C&D]]>!</name></item></items>",
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut text = StringEventReader::from_str(xml);
        let mut bytes = IoEventReader::from_reader(Cursor::new(xml));
        let mut navigator = doc.events();
        let expected = sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_output();
        for reader in [
            &mut text as &mut dyn EventReader<'_>,
            &mut bytes,
            &mut navigator,
        ] {
            let mut output = Vec::new();
            plan.write_events(reader, None, &mut output).unwrap();
            assert_eq!(output, expected.as_bytes());
            assert!(reader.next_event().is_none());
        }
    }
}

#[test]
fn write_events_preserves_reader_policy_and_errors() {
    use exemel::stream::ReaderOptions;

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item><name>Ada</name></item></items>";
    let options = ReaderOptions::default().with_max_depth(2);
    let mut expected_reader = IoEventReader::from_reader_with_options(Cursor::new(xml), &options);
    let expected = iter::from_fn(|| expected_reader.next_event().map(|event| event.map(drop)))
        .find_map(Result::err)
        .unwrap();
    let mut reader = IoEventReader::from_reader_with_options(Cursor::new(xml), &options);
    let mut output = Vec::new();
    let error = plan
        .write_events(&mut reader, None, &mut output)
        .unwrap_err();
    assert_eq!(error.to_string(), expected.to_string());
    assert_eq!(output, b"<results>");
}

#[test]
fn event_record_output_pumping_does_not_read_input() {
    struct CountingEvents<'a> {
        reader: StringEventReader<'a>,
        calls: Rc<Cell<usize>>,
    }
    impl<'a> EventReader<'a> for CountingEvents<'a> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            self.calls.set(self.calls.get() + 1);
            self.reader.next_event()
        }
    }

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let calls = Rc::new(Cell::new(0));
    let mut reader = CountingEvents {
        reader: StringEventReader::from_str("<items><item id='1'/><item id='2'/></items>"),
        calls: Rc::clone(&calls),
    };
    let mut transform = plan.transform_events(memory()).unwrap();
    assert_eq!(calls.get(), 0);
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut operation = transform.push(&event).unwrap();
        let before_output = calls.get();
        loop {
            let step = operation.next();
            assert_eq!(calls.get(), before_output);
            match step {
                Some(view) => output.push(output_view(view.unwrap())),
                None => break,
            }
        }
    }
    let after_input = calls.get();
    transform.finish().unwrap();
    assert_eq!(calls.get(), after_input);
    assert_eq!(
        collect_views(output),
        concat!(
            "<results><entry fixed=\"yes\"><id>1</id><label></label></entry>",
            "<entry fixed=\"yes\"><id>2</id><label></label></entry></results>"
        )
        .as_bytes()
    );
}

#[test]
fn write_events_preserves_reader_errors_after_partial_output() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        "<items><item/></items><",
        "<items><item/>",
        "<items><item></items>",
    ] {
        let mut reader = StringEventReader::from_str(xml);
        let expected = iter::from_fn(|| reader.next_event().map(|event| event.map(drop)))
            .find_map(Result::err)
            .unwrap();
        let mut reader = StringEventReader::from_str(xml);
        let mut output = Vec::new();
        let error = plan
            .write_events(&mut reader, None, &mut output)
            .unwrap_err();
        assert_eq!(error, expected);
        assert!(output.starts_with(b"<results>"));
        assert!(!output.ends_with(b"</results>"));
    }

    let expected = IoEventReader::from_reader(BrokenRead)
        .next_event()
        .unwrap()
        .unwrap_err();
    let mut output = Vec::new();
    let error = plan
        .write_events(
            &mut IoEventReader::from_reader(BrokenRead),
            None,
            &mut output,
        )
        .unwrap_err();
    assert_eq!(error, expected);
    assert!(
        output.is_empty(),
        "no event was supplied before the reader failed"
    );
}

#[test]
fn event_record_rejects_unexpected_closing_events_from_custom_readers() {
    struct ClosingOnly(bool);
    impl EventReader<'static> for ClosingOnly {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            (!mem::replace(&mut self.0, true))
                .then(|| Ok(XmlEvent::end_element(XmlName::new("items"))))
        }
    }

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_events(memory()).unwrap();
    let mut reader = ClosingOnly(false);
    let error = push_events(&mut driver, &mut reader).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(
        driver
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err(),
        error
    );
    assert_eq!(driver.finish().unwrap_err(), error);
}

#[test]
fn navigator_record_output_matches_owned_transform_and_push_record_output() {
    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = format!(
        "<items><item id=\"a&amp;b\"><name>A&lt;B</name><name>ignored</name></item>{}</items>",
        "<item id=\"2\"><name><![CDATA[C&D]]>!</name></item>".repeat(200)
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let navigation: &dyn Navigator = &doc;
    let navigator_output = drain_events(&plan, navigation.root().as_document().unwrap().events());
    assert_eq!(
        navigator_output,
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap()
            .into_output()
            .as_bytes()
    );
    let mut streamed = Vec::new();
    plan.write_events(
        &mut IoEventReader::from_reader(Cursor::new(xml)),
        None,
        &mut streamed,
    )
    .unwrap();
    assert_eq!(navigator_output, streamed);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_navigator_records_do_not_require_document_copy() {
    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item id=\"42\"><name>read only</name></item></items>";
    let source = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let navigation: &dyn Navigator = &source;
    assert_eq!(
        drain_events(&plan, navigation.root().as_document().unwrap().events()),
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_output()
            .as_bytes()
    );
}

#[test]
fn navigator_record_errors_are_terminal_after_partial_output() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        "<items><item id=\"ok\"/><other/></items>",
        "<items><item><name><nested/></name></item></items>",
        "<items xmlns=\"urn:x\"><item/></items>",
        "<!DOCTYPE items><items/>",
        "<items><item id=\"unexpected\"><name>ok</name><other/></item></items>",
    ] {
        let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let mut driver = plan.transform_events(memory()).unwrap();
        let mut reader = source.events();
        let mut delivered = Vec::new();
        let error = push_events_into(&mut driver, &mut reader, &mut delivered).unwrap_err();
        assert!(
            error.to_string().contains("non-streamable"),
            "{xml}: {error}"
        );
        assert_ne!(delivered.len(), 0);
        assert_eq!(
            driver
                .push(&XmlEvent::new(EventKind::EndDocument))
                .unwrap_err(),
            error
        );
        assert_eq!(driver.finish().unwrap_err(), error);
    }
}

#[test]
fn event_transform_rejects_input_after_finish_without_losing_output() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let source = Document::parse(StringEventReader::from_str("<items/>")).unwrap();
    let mut transform = plan.transform_events(memory()).unwrap();
    let mut reader = source.events();
    let mut output = Vec::new();
    push_events_into(&mut transform, &mut reader, &mut output).unwrap();
    let error = transform
        .push(&XmlEvent::new(EventKind::EndDocument))
        .unwrap_err();
    assert!(error.to_string().contains("already finished"));
    assert_eq!(transform.finish().unwrap_err(), error);
    assert_eq!(collect_views(output), b"<results></results>");
}

#[test]
fn event_transform_finish_rejects_missing_or_unclosed_root() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for event_count in 0..=4 {
        let mut transform = plan.transform_events(memory()).unwrap();
        let mut reader = StringEventReader::from_str("<items><item id='1'/></items>");
        let mut output = Vec::new();
        for _ in 0..event_count {
            let event = reader.next_event().unwrap().unwrap();
            drain_input(transform.push(&event).unwrap(), |view| {
                output.push(view);
            })
            .unwrap();
        }
        let error = transform.finish().unwrap_err();
        assert!(
            error
                .to_string()
                .contains("missing or unclosed source root")
        );
        assert!(!collect_views(output).ends_with(b"</results>"));
    }
}

#[test]
fn interrupted_campaign_event_finish_reports_a_missing_end_document() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut transform = plan.transform_events(memory()).unwrap();
    let mut reader = StringEventReader::from_str("<items/>");
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::EndDocument) {
            break;
        }
        drain_input(transform.push(&event).unwrap(), |view| output.push(view)).unwrap();
    }
    let error = transform.finish().unwrap_err();
    assert_eq!(error.context(), Some("missing EndDocument"));
    assert!(!collect_views(output).ends_with(b"</results>"));
}

#[test]
fn event_transform_retains_owned_output_through_explicit_finish() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut transform = plan.transform_events(memory()).unwrap();
    let mut reader = StringEventReader::from_str("<items><item id='1'/><item id='2'/></items>");
    let mut output = Vec::new();
    push_events_into(&mut transform, &mut reader, &mut output).unwrap();
    transform.finish().unwrap();
    let length: usize = output.iter().map(BytesView::len).sum();
    let expected = concat!(
        "<results>",
        "<entry fixed=\"yes\"><id>1</id><label></label></entry>",
        "<entry fixed=\"yes\"><id>2</id><label></label></entry></results>"
    );
    assert_eq!(length, expected.len());
    assert_eq!(collect_views(output), expected.as_bytes());
}

#[test]
fn event_transform_retained_record_outlives_event_buffers_and_interners() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut transform = plan.transform_events(memory()).unwrap();
    let mut output = Vec::new();
    {
        let xml = String::from("<items><item id='1'><name>Ada</name></item></items>");
        let mut reader = StringEventReader::from_str(&xml);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let is_text = matches!(event.kind(), EventKind::Text(_));
            drain_input(transform.push(&event).unwrap(), |view| {
                output.push(view);
            })
            .unwrap();
            if is_text {
                break;
            }
        }
    }
    let mut reader =
        StringEventReader::from_str("<items><item><name>ignored</name></item></items>");
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), EventKind::Text(_)) {
            break;
        }
    }
    push_events_into(&mut transform, &mut reader, &mut output).unwrap();
    transform.finish().unwrap();
    assert_eq!(
        collect_views(output),
        b"<results><entry fixed=\"yes\"><id>1</id><label>Ada</label></entry></results>"
    );
}

#[test]
fn byte_transform_rejects_input_after_finish_without_losing_output() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    push_bytes(&mut driver, b"<items><item/></items>", &mut output).unwrap();
    finish_bytes(driver, &mut output).unwrap();
    assert_eq!(
        collect_views(output),
        b"<results><entry fixed=\"yes\"><id></id><label></label></entry></results>"
    );
}

#[test]
fn byte_transform_accepts_single_pushes_across_encoding_boundaries() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = format!(
        "<items>{}</items>",
        "<item id='7'><name>é😀</name></item>".repeat(3)
    );
    let expected = format!(
        "<results>{}</results>",
        "<entry fixed=\"yes\"><id>7</id><label>é😀</label></entry>".repeat(3)
    );
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    for input in [xml.as_bytes(), utf16.as_slice()] {
        assert_eq!(
            drive_in_chunks(&plan, iter::once(input)),
            expected.as_bytes()
        );
        assert_eq!(drive_in_chunks(&plan, input.chunks(7)), expected.as_bytes());
    }
}

#[test]
fn byte_transform_single_push_emits_bounded_chunks() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for records in [2, 5] {
        let xml = format!("<items>{}</items>", "<item id='7'/>".repeat(records));
        let options = StreamingTransformationOptions::new()
            .with_output_chunk_size(NonZeroUsize::new(7).unwrap());
        let mut driver = plan
            .transform_bytes_with_options(&options, memory())
            .unwrap();
        let mut length = 0;
        for chunk in driver.push(xml.as_bytes()).unwrap() {
            let chunk = output_view(chunk.unwrap());
            assert!(chunk.len() <= 7);
            length += chunk.len();
        }
        for chunk in driver.finish().unwrap() {
            length += output_view(chunk.unwrap()).len();
        }
        assert_eq!(
            length,
            b"<results></results>".len()
                + records * b"<entry fixed=\"yes\"><id>7</id><label></label></entry>".len()
        );
    }
}

#[test]
fn byte_transform_large_single_push_preserves_sticky_lexical_limits() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let input = format!("<items><!--{}--></items>", "x".repeat(256 * 1024));
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let error = push_bytes(&mut driver, input.as_bytes(), &mut Vec::new()).unwrap_err();
    assert!(
        error.to_string().contains("text length limit exceeded"),
        "{error}"
    );
    assert_eq!(driver.push(b"<items/>").unwrap_err(), error);
    assert_eq!(driver.finish().unwrap_err(), error);
}

#[test]
fn byte_transform_accepts_empty_pushes_and_retains_views_across_pushes() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    for input in [
        b"".as_slice(),
        b"<items><item id='1'/>",
        b"",
        b"<item id='2'/></items>",
    ] {
        push_bytes(&mut driver, input, &mut output).unwrap();
    }
    finish_bytes(driver, &mut output).unwrap();
    assert_eq!(
        collect_views(output),
        concat!(
            "<results>",
            "<entry fixed=\"yes\"><id>1</id><label></label></entry>",
            "<entry fixed=\"yes\"><id>2</id><label></label></entry></results>"
        )
        .as_bytes()
    );
}

#[test]
fn byte_transform_finish_rejects_incomplete_documents() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in ["", "<items>", "<items><item/>", "<items><item><name>"] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let mut output = Vec::new();
        push_bytes(&mut driver, xml.as_bytes(), &mut output).unwrap();
        let error = finish_bytes(driver, &mut output).expect_err(xml);
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        let output = collect_views(output);
        assert!(output.starts_with(b"<results>"));
        assert!(!output.ends_with(b"</results>"));
    }
}

#[test]
fn byte_transform_preserves_completed_output_on_later_input_failure() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    let error = push_bytes(
        &mut driver,
        b"<items><item id='1'/><other/></items>",
        &mut output,
    )
    .unwrap_err();
    assert!(error.to_string().contains("unexpected source"));
    assert_eq!(driver.push(b"<items/>").unwrap_err(), error);
    assert_eq!(driver.finish().unwrap_err(), error);
    assert_eq!(
        collect_views(output),
        b"<results><entry fixed=\"yes\"><id>1</id><label></label></entry>"
    );
}

#[test]
fn navigator_record_rejects_multiple_roots_from_programmatic_source() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut source = Document::new().unwrap();
    for _ in 0..2 {
        let root = source
            .create_element("items")
            .unwrap()
            .into_handle()
            .as_node();
        source
            .edit(source.root_handle())
            .unwrap()
            .append_child(root)
            .unwrap();
    }
    let mut driver = plan.transform_events(memory()).unwrap();
    let mut reader = source.events();
    let error = push_events(&mut driver, &mut reader).unwrap_err();
    assert!(error.is_not_single_root());
    assert_eq!(driver.finish().unwrap_err(), error);
}

#[test]
fn push_record_rejects_dtd_resources_terminally() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut push = plan.transform_bytes(memory()).unwrap();
    let error = push_bytes(&mut push, b"<!DOCTYPE items><items/>", &mut Vec::new()).unwrap_err();
    assert!(error.to_string().contains("DTD"), "{error}");
    assert_eq!(push.push(b"").unwrap_err(), error);
    assert_eq!(push.finish().unwrap_err(), error);
}

#[test]
fn navigator_record_rejects_missing_root_and_oversized_source_events() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let empty = Document::new().unwrap();
    let mut driver = plan.transform_events(memory()).unwrap();
    let mut reader = empty.events();
    let error = push_events(&mut driver, &mut reader).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(driver.finish().unwrap_err(), error);

    for xml in [
        format!(
            "<items><item><name>{}</name></item></items>",
            "x".repeat(131_073)
        ),
        format!("<items><item id='{}'/></items>", "x".repeat(131_073)),
    ] {
        let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut driver = plan.transform_events(memory()).unwrap();
        let mut reader = source.events();
        let error = push_events(&mut driver, &mut reader).unwrap_err();
        assert!(error.to_string().contains("128 KiB"), "{error}");
        assert_eq!(driver.finish().unwrap_err(), error);
    }
}

#[test]
fn byte_compaction_preserves_positions_across_records_and_utf8_boundaries() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = format!(
        "<items>\r\n{}</itemz>",
        "<item id='7'><name>é &amp; x</name></item>\r\n".repeat(300),
    );
    let mut reader = StringEventReader::from_str(&xml);
    let expected = loop {
        match reader
            .next_event()
            .expect("malformed closing tag must fail")
        {
            Ok(_) => {}
            Err(error) => break error,
        }
    };
    for chunk_size in [1, 511, 8192, 65_536] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let error = xml
            .as_bytes()
            .chunks(chunk_size)
            .find_map(|chunk| push_bytes(&mut driver, chunk, &mut Vec::new()).err())
            .expect("malformed closing tag must fail in every partition");
        assert_eq!(
            error.category(),
            expected.category(),
            "chunk size {chunk_size}"
        );
        assert_eq!(
            error.position(),
            expected.position(),
            "chunk size {chunk_size}"
        );
        assert_eq!(driver.failure(), Some(&error));
    }
}

#[test]
fn failed_sessions_accept_chunk_size_changes_and_byte_events_are_bounded() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let size = NonZeroUsize::new(7).unwrap();

    let empty = Document::new().unwrap();
    let mut events = plan.transform_events(memory()).unwrap();
    let mut reader = empty.events();
    let event = reader.next_event().unwrap().unwrap();
    drop(events.push(&event).unwrap());
    let events = events.with_output_chunk_size(size);
    assert_eq!(events.output_chunk_size(), size);
    assert_eq!(
        events.failure().unwrap().category(),
        ErrorCategory::Cancelled
    );

    let mut bytes = plan.transform_bytes(memory()).unwrap();
    let input = format!("<items{}", " ".repeat(140 * 1024));
    let error = push_bytes(&mut bytes, input.as_bytes(), &mut Vec::new()).unwrap_err();
    assert!(error.to_string().contains("128 KiB"), "{error}");
    let bytes = bytes.with_output_chunk_size(size);
    assert_eq!(bytes.output_chunk_size(), size);
    assert_eq!(bytes.failure(), Some(&error));
}

#[test]
fn navigator_record_limit_is_enforced_without_reading_later_records() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = format!(
        "<items><item id=\"ok\"/><item><name>{}</name></item></items>",
        "x".repeat(65_537)
    );
    let source = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut driver = plan.transform_events(memory()).unwrap();
    let mut reader = source.events();
    let mut first_record = false;
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        drain_input(driver.push(&event).unwrap(), |view| {
            output.push(view);
        })
        .unwrap();
        let delivered: Vec<u8> = output.iter().flat_map(BytesView::to_vec).collect();
        if str::from_utf8(&delivered).unwrap().contains("<id>ok</id>") {
            first_record = true;
            break;
        }
    }
    assert!(first_record);
    let error = push_events(&mut driver, &mut reader).unwrap_err();
    assert!(error.to_string().contains("64 KiB"));
    assert_eq!(driver.finish().unwrap_err(), error);
}

#[test]
fn matches_dom_for_records_and_first_child_values() {
    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item id=\"a&amp;b\"><name>A&lt;B</name><name>ignored</name></item><item id=\"2\"><name><![CDATA[C&D]]>!</name></item></items>";
    let mut out = Vec::new();
    plan.write_events(&mut StringEventReader::from_str(xml), None, &mut out)
        .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_output()
    );
}

#[test]
fn literal_text_and_chunked_fields_match_dom_with_declaration() {
    let stylesheet = SHEET.replace(" omit-xml-declaration=\"yes\"", "").replace(
        "<label><xsl:value-of select=\"name\"/></label>",
        "<label>Before:<xsl:text> </xsl:text><xsl:value-of select=\"name\"/>!</label>",
    );
    let sheet = super::support::compile(&stylesheet).unwrap();
    let plan = super::support::compile_streaming(&stylesheet).unwrap();
    let xml = format!(
        "<items><item id=\"5\"><name>{}</name></item></items>",
        "A".repeat(28_000)
    );
    let mut out = Vec::new();
    plan.write_events(
        &mut IoEventReader::from_reader(Cursor::new(xml.as_bytes())),
        None,
        &mut out,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        sheet
            .collect_transform(&Document::parse(StringEventReader::from_str(&xml)).unwrap())
            .unwrap()
            .into_output()
    );
}

#[test]
fn rejects_forbidden_stylesheet_operations_before_reading() {
    for (old, new) in [
        ("items/item", "items/item[1]"),
        ("items/item", "//item"),
        ("select=\"name\"", "select=\"../name\""),
        ("select=\"name\"", "select=\"last()\""),
        ("select=\"name\"", "select=\"document('x')\""),
        ("select=\"name\"", "select=\"name/child\""),
        ("<entry fixed=\"yes\">", "<entry fixed=\"{name}\">"),
        (
            "<entry fixed=\"yes\">",
            "<xsl:for-each select=\"name\"/><entry fixed=\"yes\">",
        ),
        (
            "<xsl:apply-templates select=\"items/item\"/>",
            "<xsl:apply-templates select=\"items/item\"><xsl:sort select=\"@id\"/></xsl:apply-templates>",
        ),
        (
            "<xsl:output method=\"xml\"",
            "<xsl:variable name=\"global\" select=\"1\"/><xsl:output method=\"xml\"",
        ),
    ] {
        let candidate = SHEET.replace(old, new);

        let error = super::support::compile_streaming(&candidate).unwrap_err();
        assert!(
            error.to_string().contains("non-streamable"),
            "{new}: {error}"
        );
    }
}

#[test]
fn rejects_non_record_input_and_oversize_record() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        "<items><other/></items>",
        "<items><item id=\"x\"><name><nested/></name></item></items>",
        "<items><item extra=\"x\"/></items>",
        "<items><item><other/></item></items>",
        "<items xmlns=\"urn:x\"><item/></items>",
        "<!DOCTYPE items><items/>",
    ] {
        assert!(
            plan.write_events(&mut StringEventReader::from_str(xml), None, &mut io::sink())
                .is_err(),
            "{xml}"
        );
    }
    let long = format!(
        "<items><item><name>{}</name></item></items>",
        "a".repeat(65_537)
    );
    assert!(
        plan.write_events(
            &mut StringEventReader::from_str(&long),
            None,
            &mut io::sink()
        )
        .is_err()
    );
    let long_attribute = format!("<items><item id=\"{}\"/></items>", "a".repeat(200_000));
    assert!(
        plan.write_events(
            &mut StringEventReader::from_str(&long_attribute),
            None,
            &mut io::sink()
        )
        .is_err()
    );
    let long_comment = format!("<items><!--{}--></items>", "a".repeat(200_000));
    assert!(
        plan.write_events(
            &mut StringEventReader::from_str(&long_comment),
            None,
            &mut io::sink()
        )
        .is_err()
    );
}

#[track_caller]
fn check_rejected(stylesheet: &str, reason: &str) {
    let error = super::support::compile_streaming(stylesheet).unwrap_err();
    assert!(
        error.to_string().contains(reason),
        "expected {reason:?}, got {error}"
    );
}

#[test]
fn message_configuration_and_output_children_are_checked_before_transforming() {
    for (message, reason) in [
        (
            r#"<xsl:message xmlns:ext="urn:extension" ext:unexpected="yes">notice</xsl:message>"#,
            "message accepts only terminate",
        ),
        (
            r#"<xsl:message terminate="sometimes">notice</xsl:message>"#,
            "xsl:message terminate must be 'yes' or 'no'",
        ),
    ] {
        check_rejected(
            &SHEET.replace("<label>", &format!("<label>{message}")),
            reason,
        );
    }
    for body in ["text", "<child/>", "<![CDATA[text]]>"] {
        check_rejected(
            &SHEET.replace(
                r#"<xsl:output method="xml" omit-xml-declaration="yes"/>"#,
                &format!(
                    r#"<xsl:output method="xml" omit-xml-declaration="yes">{body}</xsl:output>"#
                ),
            ),
            "non-streamable",
        );
    }
    let plan = super::support::compile_streaming(SHEET.replace(
        r#"<xsl:output method="xml" omit-xml-declaration="yes"/>"#,
        r#"<xsl:output method="xml" omit-xml-declaration="yes"> <!--allowed--><?note allowed?> </xsl:output>"#,
    ))
    .unwrap();
    assert_eq!(
        drain_events(&plan, StringEventReader::from_str("<items/>")),
        b"<results></results>"
    );
}

#[test]
fn output_format_expansion_does_not_relax_settings_or_custom_methods() {
    for (_, method) in FORMATS {
        let sheet = SHEET.replace("method=\"xml\"", &format!("method=\"{method}\""));
        for setting in [
            r#"indent="yes""#,
            r#"indent="no""#,
            r#"encoding="UTF-8""#,
            r#"doctype-system="urn:doctype""#,
            r#"doctype-public="public" doctype-system="urn:doctype""#,
            r#"cdata-section-elements="label""#,
            r#"media-type="text/plain""#,
            r#"standalone="yes""#,
        ] {
            check_rejected(
                &sheet.replace(
                    "omit-xml-declaration=\"yes\"",
                    &format!("omit-xml-declaration=\"yes\" {setting}"),
                ),
                "non-streamable",
            );
        }
    }
    check_rejected(
        &SHEET.replace(
            "method=\"xml\"",
            "xmlns:extension=\"urn:extension\" method=\"extension:custom\"",
        ),
        "non-streamable",
    );
    let error =
        super::support::compile(SHEET.replace("method=\"xml\"", "method=\"binary\"")).unwrap_err();
    assert!(error.to_string().contains("method"), "{error}");
}

#[test]
fn each_global_declaration_independently_prevents_streaming() {
    for declaration in [
        r#"<xsl:key name="k" match="item" use="@id"/>"#,
        r#"<xsl:strip-space elements="*"/>"#,
        r#"<xsl:preserve-space elements="*"/>"#,
        r#"<xsl:attribute-set name="a"/>"#,
        r#"<xsl:namespace-alias xmlns:a="urn:a" xmlns:b="urn:b" stylesheet-prefix="a" result-prefix="b"/>"#,
    ] {
        check_rejected(
            &SHEET.replace("<xsl:output", &format!("{declaration}<xsl:output")),
            "requires two XSLT 1.0 matched templates and no global state",
        );
    }
    check_rejected(
        &SHEET.replace(
            "<xsl:template match=\"item\">",
            "<xsl:template name=\"record\" match=\"item\">",
        ),
        "requires two XSLT 1.0 matched templates and no global state",
    );
}

#[test]
fn checks_template_shapes_and_explicit_output() {
    for (candidate, reason) in [
        (
            SHEET.replace(
                "<xsl:output method=\"xml\"",
                "<other:metadata xmlns:other=\"urn:other\"/><xsl:output method=\"xml\"",
            ),
            "unsupported top-level declaration",
        ),
        (
            SHEET.replace(
                "<xsl:output method=\"xml\"",
                "<xsl:decimal-format name=\"d\"/><xsl:output method=\"xml\"",
            ),
            "unsupported top-level declaration",
        ),
        (
            SHEET.replace(
                "<xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
                "<xsl:output method=\"xml\"/><xsl:output method=\"xml\" omit-xml-declaration=\"yes\"/>",
            ),
            "at most one",
        ),
        (
            SHEET.replace("match=\"item\"", "match=\"/\""),
            "expected root and record templates",
        ),
        (
            SHEET.replace("<xsl:template match=\"item\">", "<xsl:template match=\"other\">"),
            "select must be ROOT/RECORD matching",
        ),
        (
            SHEET.replace("select=\"items/item\"", "select=\"item\""),
            "select must be ROOT/RECORD",
        ),
        (
            SHEET.replace("select=\"items/item\"", "select=\"items/other\""),
            "select must be ROOT/RECORD matching",
        ),
        (
            SHEET.replace(" select=\"items/item\"", ""),
            "missing select",
        ),
        (
            SHEET.replace("<results>", "<results>unexpected"),
            "root template text",
        ),
        (
            SHEET.replace("</results>", "</results><other/>"),
            "root template must produce exactly one wrapper",
        ),
        (
            SHEET.replace(
                "<results><xsl:apply-templates select=\"items/item\"/></results>",
                "<xsl:apply-templates select=\"items/item\"/>",
            ),
            "root template must produce a literal wrapper",
        ),
        (
            SHEET.replace(
                "<xsl:apply-templates select=\"items/item\"/>",
                "<other/>",
            ),
            "wrapper requires xsl:apply-templates",
        ),
        (
            SHEET.replace("<entry fixed=\"yes\">", "<entry fixed=\"yes\"/><entry>"),
            "record template must produce exactly one",
        ),
        (
            SHEET.replace("<entry fixed=\"yes\">", "<xsl:text>hello</xsl:text><entry fixed=\"yes\">"),
            "record template must produce exactly one",
        ),
        (
            SHEET.replace(
                "<entry fixed=\"yes\"><id><xsl:value-of select=\"@id\"/></id><label><xsl:value-of select=\"name\"/></label></entry>",
                "<xsl:value-of select=\"name\"/>",
            ),
            "record template must produce a literal element",
        ),
        (
            SHEET.replace("<entry fixed=\"yes\">", "<entry xmlns:p=\"urn:result\" fixed=\"yes\">"),
            "literal result namespace declaration",
        ),
        (
            SHEET.replace("<entry fixed=\"yes\">", "<entry xmlns=\"urn:result\" fixed=\"yes\">"),
            "unsupported literal result or source node",
        ),
        (
            SHEET.replace(
                "<xsl:template match=\"item\">",
                "<xsl:template match=\"item\" mode=\"extra\">",
            ),
            "without modes",
        ),
    ] {
        check_rejected(&candidate, reason);
    }
}

#[test]
fn forward_compatible_literal_result_is_rejected_before_its_content() {
    // Forward-compatible processing waives the `terminate` check of the message, so the subset
    // must reject the `xsl:version` attribute before it parses the content.
    check_rejected(
        &SHEET.replace(
            "<entry fixed=\"yes\">",
            "<entry xsl:version=\"2.0\" fixed=\"yes\"><xsl:message terminate=\"maybe\"/>",
        ),
        "namespaced or computed literal attribute",
    );
}

#[test]
fn streaming_wrapper_rejects_missing_or_repeated_apply_templates() {
    for body in [
        "",
        "<xsl:apply-templates select=\"items/item\"/><xsl:apply-templates select=\"items/item\"/>",
    ] {
        check_rejected(
            &SHEET.replace("<xsl:apply-templates select=\"items/item\"/>", body),
            "wrapper must contain one xsl:apply-templates and optional messages",
        );
    }
}

#[test]
fn rejects_resolved_include_even_if_flattened_templates_are_streamable() {
    let sheet = SHEET.replace(
        "<xsl:output method=\"xml\"",
        "<xsl:include href=\"empty.xsl\"/><xsl:output method=\"xml\"",
    );
    let empty =
        r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"/>"#;
    let resolver = |uri: &str| (uri == "empty.xsl").then(|| empty.to_owned());
    let error = super::support::finish_compilation(
        StylesheetForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(&sheet)).unwrap(),
            StylesheetOptions::new(),
        )
        .unwrap(),
        &super::support::resolver(&resolver),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires two XSLT 1.0 matched templates")
    );
}

#[test]
fn rejects_instruction_children_but_ignores_literal_trivia() {
    check_rejected(
        &SHEET.replace(
            "<xsl:apply-templates select=\"items/item\"/>",
            "<xsl:apply-templates select=\"items/item\"><!--ok--></xsl:apply-templates>",
        ),
        "unsupported XSLT instruction",
    );
    check_rejected(
        &SHEET.replace(
            "<xsl:value-of select=\"name\"/>",
            "<xsl:value-of select=\"name\"><!--ok--></xsl:value-of>",
        ),
        "unsupported XSLT instruction",
    );
    let candidate = SHEET.replace("<label>", "<label><!--ignored--><?note ignored?>");

    let plan = super::support::compile_streaming(&candidate).unwrap();
    let mut output = Vec::new();
    plan.write_events(
        &mut StringEventReader::from_str("<items><item><name>tested</name></item></items>"),
        None,
        &mut output,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<results><entry fixed=\"yes\"><id></id><label>tested</label></entry></results>"
    );
}

#[test]
fn permits_record_whitespace_without_emitting_it() {
    let candidate = SHEET.replace("<entry fixed=\"yes\">", "<entry fixed=\"yes\">\n    ");
    let plan = super::support::compile_streaming(&candidate).unwrap();
    let mut output = Vec::new();
    plan.write_events(
        &mut StringEventReader::from_str("<items><item>\n  <name>Ada</name>\n </item></items>"),
        None,
        &mut output,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<results><entry fixed=\"yes\"><id></id><label>Ada</label></entry></results>"
    );
}

#[test]
fn rejects_input_shape_with_specific_diagnostics() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for (xml, reason) in [
        (
            "<items><item>unexpected</item></items>",
            "mixed record content",
        ),
        (
            "<items><item id=\"1\"><name extra=\"x\"/></item></items>",
            "unexpected source",
        ),
        ("<items attr=\"x\"/>", "unexpected source"),
        ("<other/>", "unexpected source"),
        (
            "<items><item id=\"1\" id2=\"2\"/></items>",
            "unexpected record attribute",
        ),
        (
            "<items><item xml:lang='en'/></items>",
            "unexpected record attribute",
        ),
        (
            "<items><item><name xmlns:x=\"urn:test\"/></item></items>",
            "source namespaces",
        ),
    ] {
        let error = plan
            .write_events(&mut StringEventReader::from_str(xml), None, &mut io::sink())
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{xml}: {error}");
    }
}

#[test]
fn rejects_aggregate_record_size_even_when_each_field_is_within_parser_limit() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for xml in [
        format!("<items><item id=\"{}\"/></items>", "x".repeat(65_537)),
        format!(
            "<items><item id=\"{}\"><name>{}</name></item></items>",
            "x".repeat(35_000),
            "y".repeat(35_000)
        ),
    ] {
        let error = plan
            .write_events(
                &mut IoEventReader::from_reader(Cursor::new(xml.as_bytes())),
                None,
                &mut io::sink(),
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("streaming XSLT record exceeds 64 KiB"),
            "{error}"
        );
    }
}

#[test]
fn escapes_literal_attributes_and_all_special_text() {
    let candidate = SHEET.replace(
        "fixed=\"yes\"",
        "fixed=\"&quot;&amp;&lt;&gt;&#10;&#13;&#9;\"",
    );

    let plan = super::support::compile_streaming(&candidate).unwrap();
    let xml = "<items><item id=\"&quot;&amp;&lt;&gt;&#10;&#13;&#9;\"><name>&quot;&amp;&lt;&gt;&#10;&#13;&#9;é</name></item></items>";
    let mut output = Vec::new();
    plan.write_events(&mut StringEventReader::from_str(xml), None, &mut output)
        .unwrap();
    let text = String::from_utf8(output).unwrap();
    assert!(
        text.contains("fixed=\"&quot;&amp;&lt;&gt;&#10;&#13;&#9;\""),
        "{text}"
    );
    assert!(text.contains("<id>\"&amp;&lt;&gt;\n&#13;\t</id>"), "{text}");
    assert!(text.contains("é</label>"), "{text}");
    assert!(
        Document::parse(StringEventReader::from_str(&text))
            .unwrap()
            .document_element_handle()
            .map(ElementHandle::as_node)
            .is_some()
    );
}

struct BrokenRead;

impl Read for BrokenRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let _ = buf;
        Err(io::Error::other("source unavailable"))
    }
}

struct BrokenWrite {
    remaining: usize,
}

impl Write for BrokenWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::other("destination unavailable"));
        }
        let count = buf.len().min(self.remaining);
        self.remaining -= count;
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn propagates_source_and_destination_errors_at_each_output_stage() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    assert!(
        plan.write_events(
            &mut IoEventReader::from_reader(BrokenRead),
            None,
            &mut io::sink()
        )
        .unwrap_err()
        .to_string()
        .contains("source unavailable")
    );
    let input = "<items><item id=\"1\"><name>Ada</name></item></items>";
    let mut complete = Vec::new();
    plan.write_events(&mut StringEventReader::from_str(input), None, &mut complete)
        .unwrap();
    for limit in [0, 1, 8, 9, 10, 18, 28, complete.len() - 1] {
        let error = plan
            .write_events(
                &mut StringEventReader::from_str(input),
                None,
                &mut BrokenWrite { remaining: limit },
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("destination unavailable"),
            "limit {limit}: {error}"
        );
    }
    let declaration =
        super::support::compile_streaming(SHEET.replace(" omit-xml-declaration=\"yes\"", ""))
            .unwrap();
    assert!(
        declaration
            .write_events(
                &mut StringEventReader::from_str("<items/>"),
                None,
                &mut BrokenWrite { remaining: 0 }
            )
            .unwrap_err()
            .to_string()
            .contains("destination unavailable")
    );
}

#[test]
fn html_and_text_formats_preserve_source_and_partial_write_errors() {
    let input = "<items><item id='1'><name>café &amp; 雪😀</name></item><item id='2'><name>end</name></item></items>";
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for format in [OutputFormat::Html, OutputFormat::Text] {
        let error = plan
            .write_events(
                &mut IoEventReader::from_reader(BrokenRead),
                Some(format),
                &mut io::sink(),
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("source unavailable"),
            "{format:?}: {error}"
        );
        let expected = match format {
            OutputFormat::Html => concat!(
                "<results><entry fixed=\"yes\"><id>1</id><label>café &amp; 雪😀</label></entry>",
                "<entry fixed=\"yes\"><id>2</id><label>end</label></entry></results>"
            ),
            OutputFormat::Text => "1café & 雪😀2end",
            OutputFormat::Xml => unreachable!(),
        };
        assert_format_output(&plan, input, Some(format), expected);
        for remaining in 0..expected.len() {
            let error = plan
                .write_events(
                    &mut StringEventReader::from_str(input),
                    Some(format),
                    &mut BrokenWrite { remaining },
                )
                .unwrap_err();
            assert!(
                error.to_string().contains("destination unavailable"),
                "{format:?}, after {remaining} bytes: {error}"
            );
        }
    }
}

#[test]
fn write_events_streams_record_inputs() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut small = CountWrite::default();
    let mut large = CountWrite::default();
    plan.write_events(
        &mut IoEventReader::from_reader(Records {
            remaining: 2,
            offset: 0,
        }),
        None,
        &mut small,
    )
    .unwrap();
    plan.write_events(
        &mut IoEventReader::from_reader(Records {
            remaining: 5,
            offset: 0,
        }),
        None,
        &mut large,
    )
    .unwrap();
    assert_eq!(
        large.0 - small.0,
        3 * b"<entry fixed=\"yes\"><id>42</id><label>Ada</label></entry>".len()
    );
}

#[test]
fn byte_transform_accounts_for_partial_writes() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut views = Vec::new();
    push_bytes(&mut driver, b"<items><item/></items>", &mut views).unwrap();
    finish_bytes(driver, &mut views).unwrap();
    let expected = b"<results><entry fixed=\"yes\"><id></id><label></label></entry></results>";
    let mut writer = BackpressureWriter {
        bytes: Vec::new(),
        blocked: false,
    };
    for chunk in views {
        write_with_backpressure(&mut writer, chunk);
    }
    assert_eq!(writer.bytes, expected);
}

#[test]
fn resumable_driver_handles_partial_writes_and_utf8_input_chunks() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item id=\"a&amp;b\"><name>A&lt;é</name><name>ignored</name></item><item id=\"2\"><name><![CDATA[C&D]]>!</name></item></items>";
    let mut synchronous = Vec::new();
    plan.write_events(
        &mut StringEventReader::from_str(xml),
        None,
        &mut synchronous,
    )
    .unwrap();
    assert_eq!(
        drive_in_chunks(&plan, xml.as_bytes().chunks(7)),
        synchronous
    );
    let declaration =
        super::support::compile_streaming(SHEET.replace(" omit-xml-declaration=\"yes\"", ""))
            .unwrap();
    assert_eq!(
        drive_in_chunks(&declaration, b"<items/>".chunks(1)),
        b"<?xml version=\"1.0\"?><results></results>"
    );
}

#[test]
fn resumable_driver_decodes_encoded_bytes_at_every_split() {
    let sheet = super::support::compile(SHEET).unwrap();
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item id='é'><name>café 😀</name></item><item id='2'/></items>";
    let expected = sheet
        .collect_transform(&Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap()
        .into_output()
        .into_bytes();
    let mut encodings = vec![xml.as_bytes().to_vec()];
    let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
    utf8_bom.extend_from_slice(xml.as_bytes());
    encodings.push(utf8_bom);
    let declared = format!("<?xml version='1.0' encoding='UTF-16'?>{xml}");
    for big_endian in [false, true] {
        let mut bytes = if big_endian {
            vec![0xfe, 0xff]
        } else {
            vec![0xff, 0xfe]
        };
        bytes.extend(declared.encode_utf16().flat_map(|unit| {
            if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            }
        }));
        encodings.push(bytes[2..].to_vec());
        encodings.push(bytes);
    }
    for bytes in encodings {
        for split in 0..=bytes.len() {
            assert_eq!(
                drive_in_chunks(&plan, [&bytes[..split], &[], &bytes[split..]]),
                expected,
                "split {split} of {} bytes",
                bytes.len()
            );
        }
        assert_eq!(drive_in_chunks(&plan, bytes.chunks(1)), expected);
    }

    let legacy = b"<?xml version='1.0' encoding='ISO-8859-1'?><items><item><name>caf\xe9</name></item></items>";
    let expected = sheet
        .collect_transform(
            &Document::parse(StringEventReader::from_str(
                "<items><item><name>café</name></item></items>",
            ))
            .unwrap(),
        )
        .unwrap()
        .into_output()
        .into_bytes();
    for split in 0..=legacy.len() {
        assert_eq!(
            drive_in_chunks(&plan, [&legacy[..split], &[], &legacy[split..]]),
            expected,
            "legacy split {split}"
        );
    }
    assert_eq!(drive_in_chunks(&plan, legacy.chunks(1)), expected);
}

#[test]
fn resumable_driver_decoding_errors_are_terminal() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for bytes in [
        b"<items>\xff".as_slice(),
        b"\xef\xbb\xbf<?xml version='1.0' encoding='ISO-8859-1'?><items/>",
    ] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let error = push_bytes(&mut driver, bytes, &mut Vec::new()).unwrap_err();
        assert!(error.is_invalid_encoding());
        assert_eq!(driver.push(b"<items/>").unwrap_err(), error);
        assert_eq!(driver.finish().unwrap_err(), error);
    }

    let mut utf16_surrogate = vec![0xff, 0xfe];
    utf16_surrogate.extend("<items/>".encode_utf16().flat_map(u16::to_le_bytes));
    utf16_surrogate.extend_from_slice(&0xd800_u16.to_le_bytes());
    for bytes in [
        b"<items/>\xc3".as_slice(),
        b"<items/>\xf0\x9f",
        b"\xef\xbb",
        b"\xff\xfe<",
        utf16_surrogate.as_slice(),
    ] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        push_bytes(&mut driver, bytes, &mut Vec::new()).unwrap();
        let error = finish_bytes(driver, &mut Vec::new()).unwrap_err();
        assert!(error.is_invalid_encoding());
    }
}

#[test]
fn byte_transform_finish_flushes_decoding_before_parser_eof() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = b"<items><item><name>\xc3\xa9</name></item></items>";
    let split = xml.iter().position(|byte| *byte == 0xc3).unwrap() + 1;
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    push_bytes(&mut driver, &xml[..split], &mut output).unwrap();
    push_bytes(&mut driver, &xml[split..], &mut output).unwrap();
    finish_bytes(driver, &mut output).unwrap();
    let output = collect_views(output);
    assert_eq!(output, drive_in_chunks(&plan, xml.chunks(1)));

    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    push_bytes(&mut driver, b"<items/>\xc3", &mut output).unwrap();
    let error = finish_bytes(driver, &mut output).unwrap_err();
    assert!(error.is_invalid_encoding());
    assert_eq!(collect_views(output), b"<results>");
}

#[test]
fn resumable_driver_enforces_declaration_limits_before_the_buffer_ceiling() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    push_bytes(&mut driver, b"<?xml ", &mut Vec::new()).unwrap();
    let mut error = None;
    for _ in 0..140 {
        match push_bytes(&mut driver, &[b' '; 1024], &mut Vec::new()) {
            Ok(()) => {}
            Err(failure) => {
                error = Some(failure);
                break;
            }
        }
    }
    let error = error.unwrap();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        error.context(),
        Some("XML declaration length limit exceeded")
    );
    assert_eq!(driver.finish().unwrap_err(), error);
}

#[test]
fn resumable_driver_preserves_shape_and_record_errors() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for (xml, reason) in [
        ("<items><other/></items>", "unexpected source"),
        (
            "<items><item><name><nested/></name></item></items>",
            "maximum nesting depth",
        ),
        ("<items><item>mixed</item></items>", "mixed record content"),
        ("<!DOCTYPE items><items/>", "DTD"),
        ("<items><item><name>", "unexpected end"),
    ] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let mut error = None;
        for chunk in xml.as_bytes().chunks(8) {
            match push_bytes(&mut driver, chunk, &mut Vec::new()) {
                Ok(()) => {}
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        let error = error.or_else(|| finish_bytes(driver, &mut Vec::new()).err());
        let error = error.unwrap();
        let mut reader = IoEventReader::from_reader_with_options(
            Cursor::new(xml),
            &ReaderOptions::default()
                .with_dtd(DtdPolicy::Prohibit)
                .with_max_depth(3),
        );
        let synchronous = plan
            .write_events(&mut reader, None, &mut io::sink())
            .unwrap_err();
        assert!(error.to_string().contains(reason), "{xml}: {error}");
        assert!(
            synchronous.to_string().contains(reason),
            "{xml}: {synchronous}"
        );
    }
    let long = format!(
        "<items><item id=\"{}\"><name>{}</name></item></items>",
        "a".repeat(35_000),
        "b".repeat(35_000)
    );
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut error = None;
    for chunk in long.as_bytes().chunks(1024) {
        if let Err(e) = push_bytes(&mut driver, chunk, &mut Vec::new()) {
            error = Some(e);
            break;
        }
    }
    let error = error.unwrap();
    assert!(error.to_string().contains("64 KiB"), "{error}");
    let sync_error = plan
        .write_events(
            &mut StringEventReader::from_str(&long),
            None,
            &mut io::sink(),
        )
        .unwrap_err();
    assert!(sync_error.to_string().contains("64 KiB"), "{sync_error}");
}

#[test]
fn byte_transform_caller_retains_owned_chunks_per_record() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let input = format!(
        "<items>{}</items>",
        "<item id=\"42\"><name>Ada</name></item>".repeat(3)
    );
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut views = Vec::new();
    push_bytes(&mut driver, input.as_bytes(), &mut views).unwrap();
    finish_bytes(driver, &mut views).unwrap();
    assert!(
        views
            .iter()
            .all(|view| !view.is_empty() && view.len() <= 65_536)
    );
    let output = collect_views(views);
    let mut expected = Vec::new();
    plan.write_events(
        &mut StringEventReader::from_str(&input),
        None,
        &mut expected,
    )
    .unwrap();
    assert_eq!(output, expected);
}

#[test]
fn byte_transform_emits_output_for_each_pushed_record() {
    fn output_length(plan: &StylesheetForStreaming, records: usize) -> usize {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let mut output_len = 0;
        drain_input(driver.push(b"<items>").unwrap(), |chunk| {
            output_len += chunk.len();
        })
        .unwrap();
        for _ in 0..records {
            drain_input(
                driver
                    .push(b"<item id='42'><name>Ada</name></item>")
                    .unwrap(),
                |chunk| {
                    output_len += chunk.len();
                },
            )
            .unwrap();
        }
        drain_input(driver.push(b"</items>").unwrap(), |chunk| {
            output_len += chunk.len();
        })
        .unwrap();
        for chunk in driver.finish().unwrap() {
            output_len += output_view(chunk.unwrap()).len();
        }
        output_len
    }

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let small_len = output_length(&plan, 2);
    let large_len = output_length(&plan, 5);
    assert_eq!(
        large_len - small_len,
        3 * b"<entry fixed=\"yes\"><id>42</id><label>Ada</label></entry>".len()
    );
}

#[test]
fn byte_transform_retains_owned_output_through_finish() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    let mut output = Vec::new();
    for chunk in ["<items>", "<item id='1'/>", "<item id='2'/>", "</items>"] {
        push_bytes(&mut driver, chunk.as_bytes(), &mut output).unwrap();
    }
    finish_bytes(driver, &mut output).unwrap();
    let length: usize = output.iter().map(BytesView::len).sum();
    for view in &output {
        assert_eq!(
            view.slices().map(|(slice, _)| slice.len()).sum::<usize>(),
            view.len()
        );
    }
    let expected = concat!(
        "<results>",
        "<entry fixed=\"yes\"><id>1</id><label></label></entry>",
        "<entry fixed=\"yes\"><id>2</id><label></label></entry></results>"
    );
    assert_eq!(length, expected.len());
    assert_eq!(collect_views(output), expected.as_bytes());
}

#[test]
fn resumable_driver_rejects_oversize_xml_text_across_input_chunks() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    push_bytes(&mut driver, b"<items><!--", &mut Vec::new()).unwrap();
    let mut error = None;
    for _ in 0..140 {
        match push_bytes(&mut driver, "x".repeat(1_024).as_bytes(), &mut Vec::new()) {
            Ok(()) => {}
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    let error = error.unwrap();
    assert!(
        error.to_string().contains("text length limit exceeded"),
        "{error}"
    );
}

#[test]
fn dropping_byte_input_handles_cancels_unpolled_and_suspended_operations() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for poll in [false, true] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        assert!(driver.failure().is_none());
        let mut operation = driver.push(b"<items><item/></items>").unwrap();
        let retained = poll.then(|| output_view(operation.next().unwrap().unwrap()));
        drop(operation);
        let original = driver
            .failure()
            .expect("abandoned input must be inspectable");
        assert_eq!(original.category(), ErrorCategory::Cancelled);
        assert_eq!(
            original.context(),
            Some("transform cancelled by unfinished input operation")
        );
        assert!(ptr::eq(original, driver.failure().unwrap()));
        let original = original.clone();
        let error = driver.push(b"").unwrap_err();
        assert_eq!(error, original);
        assert_eq!(driver.failure(), Some(&original));
        assert!(error.to_string().contains("cancel"), "{error}");
        assert_eq!(driver.push(b"<items/>").unwrap_err(), error);
        assert_eq!(driver.finish().unwrap_err(), error);
        if let Some(view) = retained {
            assert_eq!(view, b"<results>");
        }
    }
}

#[test]
fn dropping_event_input_handles_cancels_unpolled_and_suspended_operations() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for poll in [false, true] {
        let mut driver = plan.transform_events(memory()).unwrap();
        assert!(driver.failure().is_none());
        let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
        let mut operation = driver.push(&event).unwrap();
        let retained = poll.then(|| output_view(operation.next().unwrap().unwrap()));
        drop(operation);
        let original = driver
            .failure()
            .expect("abandoned input must be inspectable");
        assert_eq!(original.category(), ErrorCategory::Cancelled);
        assert_eq!(
            original.context(),
            Some("transform cancelled by unfinished input operation")
        );
        assert!(ptr::eq(original, driver.failure().unwrap()));
        let original = original.clone();
        let error = driver.push(&event).unwrap_err();
        assert_eq!(error, original);
        assert_eq!(driver.failure(), Some(&original));
        assert!(error.to_string().contains("cancel"), "{error}");
        assert_eq!(driver.finish().unwrap_err(), error);
        if let Some(view) = retained {
            assert_eq!(view, b"<results>");
        }
    }
}

#[test]
fn dropping_a_later_event_push_cancels_whether_or_not_it_renders() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    // After `<items>` the next event only accepts input; `</item>` renders its record.
    for (drained, poll) in [(2, false), (3, false), (3, true)] {
        let mut driver = plan.transform_events(memory()).unwrap();
        let mut reader = StringEventReader::from_str("<items><item id='1'/></items>");
        for _ in 0..drained {
            let event = reader.next_event().unwrap().unwrap();
            drain_input(driver.push(&event).unwrap(), drop).unwrap();
        }
        let event = reader.next_event().unwrap().unwrap();
        let mut operation = driver.push(&event).unwrap();
        if poll {
            output_view(operation.next().unwrap().unwrap());
        }
        drop(operation);
        let error = driver.failure().unwrap().clone();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(driver.push(&event).unwrap_err(), error);
        assert_eq!(driver.finish().unwrap_err(), error);
    }
}

#[test]
fn forgotten_input_operations_expose_retained_cancellation() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for poll in [false, true] {
        let mut bytes = plan.transform_bytes(memory()).unwrap();
        let mut operation = bytes.push(b"<items/>").unwrap();
        if poll {
            assert_eq!(
                output_view(operation.next().unwrap().unwrap()),
                b"<results>"
            );
        }
        mem::forget(operation);
        let error = bytes.failure().unwrap().clone();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(bytes.push(b"").unwrap_err(), error);
        assert_eq!(bytes.failure(), Some(&error));
        assert_eq!(bytes.finish().unwrap_err(), error);

        let mut events = plan.transform_events(memory()).unwrap();
        let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
        let mut operation = events.push(&event).unwrap();
        if poll {
            assert_eq!(
                output_view(operation.next().unwrap().unwrap()),
                b"<results>"
            );
        }
        mem::forget(operation);
        let error = events.failure().unwrap().clone();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(events.push(&event).unwrap_err(), error);
        assert_eq!(events.failure(), Some(&error));
        assert_eq!(events.finish().unwrap_err(), error);
    }
}

#[test]
fn successful_pushes_keep_failure_inspection_empty() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut bytes = plan.transform_bytes(memory()).unwrap();
    assert!(bytes.failure().is_none());
    for input in [b"".as_slice(), b"<items>", b"<item/>", b"</items>"] {
        push_bytes(&mut bytes, input, &mut Vec::new()).unwrap();
        assert!(bytes.failure().is_none());
    }
    finish_bytes(bytes, &mut Vec::new()).unwrap();

    let mut events = plan.transform_events(memory()).unwrap();
    assert!(events.failure().is_none());
    let mut reader = StringEventReader::from_str("<items><item/></items>");
    while let Some(event) = reader.next_event() {
        drain_input(events.push(&event.unwrap()).unwrap(), |_| {}).unwrap();
        assert!(events.failure().is_none());
    }
    events.finish().unwrap();
}

#[test]
fn input_after_event_completion_exposes_the_original_failure() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut events = plan.transform_events(memory()).unwrap();
    let mut reader = StringEventReader::from_str("<items/>");
    push_events(&mut events, &mut reader).unwrap();
    assert!(events.failure().is_none());
    let error = events
        .push(&XmlEvent::new(EventKind::EndDocument))
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidState);
    assert_eq!(events.failure(), Some(&error));
    assert_eq!(events.finish().unwrap_err(), error);
}

#[test]
fn dropping_byte_finalization_cancels_even_after_last_output() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    for poll in [false, true] {
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let mut output = Vec::new();
        push_bytes(&mut driver, b"<items/>", &mut output).unwrap();
        let mut operation = driver.finish().unwrap();
        if poll {
            loop {
                let view = output_view(operation.next().expect("missing closing wrapper").unwrap());
                let closing = view.to_vec().ends_with(b"</results>");
                output.push(view);
                if closing {
                    break;
                }
            }
        }
        drop(operation);
        let output = collect_views(output);
        assert!(output.starts_with(b"<results>"));
        assert_eq!(output.ends_with(b"</results>"), poll);
    }
}

#[test]
fn dropping_end_document_after_last_output_cancels_event_session() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_events(memory()).unwrap();
    let mut reader = StringEventReader::from_str("<items/>");
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut operation = driver.push(&event).unwrap();
        if matches!(event.kind(), EventKind::EndDocument) {
            loop {
                let view = output_view(operation.next().expect("missing closing wrapper").unwrap());
                let closing = view.to_vec().ends_with(b"</results>");
                output.push(view);
                if closing {
                    break;
                }
            }
            drop(operation);
            break;
        }
        drain_input(operation, |view| output.push(view)).unwrap();
    }
    let original = driver.failure().unwrap().clone();
    let error = driver.finish().unwrap_err();
    assert_eq!(error, original);
    assert!(error.to_string().contains("cancel"), "{error}");
    assert_eq!(collect_views(output), b"<results></results>");
}

#[test]
fn single_record_with_large_result_yields_bounded_first_chunk() {
    fn first_chunk(repetitions: usize) {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:output method="text"/>
            <xsl:template match="/"><results><xsl:apply-templates select="items/item"/></results></xsl:template>
            <xsl:template match="item"><entry>{}</entry></xsl:template></xsl:stylesheet>"#,
            "<xsl:value-of select=\"name\"/>".repeat(repetitions)
        );
        let plan = super::support::compile_streaming(sheet).unwrap();
        let input = format!(
            "<items><item><name>{}</name></item></items>",
            "x".repeat(48 * 1024)
        );
        let mut driver = plan.transform_bytes(memory()).unwrap();
        let mut operation = driver.push(input.as_bytes()).unwrap();
        let view = output_view(operation.next().expect("missing record output").unwrap());
        assert!(!view.is_empty() && view.len() <= 65_536);
        drop(operation);
        let error = driver.finish().unwrap_err();
        assert!(error.to_string().contains("cancel"), "{error}");
    }

    first_chunk(2);
    first_chunk(3);
}

#[test]
fn output_iterators_are_fused_and_empty_pushes_allow_more_input() {
    fn assert_fused(_: &impl iter::FusedIterator<Item = exemel::Result<TransformationItem>>) {}

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut driver = plan.transform_bytes(memory()).unwrap();
    assert!(format!("{driver:?}").contains("StreamRenderer"));
    let mut output = Vec::new();
    push_bytes(&mut driver, b"<items>", &mut output).unwrap();
    let mut chunks = driver.push(b"").unwrap();
    assert_fused(&chunks);
    assert!(format!("{chunks:?}").contains("complete: false"));
    assert_eq!(chunks.next(), None);
    assert!(format!("{chunks:?}").contains("complete: true"));
    assert_eq!(chunks.next(), None);
    drop(chunks);
    for input in [b"<item id='7'/>".as_slice(), b"</items>"] {
        output.extend(
            driver
                .push(input)
                .unwrap()
                .collect::<exemel::Result<Vec<_>>>()
                .unwrap()
                .into_iter()
                .map(output_view),
        );
    }
    let mut chunks = driver.finish().unwrap();
    assert_fused(&chunks);
    output.extend(chunks.by_ref().map(|item| output_view(item.unwrap())));
    assert_eq!(chunks.next(), None);
    assert_eq!(chunks.next(), None);
    drop(chunks);
    assert_eq!(
        collect_views(output),
        b"<results><entry fixed=\"yes\"><id>7</id><label></label></entry></results>",
    );
}

#[test]
fn output_iterator_errors_appear_once_and_remain_sticky_on_sessions() {
    let plan = super::support::compile_streaming(SHEET).unwrap();
    let mut bytes = plan.transform_bytes(memory()).unwrap();
    let error = {
        let mut chunks = bytes.push(b"<wrong/>").unwrap();
        let error = chunks
            .by_ref()
            .collect::<exemel::Result<Vec<_>>>()
            .unwrap_err();
        assert_eq!(chunks.next(), None);
        assert_eq!(chunks.next(), None);
        error
    };
    assert_eq!(bytes.failure(), Some(&error));
    assert_eq!(bytes.push(b"").unwrap_err(), error);
    assert_eq!(bytes.failure(), Some(&error));
    assert_eq!(bytes.finish().unwrap_err(), error);

    let mut bytes = plan.transform_bytes(memory()).unwrap();
    push_bytes(&mut bytes, b"<items>", &mut Vec::new()).unwrap();
    push_bytes(&mut bytes, b"\xf0", &mut Vec::new()).unwrap();
    let error = {
        let mut chunks = bytes.finish().unwrap();
        let error = chunks.next().unwrap().unwrap_err();
        assert_eq!(chunks.next(), None);
        assert_eq!(chunks.next(), None);
        error
    };
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    let mut events = plan.transform_events(memory()).unwrap();
    let mut reader = StringEventReader::from_str("<wrong/>");
    let mut failure = None;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut chunks = events.push(&event).unwrap();
        if let Err(error) = chunks.by_ref().collect::<exemel::Result<Vec<_>>>() {
            assert_eq!(chunks.next(), None);
            assert_eq!(chunks.next(), None);
            failure = Some(error);
            break;
        }
    }
    let error = failure.expect("wrong input shape must fail");
    assert_eq!(events.failure(), Some(&error));
    assert_eq!(
        events
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err(),
        error,
    );
    assert_eq!(events.failure(), Some(&error));
    assert_eq!(events.finish().unwrap_err(), error);
}

#[test]
fn output_iteration_can_suspend_at_await_between_chunks() {
    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    async fn send(chunk: BytesView, output: &mut Vec<BytesView>) {
        let mut waiting = true;
        poll_fn(|cx| {
            if waiting {
                waiting = false;
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        output.push(chunk);
    }

    let plan = super::support::compile_streaming(SHEET).unwrap();
    let xml = "<items><item id='7'/><item id='8'/></items>";
    let mut expected = Vec::new();
    plan.write_events(&mut StringEventReader::from_str(xml), None, &mut expected)
        .unwrap();
    for event_input in [false, true] {
        let mut task = pin!(async {
            let mut output = Vec::new();
            if event_input {
                let mut session = plan.transform_events(memory())?;
                let mut reader = StringEventReader::from_str(xml);
                while let Some(event) = reader.next_event() {
                    let event = event?;
                    for chunk in session.push(&event)? {
                        send(output_view(chunk?), &mut output).await;
                    }
                }
                session.finish()?;
            } else {
                let mut session = plan.transform_bytes(memory())?;
                for bytes in xml.as_bytes().chunks(3) {
                    for chunk in session.push(bytes)? {
                        send(output_view(chunk?), &mut output).await;
                    }
                }
                for chunk in session.finish()? {
                    send(output_view(chunk?), &mut output).await;
                }
            }
            Ok::<_, Error>(collect_views(output))
        });
        let mut context = Context::from_waker(Waker::noop());
        let mut suspensions = 0;
        loop {
            match task.as_mut().poll(&mut context) {
                Poll::Pending => {
                    suspensions += 1;
                    assert!(suspensions < 100, "output iteration did not finish");
                }
                Poll::Ready(result) => {
                    assert_eq!(result.unwrap(), expected);
                    assert!(suspensions > 1, "the sink must suspend between chunks");
                    break;
                }
            }
        }
    }
}

#[test]
fn byte_transform_session_reports_every_message() {
    let xml = SHEET.replace(
        "<entry fixed=\"yes\">",
        "<entry fixed=\"yes\"><xsl:message>notice</xsl:message>",
    );
    let plan = super::support::compile_streaming(xml).unwrap();
    for records in [2, 5] {
        let input = format!("<items>{}</items>", "<item/>".repeat(records));
        let mut session = plan.transform_bytes(memory()).unwrap();
        let mut messages = 0;
        for item in session.push(input.as_bytes()).unwrap() {
            match item.unwrap() {
                TransformationItem::Output(bytes) => assert!(bytes.len() <= 65_536),
                TransformationItem::Message(message) => {
                    assert_eq!(message, "notice");
                    messages += 1;
                }
                TransformationItem::Document(_) => panic!("unexpected request"),
            }
        }
        for item in session.finish().unwrap() {
            assert!(matches!(item.unwrap(), TransformationItem::Output(_)));
        }
        assert_eq!(messages, records);
    }
}

#[test]
fn document_transform_reports_every_message_once() {
    let sheet = super::support::compile(SHEET.replace(
        "<entry fixed=\"yes\">",
        "<entry fixed=\"yes\"><xsl:message>notice</xsl:message>",
    ))
    .unwrap();
    for records in [2, 5] {
        let source = Document::parse(StringEventReader::from_str(
            &(format!("<items>{}</items>", "<item/>".repeat(records))),
        ))
        .unwrap();
        let options = TransformationOptions::new().without_work_limit();
        let mut transform = sheet.transform_with_options(&source, options, memory());
        let mut messages = 0;
        for item in transform.by_ref() {
            match item.unwrap() {
                TransformationItem::Message(message) => {
                    assert_eq!(message, "notice");
                    messages += 1;
                }
                TransformationItem::Output(bytes) => assert!(bytes.len() <= 65_536),
                TransformationItem::Document(_) => panic!("unexpected request"),
            }
        }
        assert_eq!(messages, records);
        assert_eq!(transform.next(), None);
    }
}

#[cfg(feature = "std")]
#[test]
fn respects_parser_limits_and_unsized_writers() {
    use exemel::xslt;
    const STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="root/row"/></out></xsl:template>
        <xsl:template match="row"><value><xsl:value-of select="@id"/></value></xsl:template>
        </xsl:stylesheet>"#;

    use exemel::{
        stream::adapters::StringEventReader,
        stream::{DtdPolicy, ReaderOptions},
    };
    let plan = xslt::StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(STYLESHEET)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    let xml = "<root><row id='7'/></root>";
    let options = ReaderOptions::default()
        .with_dtd(DtdPolicy::Prohibit)
        .with_max_depth(3)
        .with_max_text_len(64 * 1024)
        .with_max_attributes_per_element(64)
        .with_max_document_size(xml.len());
    let session = plan
        .transform_bytes_with_reader_options(
            &xslt::StreamingTransformationOptions::new(),
            &options,
            &memory,
        )
        .unwrap();
    let expected = b"<out><value>7</value></out>";
    assert_eq!(collect_transform(session, xml).unwrap(), expected);
    let default_session = plan.transform_bytes(&memory).unwrap();
    assert_eq!(collect_transform(default_session, xml).unwrap(), expected);

    let limited = plan
        .transform_bytes_with_reader_options(
            &xslt::StreamingTransformationOptions::new(),
            &options.with_max_document_size(xml.len() - 1),
            &memory,
        )
        .unwrap();
    let error = collect_transform(limited, xml).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);

    for restrictive in [
        options.with_max_depth(1),
        options.with_max_attributes_per_element(0),
    ] {
        let session = plan
            .transform_bytes_with_reader_options(
                &xslt::StreamingTransformationOptions::new(),
                &restrictive,
                &memory,
            )
            .unwrap();
        collect_transform(session, xml).unwrap_err();
    }

    for incompatible in [
        options.with_dtd(DtdPolicy::Parse),
        options.with_namespaces(false),
        options.with_recover(true),
        options.with_entity_references_as_events(true),
        options.with_max_depth(4),
        options.with_max_text_len(64 * 1024 + 1),
        options.with_max_attributes_per_element(65),
    ] {
        plan.transform_bytes_with_reader_options(
            &xslt::StreamingTransformationOptions::new(),
            &incompatible,
            &memory,
        )
        .unwrap_err();
    }

    let mut output = Vec::new();
    let writer: &mut dyn Write = &mut output;
    let mut events = plan.transform_events(&memory).unwrap();
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        for chunk in events.push(&event).unwrap() {
            let xslt::TransformationItem::Output(bytes) = chunk.unwrap() else {
                continue;
            };
            for (slice, _) in bytes.slices() {
                writer.write_all(slice).unwrap();
            }
        }
    }
    events.finish().unwrap();
    assert_eq!(output, expected);
}

#[cfg(feature = "std")]
fn collect_transform(mut session: ByteTransformer<'_>, xml: &str) -> exemel::Result<Vec<u8>> {
    let mut output = Vec::new();
    for byte in xml.as_bytes().chunks(1) {
        for chunk in session.push(byte)? {
            if let TransformationItem::Output(mut bytes) = chunk? {
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
        }
    }
    for chunk in session.finish()? {
        if let TransformationItem::Output(mut bytes) = chunk? {
            bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
    }
    Ok(output)
}

#[cfg(feature = "std")]
#[test]
fn cor70_streaming_propagates_inherited_namespaces_identically_to_dom() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:keep="urn:keep">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/"><results><xsl:apply-templates select="items/item"/></results></xsl:template>
        <xsl:template match="item" xmlns:row="urn:row"><entry><id><xsl:value-of select="@id"/></id></entry></xsl:template>
    </xsl:stylesheet>"#;
    let source_xml = r#"<items><item id="1"/><item id="2"/></items>"#;

    let dom_sheet = super::support::compile(sheet).unwrap();
    let dom_doc = Document::parse(StringEventReader::from_str(source_xml)).unwrap();
    let dom_out = dom_sheet.collect_transform(&dom_doc).unwrap().into_output();

    let stream_sheet = super::support::compile_streaming(sheet).unwrap();
    let stream_bytes =
        collect_transform(stream_sheet.transform_bytes(memory()).unwrap(), source_xml).unwrap();
    let stream_out = String::from_utf8(stream_bytes).unwrap();

    assert!(
        stream_out.contains(r#"<results xmlns:keep="urn:keep">"#),
        "stylesheet namespace must be emitted on root wrapper: {stream_out}"
    );
    assert!(
        stream_out.contains(r#"<entry xmlns:row="urn:row"><id>1</id></entry>"#),
        "template namespace must be emitted once on entry without duplicating on child: {stream_out}"
    );
    assert_eq!(stream_out, dom_out);
}
