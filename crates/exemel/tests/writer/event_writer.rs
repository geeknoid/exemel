//! `EventWriter` sessions: chunked output, flushing, completion, validation, and cancellation.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use crate::owned_events::reborrow;
use std::mem;
use std::panic::AssertUnwindSafe;

use crate::support::{TrackingMemory, append, chunks, events, memory, options};
use bytesbuf::BytesView;
use bytesbuf::mem::testing::FixedBlockMemory;
use core::iter;
use exemel::ErrorCategory;
use exemel::model::Attribute;
use exemel::model::Declaration;
use exemel::model::{EventKind, NamespaceBinding, XmlEvent, XmlName};
#[cfg(feature = "std")]
use exemel::stream::OutputEncoding;
use exemel::stream::ReaderItem;
use exemel::stream::adapters::EventReader;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventWriter;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{EventWriter, WriterOptions};
use std::collections::BTreeMap;
use std::num::NonZero;
use std::panic;
use std::str;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::vec;

fn bytes(chunks: impl IntoIterator<Item = exemel::Result<BytesView>>) -> Vec<u8> {
    let mut bytes = Vec::new();
    for chunk in chunks {
        let mut chunk = chunk.unwrap();
        assert!(!chunk.is_empty());
        assert!(chunk.len() <= 65_536);
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    bytes
}

#[test]
fn ordinary_attributes_cannot_become_namespace_declarations() {
    for name in [
        XmlName::new("xmlns"),
        XmlName {
            prefix: Some("xmlns"),
            namespace: Some("http://www.w3.org/2000/xmlns/"),
            local: "p",
        },
    ] {
        let memory = memory();
        let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        );
        let attributes = [Attribute {
            name,
            value: "urn:injected",
        }];
        let event = XmlEvent::start_element(XmlName::new("r"))
            .with_attributes(&attributes)
            .unwrap();
        let result = writer
            .push(&event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
        assert!(result.is_err(), "{name:?}");
    }
}

#[test]
fn writer_rejects_reserved_namespace_rebindings() {
    for (prefix, uri) in [
        (Some("xml"), "urn:other"),
        (Some("p"), "http://www.w3.org/XML/1998/namespace"),
        (None, "http://www.w3.org/XML/1998/namespace"),
        (Some("xmlns"), "urn:other"),
        (Some("p"), "http://www.w3.org/2000/xmlns/"),
        (None, "http://www.w3.org/2000/xmlns/"),
        (Some("p"), ""),
    ] {
        let memory = memory();
        let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        );
        let bindings = [NamespaceBinding { prefix, uri }];
        let event = XmlEvent::start_element(XmlName::new("r"))
            .with_namespaces(&bindings)
            .unwrap();
        let result = writer
            .push(&event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
        assert!(result.is_err(), "{prefix:?}={uri}");
    }
}

#[test]
fn one_start_tag_cannot_declare_a_prefix_twice() {
    let binding = |prefix, uri| NamespaceBinding { prefix, uri };
    let different = [binding(Some("p"), "urn:a"), binding(Some("p"), "urn:b")];
    let defaults = [binding(None, "urn:a"), binding(None, "urn:b")];
    let identical = [binding(Some("p"), "urn:a"), binding(Some("p"), "urn:a")];
    let prefixes = (0..40).map(|index| format!("p{index}")).collect::<Vec<_>>();
    let many = |uri| {
        let mut bindings = prefixes
            .iter()
            .map(|prefix| binding(Some(prefix.as_str()), "urn:a"))
            .collect::<Vec<_>>();
        bindings.push(binding(Some("p7"), uri));
        bindings
    };
    let (many_different, many_identical) = (many("urn:b"), many("urn:a"));
    for (bindings, omit, accepted) in [
        (&different[..], false, false),
        (&different[..], true, false),
        (&defaults[..], false, false),
        (&defaults[..], true, false),
        (&identical[..], false, false),
        (&identical[..], true, true),
        (&*many_different, true, false),
        (&*many_identical, false, false),
        (&*many_identical, true, true),
    ] {
        let memory = memory();
        let options = || WriterOptions::new().with_omit_duplicate_namespaces(omit);
        let mut writer = EventWriter::with_options(options(), &memory);
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        );
        let event = XmlEvent::start_element(XmlName::new("r"))
            .with_namespaces(bindings)
            .unwrap();
        let result = writer
            .push(&event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
        assert_eq!(
            result.is_ok(),
            accepted,
            "{} bindings, omit={omit}",
            bindings.len()
        );
        if !accepted {
            assert_eq!(result.unwrap_err().category(), ErrorCategory::InvalidInput);
        }

        #[cfg(feature = "std")]
        {
            let mut io = IoEventWriter::with_options(Vec::new(), options(), &memory);
            let result = io.document_with(&event, |_| Ok(()));
            assert_eq!(result.is_ok(), accepted, "scoped, omit={omit}");
        }
    }
}

#[test]
fn xml11_output_writes_restricted_and_line_end_characters_as_references() {
    let text = "a\u{85}b\u{80}c\u{1}d\u{2028}e\u{7f}<\r";
    let declaration = Declaration {
        version: Some("1.1".into()),
        ..Default::default()
    };
    let attributes = [Attribute {
        name: XmlName::new("v"),
        value: text,
    }];
    let memory = memory();
    let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
    let mut output = Vec::new();
    for event in [
        XmlEvent::new(EventKind::StartDocument {
            declaration: Some(&declaration),
        }),
        XmlEvent::start_element(XmlName::new("r"))
            .with_attributes(&attributes)
            .unwrap(),
        XmlEvent::text(text),
        XmlEvent::new(EventKind::EndElement {
            name: XmlName::new("r"),
        }),
        XmlEvent::new(EventKind::EndDocument),
    ] {
        output.extend(bytes(writer.push(&event).unwrap()));
    }
    output.extend(bytes(writer.finish().unwrap().into_iter().map(Ok)));
    let xml = String::from_utf8(output).unwrap();
    assert!(
        xml.contains(">a&#x85;b&#x80;c&#x1;d&#x2028;e&#x7F;&lt;&#13;<"),
        "{xml}"
    );

    let mut reader = StringEventReader::from_str(&xml);
    let (mut content, mut value) = (String::new(), None);
    while let Some(event) = EventReader::next_event(&mut reader) {
        let event = event.unwrap();
        match event.kind() {
            EventKind::Text(part) => content.push_str(part),
            EventKind::StartElement { attributes, .. } => {
                value = attributes.get(None, "v").map(String::from);
            }
            _ => {}
        }
    }
    assert_eq!(content, text);
    assert_eq!(value.as_deref(), Some(text));
}

#[test]
fn xml11_output_rejects_restricted_characters_in_unescapable_markup() {
    let declaration = Declaration {
        version: Some("1.1".into()),
        ..Default::default()
    };
    for (event, xml11_only) in [
        (XmlEvent::new(EventKind::Comment("a\u{80}b")), true),
        (
            XmlEvent::new(EventKind::ProcessingInstruction {
                target: "pi",
                data: "a\u{9f}b",
            }),
            true,
        ),
        (XmlEvent::new(EventKind::Comment("a\u{1}b")), false),
    ] {
        for version in ["1.0", "1.1"] {
            let declaration = Declaration {
                version: Some(version.into()),
                ..declaration.clone()
            };
            let memory = memory();
            let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
            for opener in [
                XmlEvent::new(EventKind::StartDocument {
                    declaration: Some(&declaration),
                }),
                XmlEvent::start_element(XmlName::new("r")),
            ] {
                bytes(writer.push(&opener).unwrap());
            }
            let result = writer
                .push(&event)
                .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
            assert_eq!(
                result.is_ok(),
                version == "1.0" && xml11_only,
                "{version}: {event:?}"
            );
        }
    }
}

#[test]
fn processing_instruction_targets_must_not_contain_a_colon() {
    for (target, accepted) in [("a:b", false), (":b", false), ("a", true)] {
        let memory = memory();
        let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        );
        let event = XmlEvent::new(EventKind::ProcessingInstruction {
            target,
            data: "data",
        });
        let result = writer
            .push(&event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
        assert_eq!(result.is_ok(), accepted, "{target}");
    }
}

#[test]
fn names_that_are_not_xml_names_report_invalid_name_errors() {
    use exemel::model::{Attribute, DoctypeInfo, XmlText};

    let attributes = [Attribute {
        name: XmlName::new("a b"),
        value: "v",
    }];
    let namespaces = [NamespaceBinding {
        prefix: Some("p q"),
        uri: "urn:p",
    }];
    let bad_prefix = XmlName {
        prefix: Some("1p"),
        namespace: Some("urn:p"),
        local: "r",
    };
    let cases = [
        XmlEvent::start_element(XmlName::new("1r")),
        XmlEvent::start_element(bad_prefix),
        XmlEvent::start_element(XmlName::new("r"))
            .with_attributes(&attributes)
            .unwrap(),
        XmlEvent::start_element(XmlName::new("r"))
            .with_namespaces(&namespaces)
            .unwrap(),
        XmlEvent::new(EventKind::ProcessingInstruction {
            target: "1t",
            data: "",
        }),
        XmlEvent::new(EventKind::Doctype(DoctypeInfo {
            name: XmlText::from("1r"),
            public_id: None,
            system_id: None,
        })),
    ];
    for event in &cases {
        let memory = memory();
        let mut writer = EventWriter::with_options(WriterOptions::new(), &memory);
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: None,
                }))
                .unwrap(),
        );
        let error = writer
            .push(event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())))
            .unwrap_err();
        assert!(error.is_invalid_name(), "{event:?}: {error}");
    }
}

