//! Caller-fed byte parsing and operation lifetime contracts.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "reader protocol regressions"
)]

#[cfg(feature = "std")]
use crate::support::recording::{byte_events, io_events};
use core::mem;

use bytesbuf::BytesView;
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::Position;
use exemel::model;
use exemel::stream::{
    ByteReader, EventWriter, ReaderItem, ReaderItems, ReaderOptions, WriterOptions,
};
use exemel::{
    Error, ErrorCategory,
    model::{EventKind as XmlEvent, QName},
};
use std::num::NonZero;

fn drain<B: AsRef<[u8]>>(operation: &mut ReaderItems<'_, B>) -> Result<Vec<String>, Error> {
    let mut events = Vec::new();
    while let Some(step) = operation.next_item() {
        match step? {
            ReaderItem::Event(event) => match event.kind() {
                XmlEvent::StartDocument { .. } => events.push("start".into()),
                XmlEvent::EndDocument => events.push("end".into()),
                XmlEvent::StartElement { name, .. } => {
                    events.push(format!(
                        "<{}",
                        QName {
                            prefix: name.prefix,
                            local: name.local
                        }
                    ));
                }
                XmlEvent::EndElement { name, .. } => {
                    events.push(format!(
                        "</{}",
                        QName {
                            prefix: name.prefix,
                            local: name.local
                        }
                    ));
                }
                XmlEvent::Text(text) | XmlEvent::CData(text) => {
                    events.push(format!("text:{text}"));
                }
                _ => {}
            },
            ReaderItem::Resource(_) => panic!("unexpected resource"),
        }
    }
    Ok(events)
}

fn parse(chunks: impl IntoIterator<Item = Vec<u8>>) -> Vec<String> {
    let mut reader = ByteReader::new();
    let mut events = Vec::new();
    for chunk in chunks {
        events.extend(drain(&mut reader.push(chunk).unwrap()).unwrap());
    }
    events.extend(drain(&mut reader.finish().unwrap()).unwrap());
    events
}

#[test]
fn retained_values_survive_byte_operation_compaction_and_finalization() {
    use std::borrow::Cow;

    fn retain(
        event: &model::XmlEvent<'_, 'static>,
        texts: &mut Vec<Cow<'static, str>>,
        attributes: &mut Vec<Cow<'static, str>>,
    ) {
        if let Some(text) = event.text_cow() {
            assert!(matches!(&text, Cow::Owned(_)));
            texts.push(text);
        }
        if let Some(value) = event.attribute_cow(None, "a") {
            assert!(matches!(&value, Cow::Owned(_)));
            attributes.push(value);
        }
    }

    let first = "a".repeat(20_000);
    let second = "b".repeat(20_000);
    let xml = format!("<r><n a='first'>{first}</n><n a='second'>{second}</n></r>");
    let mut texts = Vec::new();
    let mut attributes = Vec::new();
    {
        let mut reader = ByteReader::new();
        let mut operation = reader.push(xml.as_bytes()).unwrap();
        while let Some(item) = operation.next_item() {
            let ReaderItem::Event(event) = item.unwrap() else {
                panic!("unexpected resource");
            };
            retain(&event, &mut texts, &mut attributes);
        }
        drop(operation);
        let mut operation = reader.finish().unwrap();
        while let Some(item) = operation.next_item() {
            let ReaderItem::Event(event) = item.unwrap() else {
                panic!("unexpected resource");
            };
            retain(&event, &mut texts, &mut attributes);
        }
    }
    assert_eq!(texts.concat(), first + &second);
    assert_eq!(attributes, ["first", "second"]);
}

