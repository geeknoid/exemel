//! Indented output, and the rejection of an indentation unit that is not XML whitespace.
//!
//! Every writer entry point rejects such a unit, in document and in fragment output, before it
//! writes any output.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use crate::support::{append, utf16};
use bytesbuf::mem::GlobalPool;
use exemel::model::DoctypeInfo;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::{BytesWriter, IoEventWriter};
use exemel::stream::{EventWriter, OutputEncoding, WriterOptions};
use std::num::NonZero;

const UNITS: [&str; 4] = ["<x/>", "x", "\u{a0}", "\u{2003}"];

/// The output written before the result, and the result.
type Outcome = (Vec<u8>, exemel::Result<()>);

/// `<a><b/></a>`, with the document boundary events unless `fragment` is set.
fn events(fragment: bool) -> Vec<XmlEvent<'static, 'static>> {
    let (a, b) = (XmlName::new("a"), XmlName::new("b"));
    let mut events = vec![
        XmlEvent::start_element(a),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
        XmlEvent::end_element(a),
    ];
    if !fragment {
        events.insert(
            0,
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
        );
        events.push(XmlEvent::new(EventKind::EndDocument));
    }
    events
}

fn event_writer(options: &WriterOptions, fragment: bool) -> Outcome {
    let memory = GlobalPool::new();
    let mut writer = EventWriter::with_options(options.clone(), &memory);
    let mut output = Vec::new();
    let write = || -> exemel::Result<()> {
        for event in &events(fragment) {
            for chunk in writer.push(event)? {
                append(&mut output, chunk?);
            }
        }
        if let Some(tail) = writer.finish()? {
            append(&mut output, tail);
        }
        Ok(())
    };
    let result = write();
    (output, result)
}

fn bytes_writer(options: &WriterOptions, fragment: bool) -> Outcome {
    let memory = GlobalPool::new();
    let mut writer = BytesWriter::with_options(options.clone(), &memory);
    let result = writer.push_many(events(fragment));
    match result.and_then(|()| writer.finish_bytes()) {
        Ok(view) => {
            let mut output = Vec::new();
            append(&mut output, view);
            (output, Ok(()))
        }
        Err(error) => (Vec::new(), Err(error)),
    }
}