#[test]
fn prefix_undeclaration_requires_a_written_xml11_declaration() {
    for write_declaration in [true, false] {
        let memory = memory();
        let options = WriterOptions::new().with_write_declaration(write_declaration);
        let mut writer = EventWriter::with_options(options, &memory);
        let declaration = Declaration {
            version: Some("1.1".into()),
            ..Default::default()
        };
        bytes(
            writer
                .push(&XmlEvent::new(EventKind::StartDocument {
                    declaration: Some(&declaration),
                }))
                .unwrap(),
        );
        let bindings = [NamespaceBinding {
            prefix: Some("p"),
            uri: "",
        }];
        let event = XmlEvent::start_element(XmlName::new("r"))
            .with_namespaces(&bindings)
            .unwrap();
        let result = writer
            .push(&event)
            .and_then(|mut output| output.try_for_each(|chunk| chunk.map(|_| ())));
        assert_eq!(result.is_ok(), write_declaration);
    }
}

#[test]
fn caller_constructed_doctypes_preserve_external_identifiers() {
    use exemel::model::{DoctypeInfo, XmlText};

    for (public, system, expected) in [
        (None, None, "\n<!DOCTYPE r><r></r>"),
        (
            None,
            Some("urn:test"),
            "\n<!DOCTYPE r SYSTEM \"urn:test\"><r></r>",
        ),
        (
            Some("-//Exemel//DTD Test//EN"),
            Some("urn:test"),
            "\n<!DOCTYPE r PUBLIC \"-//Exemel//DTD Test//EN\" \"urn:test\"><r></r>",
        ),
    ] {
        let memory = memory();
        let options = WriterOptions::new().with_write_declaration(false);
        let mut writer = EventWriter::with_options(options, &memory);
        let input = [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::new(EventKind::Doctype(DoctypeInfo {
                name: XmlText::from("r"),
                public_id: public.map(XmlText::from),
                system_id: system.map(XmlText::from),
            })),
            XmlEvent::start_element(XmlName::new("r")),
            XmlEvent::end_element(XmlName::new("r")),
            XmlEvent::new(EventKind::EndDocument),
        ];
        let mut output = Vec::new();
        for event in &input {
            let operation = writer.push(event).unwrap();
            assert!(format!("{operation:?}").contains("WriterChunks"));
            output.extend(bytes(operation));
        }
        output.extend(bytes(writer.finish().unwrap().into_iter().map(Ok)));
        assert_eq!(output, expected.as_bytes());
    }
}

