//! `WriterOptions` and `OutputEncoding` effects on written output.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use crate::owned_events::event_fixture;
use std::collections::hash_map::DefaultHasher;

use crate::support::{append, chunks, events, memory, utf16};
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::BytesWriter;
use exemel::stream::{EventWriter, OutputEncoding, WriterOptions};
use std::hash::{Hash, Hasher};
use std::num::NonZero;

#[test]
fn configuration_is_a_borrowed_value_and_all_fields_participate() {
    fn hash(options: &WriterOptions) -> u64 {
        let mut hash = DefaultHasher::new();
        options.hash(&mut hash);
        hash.finish()
    }
    let default = WriterOptions::new();
    assert_eq!(default, WriterOptions::default());
    for changed in [
        default.clone().with_indent(Some("  ".into())),
        default.clone().with_write_declaration(false),
        default.clone().with_write_bom(true),
        default.clone().with_encoding(OutputEncoding::Utf16Be),
        default.clone().with_omit_duplicate_namespaces(true),
        default.clone().with_self_closing_empty_elements(true),
        default
            .clone()
            .with_output_chunk_size(NonZero::new(1).unwrap()),
    ] {
        assert_ne!(changed, default);
        assert_ne!(hash(&changed), hash(&default));
    }
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let mut writer = {
        let options = WriterOptions::new().with_write_declaration(false);
        BytesWriter::with_utf8_options(options, &memory).unwrap()
    };
    for event in events() {
        writer.push(&event).unwrap();
    }
    assert_eq!(writer.finish_string().unwrap(), "<r>hello &amp; é</r>");
}

#[cfg(feature = "std")]
#[test]
fn forwarded_declarations_match_output_encoding_and_roundtrip() {
    use exemel::stream::adapters::IoEventReader;

    for source in [
        b"<?xml version='1.0' encoding='ISO-8859-1'?><r>\xe9</r>".as_slice(),
        "<?xml version='1.0' encoding='UTF-8'?><r>é</r>".as_bytes(),
    ] {
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            for bom in [false, true] {
                let memory = memory();
                let options = chunks(1).with_encoding(encoding).with_write_bom(bom);
                let mut writer = BytesWriter::with_options(options, &memory);
                let mut reader = IoEventReader::from_reader(source);
                while let Some(event) = reader.next_event() {
                    writer.push(&event.unwrap()).unwrap();
                }
                let output = writer.finish_bytes().unwrap().to_vec();
                let (label, prefix) = match encoding {
                    OutputEncoding::Utf8 => ("UTF-8", b"\xef\xbb\xbf".as_slice()),
                    OutputEncoding::Utf16Le => ("UTF-16LE", b"\xff\xfe".as_slice()),
                    OutputEncoding::Utf16Be => ("UTF-16BE", b"\xfe\xff".as_slice()),
                    _ => unreachable!(),
                };
                assert_eq!(output.starts_with(prefix), bom);
                let mut restored = String::new();
                let mut reader = IoEventReader::from_reader(output.as_slice());
                while let Some(event) = reader.next_event() {
                    match event.unwrap().kind() {
                        EventKind::StartDocument {
                            declaration: Some(declaration),
                        } => {
                            assert_eq!(declaration.encoding.as_deref(), Some(label));
                        }
                        EventKind::Text(text) => restored.push_str(text),
                        _ => {}
                    }
                }
                assert_eq!(restored, "é", "{encoding:?}, BOM={bom}");
            }
        }
    }
}

#[test]
fn options_preserve_formatting_and_reject_non_utf8_strings_early() {
    let memory = memory();
    event_fixture!(
        events,
        "<?xml version='1.0'?><r xmlns:p='urn:p'><p:c xmlns:p='urn:p'/></r>"
    );
    let options = chunks(1)
        .with_write_declaration(false)
        .with_write_bom(true)
        .with_indent(Some("  ".into()))
        .with_omit_duplicate_namespaces(true);
    let mut writer = BytesWriter::with_utf8_options(options, &memory).unwrap();
    writer.push_many(&events).unwrap();
    assert_eq!(
        writer.finish_string().unwrap(),
        "\u{feff}<r xmlns:p=\"urn:p\">\n  <p:c></p:c>\n</r>"
    );

    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        let options = chunks(1).with_encoding(encoding).with_write_bom(true);
        assert!(
            BytesWriter::with_utf8_options(options.clone(), &memory)
                .unwrap_err()
                .is_invalid_encoding()
        );
        event_fixture!(events, "<r>é😀</r>");
        let mut writer = BytesWriter::with_options(options, &memory);
        writer.push_many(events).unwrap();
        assert_eq!(
            writer.finish_bytes().unwrap().to_vec(),
            utf16("<?xml version=\"1.0\"?><r>é😀</r>", encoding)
        );
    }
}

