//! Scoped element writing through `ElementScope` callbacks.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use crate::support::{append, destination, memory, options};
use std::io;
use std::panic::AssertUnwindSafe;

use exemel::model::{Attribute, EventKind, NamespaceBinding, XmlEvent, XmlName};
use exemel::stream::adapters::{ElementScope, IoEventWriter};
use exemel::stream::{EventWriter, OutputEncoding};
use exemel::{Error, ErrorCategory, Position};
use std::cell::Cell;
use std::panic;
use std::rc::Rc;

fn generic_fields<W: io::Write>(scope: &mut ElementScope<'_, '_, W>) -> exemel::Result<()> {
    scope.element(XmlName::new("empty"), |_| Ok(()))?;
    scope.text_element(XmlName::new("name"), "a<&\u{e9}")?;
    scope.cdata("x<y")?;
    scope.comment("note")?;
    scope.processing_instruction("pi", "data")
}

#[test]
fn nested_callbacks_and_generic_helpers_work_on_both_paths() {
    for size in [1, 7, 65_536] {
        let memory = memory();
        let mut compact = Vec::new();
        let mut configured = Vec::new();
        let mut writer = IoEventWriter::with_options(&mut compact, options(size), &memory);
        writer
            .document(XmlName::new("root"), generic_fields)
            .unwrap();
        writer.finish().unwrap();
        writer.finish().unwrap();
        drop(writer);
        let mut writer = IoEventWriter::with_options(
            &mut configured,
            options(size).with_omit_duplicate_namespaces(true),
            &memory,
        );
        writer
            .document(XmlName::new("root"), generic_fields)
            .unwrap();
        writer.finish().unwrap();
        drop(writer);
        assert_eq!(compact, configured);
        assert_eq!(
            String::from_utf8(compact).unwrap(),
            "<root><empty></empty><name>a&lt;&amp;\u{e9}</name><![CDATA[x<y]]><!--note--><?pi data?></root>"
        );
    }
}

#[test]
fn namespaced_text_elements_reject_invalid_names_and_keep_the_original_failure() {
    let memory = memory();
    for options in [options(7), options(7).with_omit_duplicate_namespaces(true)] {
        let mut bytes = Vec::new();
        let mut writer = IoEventWriter::with_options(&mut bytes, options, &memory);
        let error = writer
            .document(XmlName::new("root"), |scope| {
                scope.text_element(
                    XmlName {
                        prefix: Some("p"),
                        namespace: Some("urn:p"),
                        local: "bad name",
                    },
                    "not published",
                )
            })
            .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(error.context(), Some("local name is not an XML NCName"));
        assert_eq!(writer.failure(), Some(&error));
        assert_eq!(writer.finish().unwrap_err(), error);
        drop(writer);
        assert!(!bytes.windows(13).any(|part| part == b"not published"));
    }
}

#[test]
fn namespace_attributes_shadowing_and_restoration_match_the_document_model() {
    let memory = memory();
    let mut bytes = Vec::new();
    let root = XmlName {
        prefix: Some("p"),
        namespace: Some("urn:root"),
        local: "root",
    };
    let child = XmlName {
        namespace: Some("urn:child"),
        ..root
    };
    let attributes = [Attribute {
        name: XmlName {
            prefix: Some("a"),
            namespace: Some("urn:attr"),
            local: "id",
        },
        value: "\"<&",
    }];
    let bindings = [NamespaceBinding {
        prefix: Some("p"),
        uri: "urn:child",
    }];
    let start = XmlEvent::start_element(child)
        .with_attributes(&attributes)
        .unwrap()
        .with_namespaces(&bindings)
        .unwrap();
    let mut writer = IoEventWriter::with_options(&mut bytes, options(7), &memory);
    writer
        .document(root, |scope| {
            scope.element_with(&start, |scope| scope.text("value"))?;
            scope.element(root, |_| Ok(()))?;
            scope.element(XmlName::new("plain"), |_| Ok(()))
        })
        .unwrap();
    writer.finish().unwrap();
    drop(writer);
    let xml = String::from_utf8(bytes).unwrap();
    let document = roxmltree::Document::parse(&xml).unwrap();
    let root = document.root_element();
    assert_eq!(root.tag_name().namespace(), Some("urn:root"));
    let children: Vec<_> = root
        .children()
        .filter(roxmltree::Node::is_element)
        .collect();
    assert_eq!(children[0].tag_name().namespace(), Some("urn:child"));
    assert_eq!(children[0].attribute(("urn:attr", "id")), Some("\"<&"));
    assert_eq!(children[1].tag_name().namespace(), Some("urn:root"));
    assert_eq!(children[2].tag_name().namespace(), None);
}