#[test]
fn utf16_doctype_round_trips_through_byte_and_io_readers_with_and_without_decl_or_bom() {
    use exemel::model::{DoctypeInfo, XmlText};
    use exemel::stream::{ByteReader, OutputEncoding};

    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        for write_declaration in [false, true] {
            for write_bom in [false, true] {
                let memory = memory();
                let options = WriterOptions::new()
                    .with_encoding(encoding)
                    .with_write_declaration(write_declaration)
                    .with_write_bom(write_bom);
                let mut writer = EventWriter::with_options(options, &memory);
                let input = [
                    XmlEvent::new(EventKind::StartDocument { declaration: None }),
                    XmlEvent::new(EventKind::Doctype(DoctypeInfo {
                        name: XmlText::from("r"),
                        public_id: None,
                        system_id: None,
                    })),
                    XmlEvent::start_element(XmlName::new("r")),
                    XmlEvent::end_element(XmlName::new("r")),
                    XmlEvent::new(EventKind::EndDocument),
                ];
                let mut output = Vec::new();
                for event in &input {
                    output.extend(bytes(writer.push(event).unwrap()));
                }
                output.extend(bytes(writer.finish().unwrap().into_iter().map(Ok)));

                let mut byte_reader = ByteReader::new();
                let mut saw_doctype = false;
                let mut saw_root = false;
                let mut record = |event: &XmlEvent<'_, '_>| match event.kind() {
                    EventKind::Doctype(d) => {
                        assert_eq!(d.name.as_str(), "r");
                        saw_doctype = true;
                    }
                    EventKind::StartElement { name, .. } => {
                        assert_eq!(name.local, "r");
                        saw_root = true;
                    }
                    _ => {}
                };
                {
                    let mut items = byte_reader.push(&output).unwrap();
                    while let Some(item) = items.next_item() {
                        if let ReaderItem::Event(event) =
                            item.expect("ByteReader parses UTF-16 output")
                        {
                            record(&event);
                        }
                    }
                }
                {
                    let mut items = byte_reader.finish().unwrap();
                    while let Some(item) = items.next_item() {
                        if let ReaderItem::Event(event) =
                            item.expect("ByteReader parses UTF-16 output")
                        {
                            record(&event);
                        }
                    }
                }
                assert!(
                    saw_doctype && saw_root,
                    "ByteReader failed for {encoding:?} decl={write_declaration} bom={write_bom}"
                );

                #[cfg(feature = "std")]
                {
                    let mut io_reader = IoEventReader::from_reader(output.as_slice());
                    let mut io_doctype = false;
                    let mut io_root = false;
                    while let Some(event) = io_reader.next_event() {
                        match event.expect("IoEventReader parses UTF-16 output").kind() {
                            EventKind::Doctype(d) => {
                                assert_eq!(d.name.as_str(), "r");
                                io_doctype = true;
                            }
                            EventKind::StartElement { name, .. } => {
                                assert_eq!(name.local, "r");
                                io_root = true;
                            }
                            _ => {}
                        }
                    }
                    assert!(
                        io_doctype && io_root,
                        "IoEventReader failed for {encoding:?} decl={write_declaration} bom={write_bom}"
                    );
                }
            }
        }
    }
}