fn io_writer(options: &WriterOptions, fragment: bool) -> Outcome {
    let memory = GlobalPool::new();
    let mut output = Vec::new();
    let mut writer = IoEventWriter::with_options(&mut output, options.clone(), &memory);
    let result = writer
        .push_many(events(fragment))
        .and_then(|()| writer.finish());
    drop(writer);
    (output, result)
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn chunks(chunks: impl Iterator<Item = exemel::Result<bytesbuf::BytesView>>) -> Outcome {
    let mut output = Vec::new();
    for chunk in chunks {
        match chunk {
            Ok(chunk) => append(&mut output, chunk),
            Err(error) => return (output, Err(error)),
        }
    }
    (output, Ok(()))
}

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn bytes(result: exemel::Result<Vec<u8>>) -> Outcome {
    match result {
        Ok(output) => (output, Ok(())),
        Err(error) => (Vec::new(), Err(error)),
    }
}

fn serialization(options: &WriterOptions) -> Outcome {
    use exemel::serialization::{Error, ToXmlEvents, WriteOptions};

    let options = WriteOptions::new().with_writer_options(options.clone());
    match 42_u32.to_bytes_with_options(XmlName::new("a"), &options) {
        Ok(output) => (output, Ok(())),
        Err(Error::Parse(error)) => (Vec::new(), Err(error)),
        Err(error) => panic!("expected an XML writer error, got {error}"),
    }
}

/// The outputs of the document stores, each named, in document and in fragment mode.
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
fn documents(options: &WriterOptions) -> Vec<(&'static str, Outcome)> {
    let mut outcomes = Vec::new();
    #[cfg(feature = "readwrite-dom")]
    outcomes.extend(read_write_documents(options));
    #[cfg(feature = "readonly-dom")]
    outcomes.extend(read_only_documents(options));
    outcomes
}

#[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
fn documents(_: &WriterOptions) -> Vec<(&'static str, Outcome)> {
    Vec::new()
}

/// The outputs of a `Document` that holds `<a><b/></a>`.
#[cfg(feature = "readwrite-dom")]
fn read_write_documents(options: &WriterOptions) -> Vec<(&'static str, Outcome)> {
    use exemel::dom::Document;

    let memory = GlobalPool::new();
    let mut document = Document::new().unwrap();
    document
        .append_element("a")
        .unwrap()
        .append_element("b")
        .unwrap();
    let element = document.document_element().unwrap().as_node();
    vec![
        (
            "Document bytes",
            bytes(document.to_bytes_with_options(options)),
        ),
        (
            "Document chunks",
            chunks(document.to_chunks_with_options(options.clone(), &memory)),
        ),
        (
            "Document element bytes",
            bytes(element.to_bytes_with_options(options)),
        ),
        (
            "Document element chunks",
            chunks(element.to_chunks_with_options(options.clone(), &memory)),
        ),
    ]
}

/// The outputs of a `ReadOnlyDocument` that holds `<a><b/></a>`.
#[cfg(feature = "readonly-dom")]
fn read_only_documents(options: &WriterOptions) -> Vec<(&'static str, Outcome)> {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;

    let memory = GlobalPool::new();
    let document = ReadOnlyDocument::parse(StringEventReader::from_str("<a><b/></a>")).unwrap();
    let element = document.document_element().unwrap().as_node();
    vec![
        (
            "ReadOnlyDocument bytes",
            bytes(document.to_bytes_with_options(options)),
        ),
        (
            "ReadOnlyDocument chunks",
            chunks(document.to_chunks_with_options(options.clone(), &memory)),
        ),
        (
            "ReadOnlyDocument element bytes",
            bytes(element.to_bytes_with_options(options)),
        ),
        (
            "ReadOnlyDocument element chunks",
            chunks(element.to_chunks_with_options(options.clone(), &memory)),
        ),
    ]
}

#[test]
fn every_entry_point_rejects_indentation_that_is_not_xml_whitespace() {
    for unit in UNITS {
        // One-byte chunks expose every byte that a writer emits before it fails.
        let options = WriterOptions::new()
            .with_indent(Some(unit.into()))
            .with_output_chunk_size(NonZero::new(1).unwrap());
        let fragments = options.clone().with_fragments(true);
        let mut outcomes = vec![
            ("EventWriter document", event_writer(&options, false)),
            ("EventWriter fragment", event_writer(&fragments, true)),
            ("BytesWriter document", bytes_writer(&options, false)),
            ("BytesWriter fragment", bytes_writer(&fragments, true)),
            ("IoEventWriter document", io_writer(&options, false)),
            ("IoEventWriter fragment", io_writer(&fragments, true)),
            ("serialization document", serialization(&options)),
        ];
        outcomes.extend(documents(&options));
        for (path, (output, result)) in outcomes {
            let output = String::from_utf8_lossy(&output);
            // Both checks run before the writer emits anything, so even the declaration that a
            // document starts with is never written.
            assert!(output.is_empty(), "{path} wrote {output:?} for {unit:?}");
            let Err(error) = result else {
                panic!("{path} accepted {unit:?}: {output}");
            };
            assert_eq!(
                error.context(),
                Some("indentation must contain only XML whitespace"),
                "{path} with {unit:?}: {error}"
            );
        }
    }
}

/// The output of `events` with two-space indentation.
fn indented(options: WriterOptions, events: &[XmlEvent<'_, '_>]) -> String {
    let memory = GlobalPool::new();
    let options = options.with_indent(Some("  ".into()));
    let mut writer = BytesWriter::with_utf8_options(options, &memory).unwrap();
    writer.push_many(events).unwrap();
    writer.finish_string().unwrap()
}

#[test]
fn indentation_batch_boundaries_preserve_output_and_one_byte_chunks() {
    for unit in [
        String::new(),
        "\t".into(),
        " ".repeat(62),
        " ".repeat(63),
        " ".repeat(64),
    ] {
        let expected = format!("<a>\n{unit}<b></b>\n</a>");
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            let expected = match encoding {
                OutputEncoding::Utf8 => expected.as_bytes().to_vec(),
                _ => utf16(&expected, encoding),
            };
            for chunk_size in [1, 4096] {
                let options = WriterOptions::new()
                    .with_indent(Some(unit.clone()))
                    .with_encoding(encoding)
                    .with_write_bom(encoding != OutputEncoding::Utf8)
                    .with_write_declaration(false)
                    .with_self_closing_empty_elements(false)
                    .with_output_chunk_size(NonZero::new(chunk_size).unwrap());
                for (output, result) in [
                    event_writer(&options, false),
                    bytes_writer(&options, false),
                    io_writer(&options, false),
                ] {
                    result.unwrap();
                    assert_eq!(output, expected);
                }
            }
        }
    }
}

