//! `BytesWriter` collection of events into owned bytes or strings.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use crate::owned_events::{event_fixture, reborrow};
use crate::support::{INPUT, OUTPUT, TrackingMemory, chunks, memory, same_error};
use bytesbuf::BytesView;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::serialization::ToXmlEvents;
use exemel::stream::adapters::{BytesWriter, StringEventReader};
use exemel::stream::{EventWriter, OutputEncoding};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Mutex;

#[test]
fn only_document_whitespace_is_literal_at_depth_zero() {
    let memory = memory();
    let root = XmlName::new("r");
    let mut document = BytesWriter::with_options(chunks(1).with_write_declaration(false), &memory);
    document
        .push_many([
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::text("\r"),
            XmlEvent::start_element(root),
            XmlEvent::text("\r"),
            XmlEvent::end_element(root),
            XmlEvent::text("\r"),
            XmlEvent::new(EventKind::EndDocument),
        ])
        .unwrap();
    assert_eq!(document.finish_string().unwrap(), "\r<r>&#13;</r>\r");

    let mut fragment = BytesWriter::with_options(chunks(1).with_fragments(true), &memory);
    fragment.push(&XmlEvent::text("\r")).unwrap();
    assert_eq!(fragment.finish_string().unwrap(), "&#13;");
}

#[test]
fn short_and_long_name_markup_crosses_tiny_provider_blocks_without_changing_output() {
    let long_prefix = "p".repeat(80);
    for prefix in ["p", "π", long_prefix.as_str()] {
        for len in [59, 60, 61, 62, 63, 128] {
            let local = "a".repeat(len);
            let input = format!(
                "<{prefix}:{local} xmlns:{prefix}=\"urn:x\" {prefix}:{local}=\"x&amp;\">é&amp;</{prefix}:{local}>"
            );
            event_fixture!(events, &input);
            let memory = memory();
            let options = chunks(7).with_write_declaration(false);
            let mut writer = BytesWriter::with_options(options, &memory);
            for event in &events {
                writer.push(event).unwrap();
            }
            assert_eq!(writer.finish_bytes().unwrap().to_vec(), input.as_bytes());
        }
    }
}

#[test]
fn exact_output_owned_and_borrowed_batches_and_options_lifetimes() {
    event_fixture!(events, INPUT);
    for size in [1, 2, 7, 65_536] {
        let memory = memory();
        let mut bytes = {
            let options = chunks(size);
            BytesWriter::with_options(options, &memory)
        };
        let mut string = {
            let options = chunks(size);
            BytesWriter::with_utf8_options(options, &memory).unwrap()
        };
        bytes.push_many(&events).unwrap();
        string.push_many(events.iter().map(reborrow)).unwrap();
        assert!(bytes.failure().is_none());
        assert!(string.failure().is_none());
        assert_eq!(bytes.finish_bytes().unwrap().to_vec(), OUTPUT.as_bytes());
        assert_eq!(string.finish_string().unwrap(), OUTPUT);
    }
}

#[test]
fn immediate_reader_and_encoder_frames_and_owned_results() {
    let (bytes, string) = {
        let memory = memory();
        let mut bytes = BytesWriter::new(&memory);
        let mut string = BytesWriter::new(&memory);
        let mut reader = StringEventReader::from_str(INPUT);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            bytes.push(&event).unwrap();
            string.push(&event).unwrap();
        }
        (
            bytes.finish_bytes().unwrap(),
            string.finish_string().unwrap(),
        )
    };
    assert_eq!(bytes.to_vec(), OUTPUT.as_bytes());
    assert_eq!(string, OUTPUT);

    let memory = memory();
    let mut encoder = "é<&".encoder(XmlName::new("r"));
    let mut string = BytesWriter::new(&memory);
    while let Some(frame) = encoder.next_event().unwrap() {
        string.push(&frame).unwrap();
    }
    assert_eq!(
        string.finish_string().unwrap(),
        "<?xml version=\"1.0\"?><r>é&lt;&amp;</r>"
    );
}

#[test]
fn collectors_share_a_type_and_choose_output_at_finish() {
    let memory = memory();
    event_fixture!(events, INPUT);
    let mut from_bytes: BytesWriter<'_> = BytesWriter::new(&memory);
    let mut from_string: BytesWriter<'_> = BytesWriter::new(&memory);
    from_bytes.push_many(&events).unwrap();
    from_string.push_many(&events).unwrap();
    assert_eq!(from_bytes.finish_string().unwrap(), OUTPUT);
    assert_eq!(
        from_string.finish_bytes().unwrap().to_vec(),
        OUTPUT.as_bytes()
    );
}