#[test]
fn matching_element_names_compare_strings_from_independent_storage() {
    for (prefix, local, namespace) in [
        (None, "root", None),
        (Some("p"), "leaf", Some("urn:short")),
        (
            Some("long_namespace_prefix_beyond_inline_storage"),
            "long_\u{e9}lement_name_beyond_inline_storage",
            Some("urn:namespace:beyond:inline:string:storage"),
        ),
    ] {
        let opening_local = local.to_owned();
        let closing_local = local.to_owned();
        let opening_prefix = prefix.map(str::to_owned);
        let closing_prefix = prefix.map(str::to_owned);
        let opening_namespace = namespace.map(str::to_owned);
        let closing_namespace = namespace.map(str::to_owned);
        let name = XmlName {
            prefix: opening_prefix.as_deref(),
            namespace: opening_namespace.as_deref(),
            local: &opening_local,
        };
        let namespaces: Vec<_> = name
            .namespace
            .map(|uri| NamespaceBinding {
                prefix: name.prefix,
                uri,
            })
            .into_iter()
            .collect();
        let end_name = XmlName {
            local: &closing_local,
            prefix: closing_prefix.as_deref(),
            namespace: closing_namespace.as_deref(),
        };
        assert_ne!(name.local.as_ptr(), end_name.local.as_ptr());
        assert_eq!(name, end_name);
        let options = WriterOptions::new().with_write_declaration(false);
        let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
        let mut writer = EventWriter::with_options(options, &memory);
        let mut chunks = Vec::new();
        for event in [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(name)
                .with_namespaces(&namespaces)
                .unwrap(),
            XmlEvent::end_element(end_name),
            XmlEvent::new(EventKind::EndDocument),
        ] {
            chunks.extend(
                writer
                    .push(&event)
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap(),
            );
        }
        chunks.extend(writer.finish().unwrap());
        let xml = String::from_utf8(bytes(chunks.into_iter().map(Ok))).unwrap();
        let document = roxmltree::Document::parse(&xml).unwrap();
        assert_eq!(document.root_element().tag_name().name(), local);
        assert_eq!(document.root_element().tag_name().namespace(), namespace);
    }
}