#[test]
fn top_level_markup_starts_on_a_new_line() {
    let (a, b, c) = (XmlName::new("a"), XmlName::new("b"), XmlName::new("c"));
    let fragment = [
        XmlEvent::start_element(a),
        XmlEvent::end_element(a),
        XmlEvent::new(EventKind::Comment("note")),
        XmlEvent::new(EventKind::ProcessingInstruction {
            target: "p",
            data: "",
        }),
        XmlEvent::start_element(b),
        XmlEvent::start_element(c),
        XmlEvent::end_element(c),
        XmlEvent::end_element(b),
    ];
    assert_eq!(
        indented(WriterOptions::new().with_fragments(true), &fragment),
        "<a></a>\n<!--note-->\n<?p?>\n<b>\n  <c></c>\n</b>"
    );

    let document = [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::new(EventKind::Doctype(DoctypeInfo {
            name: "a".into(),
            public_id: None,
            system_id: None,
        })),
        XmlEvent::start_element(a),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
        XmlEvent::end_element(a),
        XmlEvent::new(EventKind::Comment("end")),
        XmlEvent::new(EventKind::EndDocument),
    ];
    assert_eq!(
        indented(WriterOptions::new(), &document),
        "<?xml version=\"1.0\"?>\n<!DOCTYPE a>\n<a>\n  <b></b>\n</a>\n<!--end-->"
    );
    assert_eq!(
        indented(
            WriterOptions::new(),
            &[&document[..1], &document[2..]].concat()
        ),
        "<?xml version=\"1.0\"?>\n<a>\n  <b></b>\n</a>\n<!--end-->"
    );
    assert_eq!(
        indented(
            WriterOptions::new().with_write_declaration(false),
            &document
        ),
        "<!DOCTYPE a>\n<a>\n  <b></b>\n</a>\n<!--end-->"
    );
}

#[test]
fn top_level_text_in_a_fragment_keeps_its_exact_form() {
    let (a, b) = (XmlName::new("a"), XmlName::new("b"));
    let options = WriterOptions::new().with_fragments(true);
    let leading = [
        XmlEvent::text("x"),
        XmlEvent::start_element(a),
        XmlEvent::end_element(a),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
    ];
    assert_eq!(indented(options.clone(), &leading), "x<a></a><b></b>");
    let between = [
        XmlEvent::start_element(a),
        XmlEvent::end_element(a),
        XmlEvent::text("x"),
        XmlEvent::new(EventKind::Comment("c")),
        XmlEvent::start_element(b),
        XmlEvent::end_element(b),
    ];
    assert_eq!(indented(options, &between), "<a></a>x<!--c--><b></b>");
}