#[test]
fn self_closing_empty_elements_applies_only_to_elements_without_content() {
    let memory = memory();
    let xml =
        "<?xml version='1.0'?><r xmlns:p='urn:p'><a/><p:b x='1'></p:b><c>t</c><d><e/></d></r>";
    event_fixture!(events, xml);
    for (self_closing, indent, expected) in [
        (
            false,
            None,
            "<r xmlns:p=\"urn:p\"><a></a><p:b x=\"1\"></p:b><c>t</c><d><e></e></d></r>",
        ),
        (
            true,
            None,
            "<r xmlns:p=\"urn:p\"><a/><p:b x=\"1\"/><c>t</c><d><e/></d></r>",
        ),
        (
            true,
            Some("  "),
            "<r xmlns:p=\"urn:p\">\n  <a/>\n  <p:b x=\"1\"/>\n  <c>t</c>\n  <d>\n    <e/>\n  </d>\n</r>",
        ),
    ] {
        // One-byte chunks put a chunk boundary inside each held-back start tag.
        let options = chunks(1)
            .with_write_declaration(false)
            .with_indent(indent.map(Into::into))
            .with_self_closing_empty_elements(self_closing);
        let mut writer = BytesWriter::with_utf8_options(options, &memory).unwrap();
        writer.push_many(&events).unwrap();
        assert_eq!(writer.finish_string().unwrap(), expected);
    }

    let options = chunks(1)
        .with_self_closing_empty_elements(true)
        .with_encoding(OutputEncoding::Utf16Be)
        .with_write_bom(true);
    let empty = XmlName::new("empty");
    let mut writer = BytesWriter::with_options(options, &memory);
    writer
        .push_many([
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(empty),
            XmlEvent::end_element(empty),
            XmlEvent::new(EventKind::EndDocument),
        ])
        .unwrap();
    assert_eq!(
        writer.finish_bytes().unwrap().to_vec(),
        utf16("<?xml version=\"1.0\"?><empty/>", OutputEncoding::Utf16Be)
    );
}

#[test]
fn self_closing_start_tags_close_before_content_and_at_a_flush() {
    let memory = memory();
    let options = WriterOptions::new()
        .with_fragments(true)
        .with_self_closing_empty_elements(true);
    let (a, b) = (XmlName::new("a"), XmlName::new("b"));
    let mut writer = EventWriter::with_options(options, &memory);
    let events = [
        XmlEvent::start_element(a),
        XmlEvent::text(""),
        XmlEvent::end_element(a),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
        XmlEvent::start_element(a),
        XmlEvent::new(EventKind::Comment("c")),
        XmlEvent::end_element(a),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
    ];
    let mut output = Vec::new();
    for (index, event) in events.iter().enumerate() {
        if index == 4 {
            append(&mut output, writer.flush().unwrap().unwrap());
            assert_eq!(output, b"<a></a><b>");
        }
        for chunk in writer.push(event).unwrap() {
            append(&mut output, chunk.unwrap());
        }
    }
    if let Some(tail) = writer.finish().unwrap() {
        append(&mut output, tail);
    }
    assert_eq!(output, b"<a></a><b></b><a><!--c--></a><b/>");
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn documents_write_self_closing_empty_elements_only_when_asked() {
    use exemel::dom::Document;
    use exemel::stream::adapters::StringEventReader;

    let parsed = Document::parse(StringEventReader::from_str("<r><a/><b>t</b></r>")).unwrap();
    let mut built = Document::new().unwrap();
    built
        .root_mut()
        .into_node()
        .append_element("r")
        .unwrap()
        .append_element("a")
        .unwrap();
    for (self_closing, parsed_xml, built_xml) in [
        (false, "<r><a></a><b>t</b></r>", "<r><a></a></r>"),
        (true, "<r><a/><b>t</b></r>", "<r><a/></r>"),
    ] {
        let options = WriterOptions::new()
            .with_write_declaration(false)
            .with_self_closing_empty_elements(self_closing);
        for (document, expected) in [(&parsed, parsed_xml), (&built, built_xml)] {
            let bytes = document.to_bytes_with_options(&options).unwrap();
            assert_eq!(String::from_utf8(bytes).unwrap(), expected);
            let mut chunked = Vec::new();
            let small = options
                .clone()
                .with_output_chunk_size(NonZero::new(1).unwrap());
            for chunk in document.to_chunks_with_options(small, &memory()) {
                append(&mut chunked, chunk.unwrap());
            }
            assert_eq!(String::from_utf8(chunked).unwrap(), expected);
        }
    }
}