#[cfg(feature = "std")]
#[test]
fn events_match_the_shared_serializer_for_all_encodings_and_owned_chunks() {
    let events = events();
    for encoding in [
        OutputEncoding::Utf8,
        OutputEncoding::Utf16Le,
        OutputEncoding::Utf16Be,
    ] {
        let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
        let options = WriterOptions::new()
            .with_encoding(encoding)
            .with_write_bom(true);
        let mut expected = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
        let mut writer = EventWriter::with_options(options, &memory);
        let mut retained = Vec::new();
        for event in &events {
            expected.push(event).unwrap();
            retained.extend(
                writer
                    .push(event)
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap(),
            );
        }
        retained.extend(writer.finish().unwrap());
        assert_eq!(bytes(retained.into_iter().map(Ok)), {
            expected.finish().unwrap();
            expected.into_inner().unwrap()
        });
    }
}

#[cfg(feature = "std")]
#[test]
fn large_events_emit_multiple_chunks_without_changing_escaped_bytes() {
    let memory = FixedBlockMemory::new(NonZero::new(23).unwrap());
    let text = "é<&\r".repeat(10_000);
    let mut events = events();
    events[2] = XmlEvent::text(&text);
    let mut writer = EventWriter::new(&memory);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut expected = IoEventWriter::new(Vec::new(), &memory);
    let mut output = Vec::new();
    for event in &events {
        expected.push(event).unwrap();
        output.extend(bytes(writer.push(event).unwrap()));
    }
    output.extend(bytes(writer.finish().unwrap().into_iter().map(Ok)));
    assert_eq!(output, {
        expected.finish().unwrap();
        expected.into_inner().unwrap()
    });
}

#[test]
fn dropping_or_forgetting_operations_cancels_even_after_the_last_chunk() {
    for forget in [false, true] {
        for advance in [false, true] {
            let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
            let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
            let options = WriterOptions::new()
                .with_output_chunk_size(NonZero::new(b"<?xml version=\"1.0\"?>".len()).unwrap());
            let mut writer = EventWriter::with_options(options, &memory);
            let mut operation = writer.push(&event).unwrap();
            if advance {
                operation.next().unwrap().unwrap();
            }
            if forget {
                mem::forget(operation);
                assert!(writer.failure().is_none());
            } else {
                drop(operation);
                assert_eq!(
                    writer.failure().unwrap().category(),
                    ErrorCategory::Cancelled
                );
            }
            let error = writer.push(&event).unwrap_err();
            assert_eq!(error.category(), ErrorCategory::Cancelled);
            assert_eq!(writer.failure(), Some(&error));
            assert_eq!(writer.flush().unwrap_err(), error);
            assert_eq!(writer.finish().unwrap_err(), error);
        }
    }
}

#[test]
fn panicking_batch_construction_cancels_both_selected_engines() {
    struct PanickingInput;

    impl IntoIterator for PanickingInput {
        type Item = XmlEvent<'static, 'static>;
        type IntoIter = vec::IntoIter<Self::Item>;

        fn into_iter(self) -> Self::IntoIter {
            panic!("input construction failed")
        }
    }

    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    for options in [
        WriterOptions::new(),
        WriterOptions::new().with_write_bom(true),
    ] {
        let mut writer = EventWriter::with_options(options, &memory);
        panic::catch_unwind(AssertUnwindSafe(|| {
            drop(writer.push_many(PanickingInput));
        }))
        .expect_err("input construction must panic");
        assert!(writer.failure().is_none());
        let error = writer.flush().unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(writer.push_many(PanickingInput).unwrap_err(), error);
        assert_eq!(writer.finish().unwrap_err(), error);
    }
}