#[test]
fn borrowed_mapping_owns_byte_reader_text_across_refills() {
    use exemel::serialization::{FromXmlEventsBorrowed, Limits};
    use std::borrow::Cow;

    let expected = "λ".repeat(20_000);
    let xml = format!("<n>{expected}</n>");
    let mut decoder = Cow::<'static, str>::borrowed_decoder(Limits::default());
    let mut reader = ByteReader::new();
    for chunk in xml.as_bytes().chunks(4096) {
        let mut operation = reader.push(chunk).unwrap();
        while let Some(item) = operation.next_item() {
            let ReaderItem::Event(event) = item.unwrap() else {
                panic!("unexpected resource");
            };
            decoder.push(&event).unwrap();
        }
    }
    let mut operation = reader.finish().unwrap();
    while let Some(item) = operation.next_item() {
        let ReaderItem::Event(event) = item.unwrap() else {
            panic!("unexpected resource");
        };
        decoder.push(&event).unwrap();
    }
    drop(operation);
    let value = decoder.finish().unwrap();
    assert!(matches!(&value, Cow::Owned(_)));
    assert_eq!(value, expected);
}

#[test]
fn decoding_errors_keep_the_valid_prefix_position_after_compaction() {
    let prefix = format!("<r>\né\r\n{}", "a".repeat(20 * 1024));
    for suffix in [&[0xff][..], &[0xc3, b'!'][..], &[0xc3][..]] {
        let mut reader = ByteReader::new();
        drain(&mut reader.push(prefix.as_bytes()).unwrap()).unwrap();
        let mut failure = None;
        for &byte in suffix {
            if let Err(error) = drain(&mut reader.push([byte]).unwrap()) {
                failure = Some(error);
                break;
            }
        }
        let error = failure.unwrap_or_else(|| drain(&mut reader.finish().unwrap()).unwrap_err());
        assert!(error.is_invalid_encoding(), "{error:?}");
        assert_eq!(
            error.position(),
            Position::new(prefix.len(), 3, 20 * 1024 + 1)
        );
    }
}

#[test]
fn illegal_character_positions_survive_byte_operation_compaction() {
    use std::fmt::Write as _;

    let mut doc = String::from("<r>\n");
    for i in 0..6_000 {
        write!(doc, "<i>line {i} \u{e9}</i>\r\n").unwrap();
    }
    doc.push_str("<i>bad \u{e9}\u{1}</i></r>");
    let expected = Position::new(doc.find('\u{1}').unwrap(), 6_002, 9);
    for chunk in [1_000, 8_192] {
        let mut reader = ByteReader::new();
        let mut failure = None;
        for piece in doc.as_bytes().chunks(chunk) {
            if let Err(error) = drain(&mut reader.push(piece).unwrap()) {
                failure = Some(error);
                break;
            }
        }
        let error = failure.unwrap_or_else(|| drain(&mut reader.finish().unwrap()).unwrap_err());
        assert!(error.is_well_formedness(), "{error:?}");
        assert_eq!(error.position(), expected, "chunk {chunk}");
    }
}

#[test]
fn encoded_chunks_split_at_every_boundary() {
    let xml = "<?xml version='1.0'?><r a='é'>𐀀&amp;x<c/></r>";
    let utf8 = [b"\xef\xbb\xbf".as_slice(), xml.as_bytes()].concat();
    let utf16: Vec<_> = [0xff, 0xfe]
        .into_iter()
        .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    for bytes in [utf8, utf16] {
        for split in 0..=bytes.len() {
            let events = parse([bytes[..split].to_vec(), Vec::new(), bytes[split..].to_vec()]);
            assert_eq!(events.iter().filter(|e| e.as_str() == "start").count(), 1);
            assert_eq!(events.last().unwrap(), "end");
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e.starts_with('<'))
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                ["<r", "<c", "</c", "</r"]
            );
            let text = events
                .iter()
                .filter_map(|e| e.strip_prefix("text:"))
                .collect::<String>();
            assert_eq!(text, "𐀀&x", "split {split}");
        }
        let events = parse(bytes.chunks(1).map(<[u8]>::to_vec));
        assert_eq!(events.last().unwrap(), "end");
    }
}