#[test]
fn full_chunks_arrive_before_the_element_callback_returns_and_tail_waits_for_finish() {
    let memory = memory();
    let destination = destination(usize::MAX);
    let bytes = Rc::clone(&destination.bytes);
    let mut writer = IoEventWriter::with_options(destination, options(16), &memory);
    writer
        .document(XmlName::new("r"), |scope| {
            for _ in 0..10 {
                scope.text_element(XmlName::new("c"), "some text")?;
            }
            assert!(!bytes.borrow().is_empty());
            assert_eq!(bytes.borrow().len() % 16, 0);
            Ok(())
        })
        .unwrap();
    let previous = bytes.borrow().len();
    assert_eq!(previous % 16, 0);
    writer.finish().unwrap();
    assert!((1..16).contains(&(bytes.borrow().len() - previous)));
    assert_eq!(
        String::from_utf8(bytes.borrow().clone()).unwrap(),
        format!("<r>{}</r>", "<c>some text</c>".repeat(10))
    );
}

#[test]
fn errors_and_panics_do_not_emit_closing_tags_or_write_from_drop() {
    for panic_body in [false, true] {
        let memory = memory();
        let failure = Error::invalid_state(Position::START).with_context("body failed");
        let destination = destination(usize::MAX);
        let bytes = Rc::clone(&destination.bytes);
        let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            writer.document(XmlName::new("r"), |scope| {
                scope.text("before")?;
                assert!(!panic_body, "body panicked");
                Err(failure.clone())
            })
        }));
        let expected = if panic_body {
            assert!(outcome.is_err());
            let error = writer.failure().unwrap().clone();
            assert_eq!(error.category(), ErrorCategory::Cancelled);
            error
        } else {
            assert_eq!(outcome.unwrap().unwrap_err(), failure);
            failure
        };
        assert_eq!(writer.flush().unwrap_err(), expected);
        assert_eq!(writer.finish().unwrap_err(), expected);
        drop(writer);
        assert_eq!(*bytes.borrow(), b"<r>before");
    }
}