#[test]
fn errors_appear_once_and_remain_sticky_across_push_and_finish() {
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let mut writer = EventWriter::new(&memory);
    let event = XmlEvent::new(EventKind::EndDocument);
    let error = {
        let mut operation = writer.push(&event).unwrap();
        let error = operation.next().unwrap().unwrap_err();
        assert!(operation.next().is_none());
        assert!(operation.next().is_none());
        error
    };
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(writer.push(&event).unwrap_err(), error);
    assert_eq!(writer.flush().unwrap_err(), error);
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn sessions_require_one_complete_document_and_reject_input_after_end() {
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let events = events();
    for count in 0..events.len() {
        let mut writer = EventWriter::new(&memory);
        for event in &events[..count] {
            bytes(writer.push(event).unwrap());
        }
        writer.finish().unwrap_err();
    }
    let mut writer = EventWriter::new(&memory);
    for event in &events {
        bytes(writer.push(event).unwrap());
    }
    assert_eq!(
        writer.push(&events[0]).unwrap_err().category(),
        ErrorCategory::InvalidState
    );
}

#[test]
fn event_sessions_reject_bad_structure_and_unexpanded_entities() {
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let events = events();
    for (input, category) in [
        (
            vec![reborrow(&events[0]), reborrow(&events[0])],
            ErrorCategory::InvalidInput,
        ),
        (
            vec![
                reborrow(&events[0]),
                XmlEvent::new(EventKind::Comment("bad--comment")),
            ],
            ErrorCategory::InvalidInput,
        ),
        (
            vec![reborrow(&events[0]), reborrow(&events[2])],
            ErrorCategory::InvalidInput,
        ),
        (
            vec![
                reborrow(&events[0]),
                reborrow(&events[1]),
                reborrow(&events[3]),
                reborrow(&events[1]),
            ],
            ErrorCategory::InvalidInput,
        ),
        (
            vec![
                reborrow(&events[0]),
                reborrow(&events[1]),
                XmlEvent::end_element(XmlName::new("wrong")),
            ],
            ErrorCategory::InvalidInput,
        ),
        (
            vec![
                reborrow(&events[0]),
                reborrow(&events[1]),
                XmlEvent::new(EventKind::EntityReference("unresolved")),
            ],
            ErrorCategory::UnsupportedFeature,
        ),
    ] {
        let mut writer = EventWriter::new(&memory);
        for event in &input[..input.len() - 1] {
            bytes(writer.push(event).unwrap());
        }
        let error = {
            let mut operation = writer.push(input.last().unwrap()).unwrap();
            let error = operation.next().unwrap().unwrap_err();
            assert!(operation.next().is_none());
            error
        };
        assert_eq!(error.category(), category);
        assert_eq!(writer.finish().unwrap_err(), error);
    }
}

#[test]
fn native_entity_boundaries_fail_without_publishing_a_literal_reference() {
    use exemel::stream::ReaderOptions;
    use exemel::stream::adapters::StringEventReader;

    let memory = memory();
    let options = ReaderOptions::default().with_entity_references_as_events(true);
    let mut reader = StringEventReader::from_str_with_options("<r>&amp;</r>", &options);
    let mut writer = EventWriter::new(&memory);
    let mut output = Vec::new();
    let mut rejected = false;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::EntityReference("amp")) {
            let mut operation = writer.push(&event).unwrap();
            let error = operation.next().unwrap().unwrap_err();
            assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
            assert_eq!(
                error.context(),
                Some("event writing requires expanded entity values")
            );
            assert!(operation.next().is_none());
            drop(operation);
            assert_eq!(writer.finish().unwrap_err(), error);
            rejected = true;
            break;
        }
        output.extend(bytes(writer.push(&event).unwrap()));
    }
    assert!(rejected);
    assert!(!output.windows(b"&amp;".len()).any(|part| part == b"&amp;"));
}

#[test]
fn full_chunks_span_events_and_the_final_tail_outlives_the_writer_and_provider() {
    for size in [8, 65_536] {
        let tail = {
            let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
            let mut options = WriterOptions::new()
                .with_fragments(true)
                .with_write_declaration(false);
            if size != 65_536 {
                options = options.with_output_chunk_size(NonZero::new(size).unwrap());
            }
            let mut writer = EventWriter::with_options(options, &memory);
            let name = XmlName::new("r");
            assert_eq!(
                bytes(writer.push(&XmlEvent::start_element(name)).unwrap()),
                [] as [u8; 0]
            );
            let text = "x".repeat(size - 4);
            assert_eq!(
                bytes(writer.push(&XmlEvent::text(&text)).unwrap()),
                [] as [u8; 0]
            );
            let output: Vec<_> = writer
                .push(&XmlEvent::text("y"))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap();
            assert_eq!(output.len(), 1);
            assert_eq!(output[0].len(), size);
            assert_eq!(output[0].to_vec(), format!("<r>{text}y").as_bytes());
            assert!(writer.flush().unwrap().is_none());
            assert_eq!(
                bytes(writer.push(&XmlEvent::end_element(name)).unwrap()),
                [] as [u8; 0]
            );
            writer.finish().unwrap().unwrap()
        };
        assert_eq!(tail.to_vec(), b"</r>");
    }
}