#[test]
fn string_completion_rejects_non_utf8_encoding_even_when_bytes_are_valid_utf8() {
    let memory = memory();
    event_fixture!(events, "<r/>");
    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        let options = chunks(1)
            .with_encoding(encoding)
            .with_write_declaration(false)
            .with_write_bom(false);
        let mut bytes = BytesWriter::with_options(options.clone(), &memory);
        bytes.push_many(&events).unwrap();
        let output = bytes.finish_bytes().unwrap().to_vec();
        assert!(output.contains(&0));
        String::from_utf8(output).unwrap();

        let mut string = BytesWriter::with_options(options.clone(), &memory);
        string.push_many(&events).unwrap();
        assert!(string.finish_string().unwrap_err().is_invalid_encoding());

        let mut failed = BytesWriter::with_options(options.clone(), &memory);
        let error = failed
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err();
        same_error(&failed.finish_string().unwrap_err(), &error);

        let mut incomplete = BytesWriter::with_options(options.clone(), &memory);
        incomplete.push_many(&events[..2]).unwrap();
        let mut reference = EventWriter::with_options(options, &memory);
        for event in &events[..2] {
            for chunk in reference.push(event).unwrap() {
                drop(chunk.unwrap());
            }
        }
        same_error(
            &incomplete.finish_string().unwrap_err(),
            &reference.finish().unwrap_err(),
        );
    }
}

#[test]
fn incomplete_and_invalid_sequences_match_event_writer_and_remain_failed() {
    let memory = memory();
    event_fixture!(valid, "<r>text</r>");
    for end in 0..valid.len() {
        let mut bytes = BytesWriter::new(&memory);
        let mut string = BytesWriter::new(&memory);
        bytes.push_many(&valid[..end]).unwrap();
        string.push_many(&valid[..end]).unwrap();
        bytes.finish_bytes().unwrap_err();
        string.finish_string().unwrap_err();
    }
    let invalid = [
        vec![XmlEvent::new(EventKind::EndDocument)],
        vec![reborrow(&valid[1])],
        vec![reborrow(&valid[0]), reborrow(&valid[0])],
        vec![reborrow(&valid[0]), XmlEvent::new(EventKind::EndDocument)],
        vec![reborrow(&valid[0]), reborrow(&valid[3])],
        vec![
            reborrow(&valid[0]),
            XmlEvent::new(EventKind::EntityReference("missing")),
        ],
        vec![
            reborrow(&valid[0]),
            XmlEvent::new(EventKind::Comment("bad--comment")),
        ],
        valid
            .iter()
            .map(reborrow)
            .chain([XmlEvent::new(EventKind::EndDocument)])
            .collect(),
        valid
            .iter()
            .map(reborrow)
            .chain([reborrow(&valid[1])])
            .collect(),
    ];
    for input in invalid {
        let mut original = EventWriter::new(&memory);
        let mut expected = None;
        for event in &input {
            let result = original.push(event).and_then(|chunks| {
                for chunk in chunks {
                    drop(chunk?);
                }
                Ok(())
            });
            if let Err(error) = result {
                expected = Some(error);
                break;
            }
        }
        let expected = expected.expect("invalid sequence");
        let mut bytes = BytesWriter::new(&memory);
        let mut string = BytesWriter::new(&memory);
        same_error(&bytes.push_many(&input).unwrap_err(), &expected);
        same_error(&string.push_many(&input).unwrap_err(), &expected);
        same_error(bytes.failure().unwrap(), &expected);
        same_error(string.failure().unwrap(), &expected);
        same_error(&bytes.push(&valid[0]).unwrap_err(), &expected);
        same_error(&string.push(&valid[0]).unwrap_err(), &expected);
        let calls = Cell::new(0);
        let later = || valid.iter().inspect(|_| calls.set(calls.get() + 1));
        same_error(&bytes.push_many(later()).unwrap_err(), &expected);
        same_error(&string.push_many(later()).unwrap_err(), &expected);
        assert_eq!(calls.get(), 0);
        same_error(&bytes.push_many(&valid[..0]).unwrap_err(), &expected);
        same_error(&string.push_many(&valid[..0]).unwrap_err(), &expected);
        same_error(&bytes.finish_bytes().unwrap_err(), &expected);
        same_error(&string.finish_string().unwrap_err(), &expected);
    }
}

#[test]
fn batch_stops_on_xml_error_and_does_not_consume_later_input() {
    let memory = memory();
    let calls = Cell::new(0);
    let input = [
        XmlEvent::new(EventKind::EndDocument),
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
    ];
    let mut writer = BytesWriter::new(&memory);
    writer
        .push_many(input.into_iter().inspect(|_| calls.set(calls.get() + 1)))
        .unwrap_err();
    assert_eq!(calls.get(), 1);
}

#[test]
fn segmented_collection_keeps_provider_storage_without_copying() {
    let retained: Vec<BytesView> = {
        let memory = TrackingMemory {
            inner: memory(),
            ranges: Mutex::new(BTreeMap::new()),
        };
        event_fixture!(events, INPUT);
        let mut retained = Vec::new();
        for size in [1, 7, 65_536] {
            let mut writer = BytesWriter::with_options(chunks(size), &memory);
            writer.push_many(&events).unwrap();
            let output = writer.finish_bytes().unwrap();
            assert!(output.slices().count() > 1);
            for (slice, _) in output.slices() {
                let start = slice.as_ptr() as usize;
                let ranges = memory.ranges.lock().unwrap();
                let (_, end) = ranges.range(..=start).next_back().unwrap();
                assert!(start + slice.len() <= *end);
            }
            retained.push(output);
        }
        retained
    };
    for bytes in retained {
        assert_eq!(bytes.to_vec(), OUTPUT.as_bytes());
    }
}