#[test]
fn legacy_encoding_decodes_and_empty_input_fails_at_finish() {
    let events = parse(
        b"<?xml version='1.0' encoding='windows-1252'?><r>\x80</r>"
            .chunks(1)
            .map(<[u8]>::to_vec),
    );
    assert!(events.iter().any(|e| e == "text:€"));
    let mut reader = ByteReader::new();
    drain(&mut reader.push([]).unwrap()).unwrap();
    let error = drain(&mut reader.finish().unwrap()).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
}

#[test]
fn byte_reader_restores_xml_space_across_input_and_element_boundaries() {
    use exemel::model::XmlSpace;

    let mut reader = ByteReader::default();
    assert_eq!(reader.xml_space(), XmlSpace::Default);
    for (input, space) in [
        ("<r xml:space='preserve'>", XmlSpace::Preserve),
        ("<child xml:space='default'>", XmlSpace::Default),
        ("</child>", XmlSpace::Preserve),
        ("</r>", XmlSpace::Default),
    ] {
        drain(&mut reader.push(input.as_bytes()).unwrap()).unwrap();
        assert_eq!(reader.xml_space(), space, "{input}");
    }
    assert_eq!(
        drain(&mut reader.finish().unwrap())
            .unwrap()
            .last()
            .unwrap(),
        "end"
    );
}

#[test]
fn finalization_reports_truncated_encoding_and_xml_once() {
    for bytes in [&b"<r>\xf0\x9f"[..], &b"<r>"[..], &b"\xff\xfe\x00"[..]] {
        let mut reader = ByteReader::new();
        drain(&mut reader.push(bytes).unwrap()).unwrap();
        let mut operation = reader.finish().unwrap();
        let error = drain(&mut operation).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(operation.failure(), Some(&error));
        assert!(operation.next_item().is_none());
        assert!(operation.next_item().is_none());
    }
}

#[test]
fn parse_decode_and_limit_failures_remain_sticky() {
    for (bytes, options, category) in [
        (
            &b"<r></wrong>"[..],
            ReaderOptions::default(),
            ErrorCategory::InvalidInput,
        ),
        (
            &b"<r>\xff</r>"[..],
            ReaderOptions::default(),
            ErrorCategory::InvalidInput,
        ),
        (
            &b"<r/>"[..],
            ReaderOptions::default().with_max_document_size(3),
            ErrorCategory::ResourceLimit,
        ),
    ] {
        let mut reader = ByteReader::with_options(&options);
        let original = {
            let mut operation = reader.push(bytes).unwrap();
            let error = drain(&mut operation).unwrap_err();
            assert_eq!(error.category(), category);
            assert!(operation.next_item().is_none());
            error
        };
        assert_eq!(reader.failure(), Some(&original));
        assert_eq!(reader.push(b"<valid/>").unwrap_err(), original);
        assert_eq!(reader.finish().unwrap_err(), original);
    }
}

#[test]
fn abandoned_and_forgotten_operations_cancel_without_losing_prior_errors() {
    let mut reader = ByteReader::new();
    drop(reader.push(b"<r/>").unwrap());
    assert_eq!(
        reader.failure().unwrap().category(),
        ErrorCategory::Cancelled
    );
    assert_eq!(
        reader.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );

    let mut reader = ByteReader::new();
    mem::forget(reader.push(b"<r/>").unwrap());
    assert_eq!(
        reader.push([]).unwrap_err().category(),
        ErrorCategory::Cancelled
    );
    assert_eq!(
        reader.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
}

#[test]
fn input_is_owned_by_the_operation_and_events_survive_it() {
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Debug)]
    struct Input {
        bytes: Vec<u8>,
        drops: Rc<Cell<usize>>,
    }
    impl AsRef<[u8]> for Input {
        fn as_ref(&self) -> &[u8] {
            &self.bytes
        }
    }
    impl Drop for Input {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }
    let drops = Rc::new(Cell::new(0));
    let mut reader = ByteReader::new();
    let mut operation = reader
        .push(Input {
            bytes: b"<r>retained</r>".to_vec(),
            drops: Rc::clone(&drops),
        })
        .unwrap();
    let mut saved = None;
    while let Some(step) = operation.next_item() {
        if let ReaderItem::Event(event) = step.unwrap()
            && let XmlEvent::Text(text) = event.kind()
        {
            saved = Some(text.to_owned());
        }
    }
    assert_eq!(drops.get(), 0);
    drop(operation);
    assert_eq!(drops.get(), 1);
    assert_eq!(saved.unwrap(), "retained");
    drain(&mut reader.finish().unwrap()).unwrap();
}