#[test]
fn ignoring_an_inner_error_still_aborts_ancestors_and_preserves_the_first_failure() {
    let memory = memory();
    let destination = destination(usize::MAX);
    let bytes = Rc::clone(&destination.bytes);
    let expected = Error::invalid_state(Position::START).with_context("inner failed");
    let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
    let error = writer
        .document(XmlName::new("r"), |scope| {
            let _ignored = scope.element(XmlName::new("c"), |_| Err(expected.clone()));
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error, expected);
    assert_eq!(writer.failure(), Some(&expected));
    assert_eq!(writer.push(&XmlEvent::text("later")).unwrap_err(), expected);
    drop(writer);
    assert_eq!(*bytes.borrow(), b"<r><c>");
}

#[test]
fn opening_and_closing_io_failures_abort_without_replaying_callbacks() {
    for fail_at in [0, 7] {
        let memory = memory();
        let destination = destination(fail_at);
        let bytes = Rc::clone(&destination.bytes);
        let called = Cell::new(0);
        let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
        let expected = writer
            .document(XmlName::new("r"), |scope| {
                called.set(called.get() + 1);
                scope.text("body")
            })
            .unwrap_err();
        assert!(expected.to_string().contains("destination failed"));
        assert_eq!(called.get(), usize::from(fail_at > 0));
        assert_eq!(writer.flush().unwrap_err(), expected);
        assert_eq!(writer.finish().unwrap_err(), expected);
        let before_drop = bytes.borrow().clone();
        drop(writer);
        assert_eq!(*bytes.borrow(), before_drop);
        assert_eq!(*bytes.borrow(), b"<r>body"[..fail_at]);
    }
}

#[test]
fn panicking_destinations_cancel_even_during_opening_or_closing_delivery() {
    for fail_at in [0, 7] {
        let memory = memory();
        let mut destination = destination(usize::MAX);
        destination.panic_at = fail_at;
        let bytes = Rc::clone(&destination.bytes);
        let body_called = Cell::new(false);
        let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
        let panic = panic::catch_unwind(AssertUnwindSafe(|| {
            writer.document(XmlName::new("r"), |scope| {
                body_called.set(true);
                scope.text("body")
            })
        }));
        panic.unwrap_err();
        assert_eq!(body_called.get(), fail_at > 0);
        let error = writer.failure().unwrap().clone();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(writer.flush().unwrap_err(), error);
        drop(writer);
        assert_eq!(*bytes.borrow(), b"<r>body"[..fail_at]);
    }
}

#[test]
fn scoped_validation_errors_are_sticky_and_cannot_be_ignored() {
    let memory = memory();
    let attributes = [
        Attribute {
            name: XmlName::new("id"),
            value: "one",
        },
        Attribute {
            name: XmlName::new("id"),
            value: "two",
        },
    ];
    let duplicate = XmlEvent::start_element(XmlName::new("child"))
        .with_attributes(&attributes)
        .unwrap();
    for invalid in [
        XmlEvent::start_element(XmlName::new("bad name")),
        XmlEvent::text("not an opener"),
        duplicate,
    ] {
        let mut writer = IoEventWriter::with_options(io::sink(), options(7), &memory);
        let called = Cell::new(false);
        let error = writer
            .document(XmlName::new("r"), |scope| {
                let _ignored = scope.element_with(&invalid, |_| {
                    called.set(true);
                    Ok(())
                });
                Ok(())
            })
            .unwrap_err();
        assert!(!called.get());
        assert_eq!(writer.failure(), Some(&error));
        assert_eq!(writer.finish().unwrap_err(), error);
    }
    let mut writer = IoEventWriter::with_options(io::sink(), options(7), &memory);
    let error = writer
        .document(XmlName::new("r"), |scope| {
            let _ignored = scope.text("\0");
            Ok(())
        })
        .unwrap_err();
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn scoped_openers_reject_inconsistent_namespaces_and_illegal_attribute_values() {
    let memory = memory();
    for name in [
        XmlName {
            namespace: Some(""),
            ..XmlName::new("root")
        },
        XmlName {
            prefix: Some("p"),
            ..XmlName::new("root")
        },
    ] {
        let mut writer = IoEventWriter::with_options(Vec::new(), options(7), &memory);
        let error = writer
            .document(name, |_| panic!("invalid names must not enter the body"))
            .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(writer.failure(), Some(&error));
        assert_eq!(writer.finish().unwrap_err(), error);
    }
    let attributes = [Attribute {
        name: XmlName::new("value"),
        value: "&\0",
    }];
    let start = XmlEvent::start_element(XmlName::new("root"))
        .with_attributes(&attributes)
        .unwrap();
    let mut writer = IoEventWriter::with_options(Vec::new(), options(7), &memory);
    let error = writer
        .document_with(&start, |_| {
            panic!("invalid attributes must not enter the body")
        })
        .unwrap_err();
    assert_eq!(
        error.context(),
        Some("text contains a character illegal in XML")
    );
    assert_eq!(writer.finish().unwrap_err(), error);

    let mut writer = IoEventWriter::with_options(Vec::new(), options(7), &memory);
    let error = writer
        .document_with(&XmlEvent::text("not an opener"), |_| {
            panic!("invalid document events must not enter the body")
        })
        .unwrap_err();
    assert_eq!(
        error.context(),
        Some("a document callback requires a start-element event")
    );
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn utf16_text_preserves_carriage_returns_before_between_and_after_markup_escapes() {
    let memory = memory();
    let text = "\r<&\r>\r";
    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        let mut writer =
            IoEventWriter::with_options(Vec::new(), options(7).with_encoding(encoding), &memory);
        writer
            .document(XmlName::new("r"), |scope| scope.text(text))
            .unwrap();
        writer.finish().unwrap();
        let bytes = writer.into_inner().unwrap();
        let units: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| match encoding {
                OutputEncoding::Utf16Le => u16::from_le_bytes(*pair),
                OutputEncoding::Utf16Be => u16::from_be_bytes(*pair),
                _ => unreachable!("this test only selects UTF-16 encodings"),
            })
            .collect();
        let xml = String::from_utf16(&units).unwrap();
        assert_eq!(
            roxmltree::Document::parse(&xml)
                .unwrap()
                .root_element()
                .text(),
            Some(text)
        );
        assert!(!xml.contains('\r'), "{xml}");
    }
}

#[test]
fn flat_events_and_scoped_children_can_share_a_fragment_writer() {
    let memory = memory();
    let mut output = Vec::new();
    let mut writer =
        IoEventWriter::with_options(&mut output, options(7).with_fragments(true), &memory);
    writer
        .push(&XmlEvent::start_element(XmlName::new("parent")))
        .unwrap();
    writer
        .element(XmlName::new("child"), |scope| scope.text("value"))
        .unwrap();
    writer
        .push(&XmlEvent::end_element(XmlName::new("parent")))
        .unwrap();
    writer.finish().unwrap();
    drop(writer);
    assert_eq!(output, b"<parent><child>value</child></parent>");
}

#[test]
fn automatic_selection_preserves_each_configured_feature_for_flat_and_scoped_writing() {
    let memory = memory();
    let name = XmlName {
        namespace: Some("urn:r"),
        ..XmlName::new("r")
    };
    let bindings = [NamespaceBinding {
        prefix: None,
        uri: "urn:r",
    }];
    let opening = XmlEvent::start_element(name)
        .with_namespaces(&bindings)
        .unwrap();
    let events = [
        &XmlEvent::new(EventKind::StartDocument { declaration: None }),
        &opening,
        &opening,
        &XmlEvent::text("\u{e9}&"),
        &XmlEvent::end_element(name),
        &XmlEvent::end_element(name),
        &XmlEvent::new(EventKind::EndDocument),
    ];
    let plain = options(7);
    for options in [
        plain.clone(),
        plain.clone().with_indent(Some(" ".into())),
        plain.clone().with_indent(Some(String::new())),
        plain.clone().with_write_bom(true),
        plain.clone().with_encoding(OutputEncoding::Utf16Le),
        plain.clone().with_encoding(OutputEncoding::Utf16Be),
        plain.with_omit_duplicate_namespaces(true),
    ] {
        let mut expected = Vec::new();
        let mut configured = IoEventWriter::with_options(&mut expected, options.clone(), &memory);
        for event in events {
            configured.push(event).unwrap();
        }
        configured.finish().unwrap();
        drop(configured);

        let mut flat = EventWriter::with_options(options.clone(), &memory);
        let mut actual = Vec::new();
        for chunk in flat.push_many(events).unwrap() {
            append(&mut actual, chunk.unwrap());
        }
        if let Some(chunk) = flat.finish().unwrap() {
            append(&mut actual, chunk);
        }
        assert_eq!(actual, expected, "{options:?}");

        let mut scoped = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
        scoped
            .document_with(&opening, |root| {
                root.element_with(&opening, |child| child.text("\u{e9}&"))
            })
            .unwrap();
        scoped.finish().unwrap();
        assert_eq!(scoped.into_inner().unwrap(), expected, "{options:?}");
    }
}

#[test]
fn scoped_io_failures_abort_instead_of_resuming_a_lost_callback() {
    for fail_at in [2, 8] {
        let memory = memory();
        let destination = destination(fail_at);
        let bytes = Rc::clone(&destination.bytes);
        let limit = Rc::clone(&destination.fail_at);
        let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
        let called = Cell::new(0);
        let error = writer
            .document(XmlName::new("r"), |scope| {
                called.set(called.get() + 1);
                scope.text("body")
            })
            .unwrap_err();
        limit.set(usize::MAX);
        assert_eq!(called.get(), usize::from(fail_at > 3));
        assert_eq!(writer.failure(), Some(&error));
        assert_eq!(writer.flush().unwrap_err(), error);
        assert_eq!(writer.finish().unwrap_err(), error);
        let before = bytes.borrow().clone();
        drop(writer);
        assert_eq!(*bytes.borrow(), before);
        assert_eq!(*bytes.borrow(), b"<r>body</r>"[..fail_at]);
    }
}

#[test]
fn configured_scoped_writing_retains_indentation_utf16_and_bom() {
    let memory = memory();
    let options = options(1)
        .with_indent(Some("  ".into()))
        .with_encoding(OutputEncoding::Utf16Le)
        .with_write_bom(true);
    let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    writer
        .document(XmlName::new("r"), |scope| {
            scope.text_element(XmlName::new("c"), "v")
        })
        .unwrap();
    writer.finish().unwrap();
    let output = writer.into_inner().unwrap();
    assert_eq!(&output[..2], b"\xff\xfe");
    let words: Vec<_> = output[2..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert_eq!(String::from_utf16(&words).unwrap(), "<r>\n  <c>v</c>\n</r>");
}

#[test]
fn pending_flat_io_failures_prevent_scoped_emission() {
    let memory = memory();
    let destination = destination(2);
    let bytes = Rc::clone(&destination.bytes);
    let limit = Rc::clone(&destination.fail_at);
    let mut writer =
        IoEventWriter::with_options(destination, options(1).with_fragments(true), &memory);
    let first = writer
        .push(&XmlEvent::start_element(XmlName::new("r")))
        .unwrap_err();
    limit.set(usize::MAX);
    let called = Cell::new(false);
    assert_eq!(
        writer
            .element(XmlName::new("child"), |_| {
                called.set(true);
                Ok(())
            })
            .unwrap_err(),
        first
    );
    assert!(!called.get());
    assert_eq!(*bytes.borrow(), b"<r");
    assert_eq!(writer.flush().unwrap_err(), first);
}

#[test]
fn scalar_elements_preserve_namespaces_mixed_content_and_segmented_output() {
    for size in [1, 64, 65_536] {
        let memory = memory();
        let mut output = Vec::new();
        let root = XmlName {
            local: "r",
            namespace: Some("urn:r"),
            prefix: None,
        };
        let mut writer = IoEventWriter::with_options(&mut output, options(size), &memory);
        let long_name = "n".repeat(70);
        let long_value = "v".repeat(100);
        writer
            .document(root, |scope| {
                scope.text("before")?;
                scope.text_element(XmlName::new("plain"), "")?;
                scope.text_element(XmlName::new(&long_name), &long_value)?;
                scope.text_element(root, "a\r<&é")?;
                scope.text("after")
            })
            .unwrap();
        writer.finish().unwrap();
        drop(writer);
        let xml = String::from_utf8(output).unwrap();
        assert_eq!(
            xml,
            format!(
                "<r xmlns=\"urn:r\">before<plain xmlns=\"\"></plain><{long_name} xmlns=\"\">{long_value}</{long_name}><r>a&#13;&lt;&amp;é</r>after</r>"
            )
        );
        let document = roxmltree::Document::parse(&xml).unwrap();
        let root = document.root_element();
        assert_eq!(root.tag_name().namespace(), Some("urn:r"));
        let children: Vec<_> = root
            .children()
            .filter(roxmltree::Node::is_element)
            .collect();
        assert_eq!(children[0].tag_name().namespace(), Some(""));
        assert_eq!(children[1].text(), Some(long_value.as_str()));
        assert_eq!(children[2].tag_name().namespace(), Some("urn:r"));
        assert_eq!(children[2].text(), Some("a\r<&é"));
    }
}

#[test]
fn invalid_scalar_text_is_rejected_before_its_opening_is_delivered() {
    let memory = memory();
    let destination = destination(usize::MAX);
    let output = Rc::clone(&destination.bytes);
    let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
    let text = format!("{}<&é\u{ffff}", "x".repeat(100));
    let error = writer
        .document(XmlName::new("r"), |scope| {
            scope.text_element(XmlName::new("child"), &text)
        })
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(*output.borrow(), b"<r>");
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn catching_a_content_delivery_panic_still_cancels_the_scope() {
    for scalar in [false, true] {
        let memory = memory();
        let mut destination = destination(usize::MAX);
        destination.panic_at = 3;
        let output = Rc::clone(&destination.bytes);
        let mut writer = IoEventWriter::with_options(destination, options(1), &memory);
        let error = writer
            .document(XmlName::new("r"), |scope| {
                let panic = panic::catch_unwind(AssertUnwindSafe(|| {
                    if scalar {
                        scope.text_element(XmlName::new("c"), "value")
                    } else {
                        scope.text("value")
                    }
                }));
                panic.expect_err("content delivery must panic");
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Cancelled);
        assert_eq!(*output.borrow(), b"<r>");
        assert_eq!(writer.finish().unwrap_err(), error);
    }
}

#[test]
fn scoped_calls_respect_finished_writers_and_the_public_scope_boundary() {
    let memory = memory();
    let mut writer =
        IoEventWriter::with_options(io::sink(), options(7).with_fragments(true), &memory);
    writer.finish().unwrap();
    let called = Cell::new(false);
    let error = writer
        .element(XmlName::new("r"), |_| {
            called.set(true);
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidState);
    assert!(!called.get());
}

#[test]
fn element_scope_text_methods_accept_str_string_and_custom_as_ref() {
    struct Label(&'static str);
    impl AsRef<str> for Label {
        fn as_ref(&self) -> &str {
            self.0
        }
    }

    let memory = memory();
    let mut output = Vec::new();
    let mut writer = IoEventWriter::with_options(&mut output, options(64), &memory);
    let owned_text = String::from("owned-text");
    let owned_pi_data = String::from("pi-data");
    writer
        .document(XmlName::new("root"), |scope| {
            scope.text("slice")?;
            scope.text(&owned_text)?;
            scope.text(Label("-label"))?;
            scope.cdata(Label("raw"))?;
            scope.comment(String::from("note"))?;
            scope.processing_instruction(Label("pi"), &owned_pi_data)?;
            scope.text_element(XmlName::new("item"), Label("val"))?;
            scope.text_element(XmlName::new("owned"), String::from("v2"))
        })
        .unwrap();
    writer.finish().unwrap();
    drop(writer);
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "<root>sliceowned-text-label<![CDATA[raw]]><!--note--><?pi pi-data?><item>val</item><owned>v2</owned></root>"
    );
}

#[test]
fn scoped_processing_instruction_and_fragment_document_errors_are_sticky() {
    let memory = memory();
    let mut writer = IoEventWriter::with_options(io::sink(), options(7), &memory);
    let error = writer
        .document(XmlName::new("r"), |scope| {
            scope.processing_instruction("xml", "")
        })
        .unwrap_err();
    assert_eq!(writer.failure(), Some(&error));
    assert_eq!(writer.finish().unwrap_err(), error);

    let mut writer =
        IoEventWriter::with_options(io::sink(), options(7).with_fragments(true), &memory);
    let called = Cell::new(false);
    let error = writer
        .document(XmlName::new("r"), |_| {
            called.set(true);
            Ok(())
        })
        .unwrap_err();
    assert!(!called.get());
    assert_eq!(
        error.context(),
        Some("document boundaries and doctypes are not permitted in fragments")
    );
    assert_eq!(writer.failure(), Some(&error));
}