#[test]
fn flush_returns_the_partial_chunk_once_and_preserves_document_state() {
    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let options = WriterOptions::new()
        .with_write_declaration(false)
        .with_output_chunk_size(NonZero::new(8).unwrap());
    let mut writer = EventWriter::with_options(options, &memory);
    assert!(writer.flush().unwrap().is_none());
    let events = events();
    assert_eq!(bytes(writer.push(&events[0]).unwrap()), [] as [u8; 0]);
    assert_eq!(bytes(writer.push(&events[1]).unwrap()), [] as [u8; 0]);
    assert_eq!(writer.flush().unwrap().unwrap().to_vec(), b"<r>");
    assert!(writer.flush().unwrap().is_none());
    assert_eq!(
        bytes(writer.push(&XmlEvent::text("x")).unwrap()),
        [] as [u8; 0]
    );
    assert_eq!(
        bytes(writer.push(&events[events.len() - 2]).unwrap()),
        [] as [u8; 0]
    );
    assert_eq!(
        bytes(writer.push(events.last().unwrap()).unwrap()),
        [] as [u8; 0]
    );
    assert_eq!(writer.flush().unwrap().unwrap().to_vec(), b"x</r>");
    assert!(writer.flush().unwrap().is_none());
    assert!(writer.finish().unwrap().is_none());
}

#[test]
fn exactly_full_output_has_no_final_partial_chunk() {
    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let options = WriterOptions::new()
        .with_fragments(true)
        .with_write_declaration(false)
        .with_output_chunk_size(NonZero::new(8).unwrap());
    let mut writer = EventWriter::with_options(options, &memory);
    let name = XmlName::new("r");
    assert_eq!(
        bytes(
            writer
                .push_many([XmlEvent::start_element(name), XmlEvent::text("x")])
                .unwrap()
        ),
        [] as [u8; 0]
    );
    assert_eq!(
        bytes(writer.push_many(iter::empty::<XmlEvent<'_, '_>>()).unwrap()),
        [] as [u8; 0]
    );
    assert_eq!(
        bytes(writer.push(&XmlEvent::end_element(name)).unwrap()),
        b"<r>x</r>"
    );
    assert!(writer.finish().unwrap().is_none());
}

#[test]
fn trailing_xml_whitespace_is_preserved() {
    let memory = FixedBlockMemory::new(NonZero::new(17).unwrap());
    let mut events = events();
    events.insert(events.len() - 1, XmlEvent::text("\n "));
    let mut writer = EventWriter::new(&memory);
    let mut output = Vec::new();
    for event in &events {
        output.extend(bytes(writer.push(event).unwrap()));
    }
    output.extend(bytes(writer.finish().unwrap().into_iter().map(Ok)));
    assert!(output.ends_with(b"</r>\n "));
}

#[test]
fn event_chunks_keep_provider_storage_after_writer_and_pool_drop() {
    let retained = {
        let memory = TrackingMemory {
            inner: memory(),
            ranges: Mutex::new(BTreeMap::new()),
        };
        let mut retained = Vec::new();
        for size in [1, 7, 65_536] {
            let options = chunks(size).with_write_declaration(false);
            let mut writer = EventWriter::with_options(options, &memory);
            let events = [
                XmlEvent::new(EventKind::StartDocument { declaration: None }),
                XmlEvent::start_element(XmlName::new("root")),
                XmlEvent::text("value<&\u{e9}"),
                XmlEvent::end_element(XmlName::new("root")),
                XmlEvent::new(EventKind::EndDocument),
            ];
            let mut chunks = Vec::new();
            for chunk in writer.push_many(&events).unwrap() {
                let chunk = chunk.unwrap();
                assert_eq!(chunk.len(), size);
                chunks.push(chunk);
            }
            if let Some(chunk) = writer.finish().unwrap() {
                assert!(chunk.len() < size);
                chunks.push(chunk);
            }
            for chunk in &chunks {
                for (slice, _) in chunk.slices() {
                    let start = slice.as_ptr() as usize;
                    let ranges = memory.ranges.lock().unwrap();
                    let (_, end) = ranges.range(..=start).next_back().unwrap();
                    assert!(start + slice.len() <= *end);
                }
            }
            retained.push(chunks);
        }
        retained
    };
    for chunks in retained {
        let mut bytes = Vec::new();
        for mut chunk in chunks {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, "<root>value&lt;&amp;\u{e9}</root>".as_bytes());
    }
}