#[test]
fn later_pushes_still_validate_character_data_terminators() {
    let mut reader = ByteReader::new();
    {
        let mut operation = reader.push(b"<r>").expect("opening tag push must succeed");
        while let Some(item) = operation.next_item() {
            item.expect("opening tag events must succeed");
        }
    }
    let mut operation = reader
        .push(b"]]></r>")
        .expect("closing chunk push must succeed");
    let mut rejected = false;
    while let Some(item) = operation.next_item() {
        if let Err(error) = item {
            assert!(error.is_well_formedness());
            rejected = true;
        }
    }
    assert!(rejected);
}

#[test]
fn configured_reader_outlives_its_options_and_complete_operation_is_exhausted() {
    let mut reader = {
        let options = ReaderOptions::default().with_max_depth(1);
        ByteReader::with_options(&options)
    };
    drain(&mut reader.push(b"<r/>").unwrap()).unwrap();
    let mut operation = reader.finish().unwrap();
    let events = drain(&mut operation).unwrap();
    assert_eq!(events.last().unwrap(), "end");
    assert!(operation.failure().is_none());
    assert!(operation.next_item().is_none());
}

fn forward(
    operation: &mut ReaderItems<'_, impl AsRef<[u8]>>,
    writer: &mut EventWriter<'_>,
    output: &mut Vec<BytesView>,
) {
    while let Some(step) = operation.next_item() {
        match step.unwrap() {
            ReaderItem::Event(event) => {
                output.extend(writer.push(&event).unwrap().map(Result::unwrap));
            }
            ReaderItem::Resource(_) => panic!("input has no external resources"),
        }
    }
}