#[test]
fn compact_flat_events_validate_matching_names_and_incomplete_documents() {
    let memory = memory();
    let options = options(7).with_fragments(true);
    let mut writer = EventWriter::with_options(options.clone(), &memory);
    for chunk in writer
        .push(&XmlEvent::start_element(XmlName::new("r")))
        .unwrap()
    {
        chunk.unwrap();
    }
    let error = writer
        .push(&XmlEvent::end_element(XmlName::new("wrong")))
        .unwrap()
        .next()
        .unwrap()
        .unwrap_err();
    assert_eq!(writer.failure(), Some(&error));
    assert_eq!(writer.finish().unwrap_err(), error);

    let mut writer = EventWriter::with_options(options, &memory);
    writer
        .push(&XmlEvent::start_element(XmlName::new("r")))
        .unwrap()
        .for_each(|c| {
            c.unwrap();
        });
    writer.finish().unwrap_err();
}

#[test]
fn compact_native_reader_events_match_configured_output() {
    use exemel::stream::adapters::StringEventReader;

    let input = "<?xml version='1.0'?><p:r xmlns:p='urn:r' a='&amp;'>\u{e9}&lt;<![CDATA[x<y]]><!--ok--><?pi data?><p:c/></p:r>";
    for size in [1, 7, 65_536] {
        let memory = memory();
        let mut compact = Vec::new();
        let mut configured = Vec::new();
        let mut compact_writer = EventWriter::with_options(options(size), &memory);
        let mut configured_writer =
            EventWriter::with_options(options(size).with_omit_duplicate_namespaces(true), &memory);
        let mut reader = StringEventReader::from_str(input);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            for chunk in compact_writer.push(&event).unwrap() {
                append(&mut compact, chunk.unwrap());
            }
            for chunk in configured_writer.push(&event).unwrap() {
                append(&mut configured, chunk.unwrap());
            }
        }
        if let Some(chunk) = compact_writer.finish().unwrap() {
            append(&mut compact, chunk);
        }
        if let Some(chunk) = configured_writer.finish().unwrap() {
            append(&mut configured, chunk);
        }
        assert_eq!(compact, configured);
        roxmltree::Document::parse(str::from_utf8(&compact).unwrap()).unwrap();
    }
}

#[test]
fn compact_flat_complete_documents_preserve_final_tails() {
    let memory = memory();
    let mut writer = EventWriter::with_options(options(7), &memory);
    let input = [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(XmlName::new("r")),
        XmlEvent::text("value"),
        XmlEvent::end_element(XmlName::new("r")),
        XmlEvent::new(EventKind::EndDocument),
    ];
    let mut output = Vec::new();
    for chunk in writer.push_many(&input).unwrap() {
        append(&mut output, chunk.unwrap());
    }
    if let Some(chunk) = writer.finish().unwrap() {
        append(&mut output, chunk);
    }
    assert_eq!(output, b"<r>value</r>");
}

#[test]
fn compact_flat_abandoned_operations_cancel_and_batches_remain_lazy() {
    let memory = memory();
    let options = options(1).with_fragments(true);
    let mut writer = EventWriter::with_options(options, &memory);
    let visited = AtomicUsize::new(0);
    let input = [
        XmlEvent::start_element(XmlName::new("r")),
        XmlEvent::end_element(XmlName::new("r")),
    ];
    let mut chunks = writer
        .push_many(input.iter().inspect(|_| {
            visited.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
    assert_eq!(visited.load(Ordering::Relaxed), 0);
    assert_eq!(chunks.next().unwrap().unwrap().len(), 1);
    assert_eq!(visited.load(Ordering::Relaxed), 1);
    drop(chunks);
    assert_eq!(
        writer.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
}