#[test]
fn items_compose_with_event_writer_without_adapters() {
    let mut output = Vec::new();
    {
        let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
        let mut reader = ByteReader::new();
        let mut writer =
            EventWriter::with_options(WriterOptions::new().with_write_declaration(false), &memory);
        for chunk in b"<r a='&amp;'>caf\xc3\xa9 &lt;</r>".chunks(1) {
            forward(&mut reader.push(chunk).unwrap(), &mut writer, &mut output);
        }
        forward(&mut reader.finish().unwrap(), &mut writer, &mut output);
        output.extend(writer.finish().unwrap());
    };
    let mut bytes = Vec::new();
    for mut chunk in output {
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    assert_eq!(bytes, b"<r a=\"&amp;\">caf\xc3\xa9 &lt;</r>");
}

#[cfg(feature = "std")]
#[test]
fn attribute_equals_whitespace_waits_for_the_next_chunk() {
    let xml = concat!(
        "<!DOCTYPE doc [\r\n",
        "<!ELEMENT doc (#PCDATA)>\r\n",
        "<!ATTLIST doc a1 CDATA #IMPLIED>\r\n",
        "]>\r\n",
        "<doc a1 = \"v1\"></doc>\r\n",
    );
    for split in [89, 90, 91] {
        let chunks = [&xml.as_bytes()[..split], &xml.as_bytes()[split..]];
        for result in [
            byte_events(&chunks, ReaderOptions::default()),
            io_events(&chunks, ReaderOptions::default()),
        ] {
            assert_eq!(result.unwrap(), ["start doc", "a1=v1", "end doc", "done"]);
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn iana_aliases_of_latin1_and_ascii_decode_as_those_charsets() {
    // Windows-1252 would read 0x85 as U+2026 and 0x80 as U+20AC.
    let bytes = b"<?xml version='1.0' encoding='ISO_8859-1'?><r>\x85\x80</r>";
    for result in [
        byte_events(&[bytes], ReaderOptions::default()),
        io_events(&[bytes], ReaderOptions::default()),
    ] {
        assert_eq!(
            result.unwrap(),
            ["start r", "text \u{85}\u{80}", "end r", "done"]
        );
    }
    let bytes = b"<?xml version='1.0' encoding='ANSI_X3.4-1968'?><r>\x80</r>";
    for result in [
        byte_events(&[bytes], ReaderOptions::default()),
        io_events(&[bytes], ReaderOptions::default()),
    ] {
        assert!(result.unwrap_err().is_invalid_encoding());
    }
}

#[cfg(feature = "std")]
#[test]
fn long_declarations_choose_the_complete_encoding_label() {
    for label in ["iso-8859-1", "unknown-encoding-label"] {
        let declaration = format!("<?xml version='1.0'{}encoding='{label}'?>", " ".repeat(420));
        let mut bytes = declaration.as_bytes().to_vec();
        bytes.extend_from_slice(b"<r>caf\xe9</r>");
        for split in [
            1,
            399,
            400,
            401,
            declaration.len() - 1,
            declaration.len(),
            bytes.len(),
        ] {
            let chunks = [&bytes[..split], &bytes[split..]];
            for result in [
                byte_events(&chunks, ReaderOptions::default()),
                io_events(&chunks, ReaderOptions::default()),
            ] {
                if label == "iso-8859-1" {
                    assert_eq!(result.unwrap(), ["start r", "text café", "end r", "done"]);
                } else {
                    assert!(result.unwrap_err().is_invalid_encoding());
                }
            }
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn utf16_bom_rejects_opposite_endian_encoding_declaration() {
    // UTF-16LE BOM + encoding="UTF-16BE" (and BE BOM + UTF-16LE) must be rejected as
    // InvalidEncoding, while matching endianness and generic "UTF-16" succeed.
    let encode_utf16 = |decl: &str, le: bool| {
        let mut bytes = if le {
            vec![0xFF, 0xFE]
        } else {
            vec![0xFE, 0xFF]
        };
        for unit in decl.encode_utf16() {
            bytes.extend_from_slice(&if le {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        bytes
    };

    for (decl, le) in [
        ("<?xml version='1.0' encoding='UTF-16BE'?><r/>", true),
        ("<?xml version='1.0' encoding='UTF-16LE'?><r/>", false),
    ] {
        let bytes = encode_utf16(decl, le);
        for result in [
            byte_events(&[&bytes], ReaderOptions::default()),
            io_events(&[&bytes], ReaderOptions::default()),
        ] {
            assert!(
                result.unwrap_err().is_invalid_encoding(),
                "mismatched BOM and declaration must fail: {decl} (le={le})"
            );
        }
    }

    for (decl, le) in [
        ("<?xml version='1.0' encoding='UTF-16LE'?><r/>", true),
        ("<?xml version='1.0' encoding='UTF-16BE'?><r/>", false),
        ("<?xml version='1.0' encoding='UTF-16'?><r/>", true),
        ("<?xml version='1.0' encoding='UTF-16'?><r/>", false),
    ] {
        let bytes = encode_utf16(decl, le);
        for result in [
            byte_events(&[&bytes], ReaderOptions::default()),
            io_events(&[&bytes], ReaderOptions::default()),
        ] {
            assert_eq!(result.unwrap(), ["start r", "end r", "done"]);
        }
    }
}
