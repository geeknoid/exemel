//! Derived mapping composition, hygiene, and declaration order.
#![cfg(feature = "derive")]
#![expect(clippy::unwrap_used, reason = "contract assertions")]
#![allow(clippy::panic, reason = "the lint fires only with some Cargo features")]

#[cfg(feature = "readwrite-dom")]
use std::collections::BTreeMap;

use exemel::model::XmlName;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, Limits, Sequence, ToXmlElement};
use exemel::serialization::{FromXmlEvents, ToXmlEvents};
use exemel::stream::ByteReader;

#[cfg(feature = "readwrite-dom")]
use crate::support::all;
use crate::support::{Child, encode, feed};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementHandle;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::UnknownAttributes;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::UnknownText;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::WriteOptions;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::projection::Projection;
#[cfg(feature = "readwrite-dom")]
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "readwrite-dom")]
use std::fmt;
use std::str;

mod runtime_state_contracts {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document;
    use exemel::model::Attribute;
    use exemel::model::{Attributes, EventKind, Namespaces, XmlEvent, XmlName};
    use exemel::serialization::Limit;
    use exemel::serialization::derive_support::{enum_support, ordered, tagged};
    use exemel::serialization::{Context, ElementState, Error, FromXmlEvents, Limits, PublicState};
    #[cfg(feature = "readwrite-dom")]
    use exemel::stream::adapters::StringEventReader;

    #[test]
    fn strict_enum_framing_accepts_false_nil_and_insignificant_content() {
        let mut context = Context::new(Limits::default());
        let mut state = enum_support::state_with_policy(enum_support::discard(Some(7)), true);
        let attributes = [Attribute {
            name: XmlName {
                local: "nil",
                namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
                prefix: Some("xsi"),
            },
            value: "false",
        }];
        state
            .push_event(
                &XmlEvent::new(EventKind::StartElement {
                    name: XmlName::new("v"),
                    attributes: Attributes::new(&attributes),
                    namespaces: Namespaces::new(&[]),
                    empty: false,
                }),
                &mut context,
            )
            .unwrap();
        for event in [
            XmlEvent::text(" \n"),
            XmlEvent::new(EventKind::Comment("ignored")),
            XmlEvent::start_element(XmlName::new("variant")),
            XmlEvent::text("discarded payload"),
            XmlEvent::end_element(XmlName::new("variant")),
            XmlEvent::text("\t"),
        ] {
            assert_eq!(state.push_event(&event, &mut context).unwrap(), None);
        }
        assert_eq!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap(),
            Some(7)
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn strict_dom_enum_framing_distinguishes_nil_namespaces() {
        for (uri, accepted) in [
            ("http://www.w3.org/2001/XMLSchema-instance", true),
            ("urn:not-xsi", false),
        ] {
            let xml = format!("<v xmlns:n='{uri}' n:nil='false'><variant/></v>");
            let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let mut context = Context::new(Limits::default());
            let result = enum_support::read_with_policy(
                doc.document_element().unwrap(),
                &mut context,
                true,
                |_, _| Ok(()),
            );
            if accepted {
                result.unwrap();
            } else {
                assert!(matches!(result.unwrap_err(), Error::UnknownField(name) if name == "nil"));
            }
            assert_eq!(context.depth(), 0);
        }
    }

    #[test]
    fn tagged_states_apply_fragment_budgets_and_skip_adjacent_whitespace() {
        let limits = Limits::default().with_scalar_bytes(3);
        let mut context = Context::new(limits);
        let mut state = tagged::state("kind", None, true, None, false, |_, _, _| Ok(None::<()>));
        for event in [
            XmlEvent::start_element(XmlName::new("v")),
            XmlEvent::start_element(XmlName::new("kind")),
            XmlEvent::text("ab"),
        ] {
            state.push_event(&event, &mut context).unwrap();
        }
        assert!(matches!(
            state
                .push_event(&XmlEvent::text("cd"), &mut context)
                .unwrap_err(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 3
            },
        ));
        let mut state = tagged::state(
            "kind",
            Some("payload"),
            true,
            Some("A".into()),
            false,
            |_, _, _| Ok(None::<()>),
        );
        state
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert_eq!(
            state
                .push_event(&XmlEvent::text(" \n"), &mut context)
                .unwrap(),
            None
        );
    }

    #[test]
    fn late_tag_replay_preserves_enclosing_depth_and_checks_aggregate_tag_bytes() {
        let mut context = Context::new(Limits::default());
        context.enter_element().unwrap();
        let mut state = tagged::late_state("kind", None, false, {
            let mut payload = String::element_state();
            move |_, event, context| payload.push_event(event, context)
        });
        let mut value = None;
        for event in [
            XmlEvent::start_element(XmlName::new("v")),
            XmlEvent::start_element(XmlName::new("kind")),
            XmlEvent::text("A"),
            XmlEvent::end_element(XmlName::new("kind")),
            XmlEvent::text("payload"),
            XmlEvent::end_element(XmlName::new("v")),
        ] {
            value = state.push_event(&event, &mut context).unwrap();
        }
        assert_eq!(value.as_deref(), Some("payload"));
        assert_eq!(context.depth(), 1);
        let mut context = Context::new(Limits::default().with_scalar_bytes(3));
        let mut state = tagged::late_state("kind", None, false, |_, _, _| Ok(None::<()>));
        for event in [
            XmlEvent::start_element(XmlName::new("v")),
            XmlEvent::start_element(XmlName::new("kind")),
            XmlEvent::text("ab"),
            XmlEvent::new(EventKind::CData("cd")),
            XmlEvent::end_element(XmlName::new("kind")),
        ] {
            state.push_event(&event, &mut context).unwrap();
        }
        assert!(matches!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap_err(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 3
            },
        ));
    }

    #[test]
    fn enum_states_reject_invalid_initial_and_completion_depths() {
        let limits = Limits::default();
        let mut context = Context::new(limits);
        let mut state = enum_support::state_with_policy(u32::element_state(), false);
        assert_eq!(
            state
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected enum wrapper"
        );
        state
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        state
            .push_event(
                &XmlEvent::start_element(XmlName::new("variant")),
                &mut context,
            )
            .unwrap();
        state
            .push_event(&XmlEvent::text("7"), &mut context)
            .unwrap();
        assert!(
            state
                .push_event(
                    &XmlEvent::end_element(XmlName::new("variant")),
                    &mut context
                )
                .unwrap()
                .is_none()
        );
        assert_eq!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap(),
            Some(7)
        );
        assert_eq!(
            state
                .push_event(&XmlEvent::text("after"), &mut context)
                .unwrap_err()
                .to_string(),
            "enum mapping is already complete"
        );
        for early in [false, true] {
            let payload = PublicState::new(move |_: &XmlEvent<'_, '_>, _: &mut Context| {
                Ok(early.then_some(()))
            });
            let mut state = enum_support::state_with_policy(payload, false);
            state
                .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
                .unwrap();
            let start = state.push_event(
                &XmlEvent::start_element(XmlName::new("variant")),
                &mut context,
            );
            let error = if early {
                start.unwrap_err()
            } else {
                assert!(start.unwrap().is_none());
                state
                    .push_event(
                        &XmlEvent::end_element(XmlName::new("variant")),
                        &mut context,
                    )
                    .unwrap_err()
            };
            assert!(error.to_string().contains(if early {
                "before its closing"
            } else {
                "incomplete enum payload"
            }));
        }
        let mut discard = enum_support::discard(Some(()));
        assert_eq!(
            discard
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap_err()
                .to_string(),
            "unexpected enum end"
        );
    }

    #[test]
    fn ordered_states_reject_invalid_initial_events_and_reuse_after_completion() {
        let mut context = Context::new(Limits::default());
        let payload = PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(Some(())));
        let mut state = ordered::state(0, payload);
        assert_eq!(
            state
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected ordered wrapper"
        );
        state
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert_eq!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap(),
            Some(())
        );
        assert_eq!(
            state
                .push_event(&XmlEvent::text("after"), &mut context)
                .unwrap_err()
                .to_string(),
            "ordered mapping is already complete"
        );
    }

    #[test]
    fn tagged_states_reject_invalid_initial_events_and_conflicting_known_tags() {
        let mut context = Context::new(Limits::default());
        let root = XmlEvent::start_element(XmlName::new("v"));
        let mut state = tagged::state(
            "kind",
            None,
            true,
            Some("Expected".into()),
            false,
            |_, _, _| Ok::<_, Error>(None::<()>),
        );
        assert_eq!(
            state
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected tagged root"
        );
        state.push_event(&root, &mut context).unwrap();
        state
            .push_event(&XmlEvent::start_element(XmlName::new("kind")), &mut context)
            .unwrap();
        state
            .push_event(&XmlEvent::text("Different"), &mut context)
            .unwrap();
        assert!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("kind")), &mut context)
                .unwrap_err()
                .to_string()
                .contains("conflicting enum tags")
        );
    }

    #[test]
    fn tagged_states_validate_payload_completion_contracts() {
        let mut context = Context::new(Limits::default());
        let root = XmlEvent::start_element(XmlName::new("v"));
        let mut state = tagged::state(
            "kind",
            Some("payload"),
            true,
            Some("Ready".into()),
            false,
            |_, _, _| Ok::<_, Error>(None::<()>),
        );
        state.push_event(&root, &mut context).unwrap();
        assert!(
            matches!(state.push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context).unwrap_err(), Error::MissingField(name) if name == "kind")
        );
        for content in [None, Some("payload")] {
            let mut seen_root = false;
            let mut state = tagged::state(
                "kind",
                content,
                true,
                Some("Ready".into()),
                false,
                move |_, _, _| {
                    let result = seen_root.then_some(());
                    seen_root = true;
                    Ok::<_, Error>(result)
                },
            );
            state.push_event(&root, &mut context).unwrap();
            if content.is_some() {
                // Adjacent framing does not feed the outer root to the payload.
                state
                    .push_event(
                        &XmlEvent::start_element(XmlName::new("payload")),
                        &mut context,
                    )
                    .unwrap();
                let error = state
                    .push_event(&XmlEvent::text("early"), &mut context)
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("adjacent payload completed at invalid depth")
                );
            } else {
                let error = state
                    .push_event(&XmlEvent::text("early"), &mut context)
                    .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("incomplete internal tag framing")
                );
            }
        }
    }

    #[test]
    fn adjacent_tagged_state_distinguishes_tag_payload_and_finished_boundaries() {
        let start = |name| XmlEvent::start_element(XmlName::new(name));
        let end = |name| XmlEvent::end_element(XmlName::new(name));
        for (events, expected) in [
            (
                vec![start("root"), start("payload")],
                "enum tag must precede payload",
            ),
            (
                vec![start("root"), start("kind"), start("nested")],
                "enum tag must contain only text",
            ),
            (
                vec![
                    start("root"),
                    start("kind"),
                    XmlEvent::text("value"),
                    end("kind"),
                    start("payload"),
                    XmlEvent::text("7"),
                    end("payload"),
                    start("payload"),
                ],
                "expected exactly one adjacent payload",
            ),
            (
                vec![
                    start("root"),
                    start("kind"),
                    XmlEvent::text("value"),
                    end("kind"),
                    start("payload"),
                    XmlEvent::text("7"),
                    end("payload"),
                    end("root"),
                    start("root"),
                ],
                "tagged enum is already complete",
            ),
        ] {
            let mut context = Context::new(Limits::default());
            let mut payload = u32::element_state();
            let mut state = tagged::state(
                "kind",
                Some("payload"),
                true,
                None,
                false,
                |tag, event, context| {
                    assert_eq!(tag, "value");
                    payload.push_event(event, context)
                },
            );
            let (last, prefix) = events.split_last().unwrap();
            for event in prefix {
                let expected = matches!(
                    event.kind(),
                    EventKind::EndElement { name } if name.local == "root"
                )
                .then_some(7);
                assert_eq!(state.push_event(event, &mut context).unwrap(), expected);
            }
            assert_eq!(
                state
                    .push_event(last, &mut context)
                    .unwrap_err()
                    .to_string(),
                expected
            );
        }
    }

    #[test]
    fn adjacent_tagged_state_applies_attribute_policy_and_scalar_limit() {
        let root = |name, value| {
            [Attribute {
                name: XmlName::new(name),
                value,
            }]
        };
        for (child_tag, strict, name, value, limit, field) in [
            (true, false, "extra", "ok", 4, None),
            (true, true, "kind", "ok", 4, Some("kind")),
            (false, true, "kind", "ok", 4, None),
            (true, false, "extra", "long", 3, None),
        ] {
            let mut context = Context::new(Limits::default().with_scalar_bytes(limit));
            let attrs = root(name, value);
            let event = XmlEvent::new(EventKind::StartElement {
                name: XmlName::new("root"),
                attributes: Attributes::new(&attrs),
                namespaces: Namespaces::new(&[]),
                empty: false,
            });
            let mut state = tagged::state(
                "kind",
                Some("payload"),
                child_tag,
                None,
                strict,
                |_, _, _| Ok::<_, Error>(None::<()>),
            );
            let result = state.push_event(&event, &mut context);
            if let Some(field) = field {
                assert!(matches!(result, Err(Error::UnknownField(name)) if name == field));
            } else if value.len() > limit {
                assert!(matches!(
                    result,
                    Err(Error::LimitExceeded {
                        limit: Limit::ScalarBytes,
                        maximum: 3,
                    })
                ));
            } else {
                assert!(result.unwrap().is_none());
            }
        }
    }

    #[test]
    fn internal_tagged_state_returns_payload_once() {
        let mut context = Context::new(Limits::default());
        let mut payload = String::element_state();
        let mut state = tagged::state(
            "kind",
            None,
            false,
            None,
            false,
            move |_, event, context| payload.push_event(event, context),
        );
        let attrs = [Attribute {
            name: XmlName::new("kind"),
            value: "Text",
        }];
        state
            .push_event(
                &XmlEvent::new(EventKind::StartElement {
                    name: XmlName::new("v"),
                    attributes: Attributes::new(&attrs),
                    namespaces: Namespaces::new(&[]),
                    empty: false,
                }),
                &mut context,
            )
            .unwrap();
        assert_eq!(
            state
                .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
                .unwrap(),
            Some(String::new())
        );
        assert!(
            state
                .push_event(&XmlEvent::text("after"), &mut context)
                .unwrap_err()
                .to_string()
                .contains("already complete")
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn tagged_writer_handles_self_closing_payloads_and_rejects_bad_custom_markup() {
        let mut context = Context::new(Limits::default());
        for child in [false, true] {
            let mut out = String::from("prefix");
            tagged::dom::write(
                XmlName::new("v"),
                &mut out,
                "kind",
                "A&B",
                child,
                &mut context,
                |out, _| {
                    out.push_str("<v a \t= \n 'contains > text'/>");
                    Ok(())
                },
            )
            .unwrap();
            let expected = if child {
                "prefix<v a \t= \n 'contains > text'><kind>A&amp;B</kind></v>"
            } else {
                "prefix<v a \t= \n 'contains > text' kind=\"A&amp;B\"/>"
            };
            assert_eq!(out, expected);
        }
        for (markup, expected) in [
            ("not an element", "missing payload opening tag"),
            ("<v", "missing payload opening tag"),
            ("<v a >", "invalid payload attribute"),
            ("<v a=unquoted>", "invalid payload attribute value"),
            ("<v a='unterminated", "unterminated payload attribute value"),
            ("<v kind='already'/>", "collides with payload attribute"),
        ] {
            let error = tagged::dom::write(
                XmlName::new("v"),
                &mut String::new(),
                "kind",
                "A",
                false,
                &mut context,
                |out, _| {
                    out.push_str(markup);
                    Ok(())
                },
            )
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{markup}: {error}");
        }
    }
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct CapturedAttrs {
    #[xml(catch_all = "attributes")]
    extra: UnknownAttributes,
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct CapturedText {
    #[xml(catch_all = "text")]
    text: UnknownText,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn unknown_attributes_scale_linearly_and_detect_duplicates_above_threshold() {
    use exemel::serialization::{OwnedName, UnknownAttributes};

    let count = 5_000usize;
    let limits = Limits::default()
        .with_collection_entries(count + 1)
        .with_buffered_bytes(count * 512);
    let mut xml = String::from(r#"<v xmlns:p="urn:p""#);
    for i in 0..count {
        let _ = fmt::Write::write_fmt(&mut xml, format_args!(r#" p:a{i}="{i}""#));
    }
    xml.push_str("/>");

    let from_events = <CapturedAttrs as FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str(&xml),
        limits,
    )
    .unwrap();
    assert_eq!(from_events.extra.0.len(), count);

    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let from_dom =
        CapturedAttrs::from_xml_element_with_limits(doc.document_element().unwrap(), limits)
            .unwrap();
    assert_eq!(from_dom, from_events);

    let dom_xml = from_events
        .to_xml_element_string_with_limits(XmlName::new("v"), limits)
        .unwrap();
    assert_eq!(
        <CapturedAttrs as FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(&dom_xml),
            limits,
        )
        .unwrap(),
        from_events
    );

    let event_xml = ToXmlEvents::to_xml_string_with_options(
        &from_events,
        XmlName::new("v"),
        &WriteOptions::default().with_limits(limits),
    )
    .unwrap();
    assert_eq!(
        <CapturedAttrs as FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(&event_xml),
            limits,
        )
        .unwrap(),
        from_events
    );

    let mut dup_entries = Vec::with_capacity(64);
    for i in 0..63 {
        dup_entries.push((
            OwnedName::new(XmlName {
                local: &format!("a{i}"),
                namespace: Some("urn:p"),
                prefix: Some("p"),
            }),
            String::from("v"),
        ));
    }
    dup_entries.push((
        OwnedName::new(XmlName {
            local: "a5",
            namespace: Some("urn:p"),
            prefix: Some("q"),
        }),
        String::from("dup"),
    ));
    let dup = CapturedAttrs {
        extra: UnknownAttributes(dup_entries),
    };
    assert!(
        dup.to_xml_element_string(XmlName::new("v"))
            .unwrap_err()
            .to_string()
            .contains("duplicate captured attribute")
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn unknown_attributes_and_text_validate_names_and_xml_1_0_chars_on_dom_append() {
    use exemel::serialization::{OwnedName, UnknownAttributes, UnknownText};

    for (name, value) in [
        (XmlName::new("bad name"), "ok"),
        (XmlName::new("1invalid"), "ok"),
        (XmlName::new("xmlns"), "urn:bad"),
        (
            XmlName {
                local: "a",
                namespace: Some("urn:x"),
                prefix: None,
            },
            "ok",
        ),
        (XmlName::new("a"), "has\0nul"),
        (XmlName::new("a"), "has\u{000B}vt"),
    ] {
        let bad = CapturedAttrs {
            extra: UnknownAttributes(vec![(OwnedName::new(name), String::from(value))]),
        };
        assert!(
            bad.to_xml_document(XmlName::new("v")).is_err(),
            "append_attributes must reject ({name:?}, {value:?})"
        );
        assert!(
            bad.to_xml_element_string(XmlName::new("v")).is_err(),
            "write_attributes must reject ({name:?}, {value:?})"
        );
    }

    for value in ["has\0nul", "has\u{000B}vt", "has\u{FFFE}nonchar"] {
        let bad = CapturedText {
            text: UnknownText(String::from(value)),
        };
        assert!(
            bad.to_xml_document(XmlName::new("v")).is_err(),
            "append_content must reject {value:?}"
        );
        assert!(
            bad.to_xml_element_string(XmlName::new("v")).is_err(),
            "write_content must reject {value:?}"
        );
    }
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct AttributeAfterContent {
    first: String,
    #[xml(attribute)]
    id: u32,
    second: String,
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn attributes_are_prepared_before_declaration_ordered_content() {
    let value = AttributeAfterContent {
        first: "a".into(),
        id: 7,
        second: "b".into(),
    };
    all(&value);
    let xml = value.to_xml_element_string(XmlName::new("v")).unwrap();
    assert!(xml.find("id=\"7\"").unwrap() < xml.find("<first").unwrap());
    assert!(xml.find("<first").unwrap() < xml.find("<second").unwrap());
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[xml(deny_unknown)]
struct Header {
    #[xml(attribute, alias = "legacy-id")]
    id: u32,
    #[xml(default, alias = "legacy-label")]
    label: String,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn attribute_dispatch_preserves_same_alias_first_value_and_error_priority() {
    use exemel::model::{Attribute, Attributes, EventKind, Namespaces, XmlEvent};
    use exemel::serialization::{Context, ElementState};
    let attributes = [
        Attribute {
            name: XmlName::new("id"),
            value: "7",
        },
        Attribute {
            name: XmlName::new("id"),
            value: "9",
        },
    ];
    let mut state = Header::element_state();
    let mut context = Context::new(Limits::default());
    state
        .push_event(
            &XmlEvent::new(EventKind::StartElement {
                name: XmlName::new("v"),
                attributes: Attributes::new(&attributes),
                namespaces: Namespaces::new(&[]),
                empty: false,
            }),
            &mut context,
        )
        .unwrap();
    assert_eq!(
        state
            .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(Header {
            id: 7,
            label: String::new()
        }),
    );
    for (xml, error) in [
        (
            "<v id='bad' legacy-id='8' extra='unknown'/>",
            "unknown field 'extra'",
        ),
        ("<v id='bad' legacy-id='8'/>", "id: duplicate field 'id'"),
    ] {
        assert_eq!(Header::from_xml_str(xml).unwrap_err().to_string(), error);
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn shared_fields_factory_keeps_relaxed_unknown_attribute_and_child_semantics() {
    use exemel::model::EventKind;
    use exemel::serialization::derive_support::field_routing::FromXmlEventsFields;
    use exemel::serialization::{Context, ElementState};
    use exemel::stream::adapters::StringEventReader;
    let xml =
        "<v id='7' extra='ignored'><ignored>skip</ignored><legacy-label>kept</legacy-label></v>";
    assert_eq!(
        Header::from_xml_str(xml).unwrap_err().to_string(),
        "unknown field 'extra'"
    );
    let mut state = <Header as FromXmlEventsFields>::fields_state();
    let mut context = Context::new(Limits::default());
    let mut reader = StringEventReader::from_str(xml);
    let mut value = None;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(
            event.kind(),
            EventKind::StartDocument { .. } | EventKind::EndDocument
        ) {
            continue;
        }
        if let Some(result) = state.push_event(&event, &mut context).unwrap() {
            value = Some(result);
        }
    }
    assert_eq!(
        value,
        Some(Header {
            id: 7,
            label: "kept".into()
        })
    );
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
enum Message {
    Ready,
    Text(String),
    Fixed([u32; 2]),
    Pair(bool, String),
    Values {
        #[xml(attribute)]
        enabled: bool,
        item: Vec<Option<u32>>,
    },
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[xml(deny_unknown)]
struct Packet {
    body: Vec<Message>,
    lookup: BTreeMap<String, Option<Sequence<Vec<u16>>>>,
    #[xml(flatten)]
    header: Header,
}

#[cfg(feature = "readwrite-dom")]
fn packet() -> Packet {
    Packet {
        body: vec![
            Message::Ready,
            Message::Text("a < b & c".into()),
            Message::Fixed([3, 5]),
            Message::Pair(true, "pair".into()),
            Message::Values {
                enabled: true,
                item: vec![Some(7), None],
            },
        ],
        lookup: BTreeMap::from([
            (String::new(), None),
            ("empty".into(), Some(Sequence::new(vec![]))),
            ("values".into(), Some(Sequence::new(vec![2, 4]))),
        ]),
        header: Header {
            id: 11,
            label: "head & tail".into(),
        },
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn flattened_compound_values_round_trip_without_implicit_buffers() {
    let value = packet();
    let limits = Limits::default().with_buffered_bytes(0);
    let xml = value
        .to_xml_element_string_with_limits(XmlName::new("packet"), limits)
        .unwrap();
    let opening_tag = xml.split_once('>').unwrap().0;
    assert!(opening_tag.starts_with("<packet "), "{xml}");
    assert!(opening_tag.contains(" id=\"11\""), "{xml}");
    assert!(!xml.contains("<header"));
    assert_eq!(Packet::from_xml(&xml).unwrap(), value);
    assert_eq!(
        <Packet as exemel::serialization::FromXmlEvents>::from_xml_str(&xml).unwrap(),
        value
    );

    let doc = value
        .to_xml_document_with_limits(XmlName::new("packet"), limits)
        .unwrap();
    assert_eq!(
        Packet::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );

    let mut encoder = value.encoder_with_limits(XmlName::new("packet"), limits);
    let mut decoder = Packet::decoder_with_limits(limits);
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    drop(encoder);
    assert_eq!(decoder.finish().unwrap(), value);

    for width in [1, 2, 7, xml.len()] {
        let round_trip = <Packet as exemel::serialization::FromXmlEvents>::from_byte_chunks(
            ByteReader::new(),
            xml.as_bytes().chunks(width),
            limits,
            |_| panic!("unexpected resource request"),
        )
        .unwrap();
        assert_eq!(round_trip, value);
    }
    let batch = format!("<batch><unused><deep>skip</deep></unused>{xml}</batch>");
    let selected = Projection::<Packet>::new(&[XmlName::new("batch"), XmlName::new("packet")])
        .project_str(&batch)
        .unwrap();
    assert_eq!(selected, [value]);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn flattened_aliases_defaults_and_strictness_share_complete_input_validation() {
    let xml = "<packet legacy-id='7'><body><Ready/></body><lookup/></packet>";
    let expected = Packet {
        body: vec![Message::Ready],
        lookup: BTreeMap::new(),
        header: Header {
            id: 7,
            label: String::new(),
        },
    };
    assert_eq!(Packet::from_xml(xml).unwrap(), expected);
    assert_eq!(
        <Packet as exemel::serialization::FromXmlEvents>::from_xml_str(xml).unwrap(),
        expected
    );
    let alias = "<packet id='7'><lookup/><legacy-label>old</legacy-label></packet>";
    assert_eq!(Packet::from_xml(alias).unwrap().header.label, "old");
    assert_eq!(
        <Packet as exemel::serialization::FromXmlEvents>::from_xml_str(alias)
            .unwrap()
            .header
            .label,
        "old"
    );

    for invalid in [
        "<packet id='7' legacy-id='8'><lookup/></packet>",
        "<packet id='7' extra='bad'><lookup/></packet>",
        "<packet id='7'><lookup/><unknown/></packet>",
        "<packet id='bad'><lookup/></packet>",
        "<packet id='7'><lookup/><label>a</label><legacy-label>b</legacy-label></packet>",
        "<packet id='7'><lookup/></packet>trailing",
    ] {
        Packet::from_xml(invalid).unwrap_err();
        <Packet as exemel::serialization::FromXmlEvents>::from_xml_str(invalid).unwrap_err();
    }
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct Note {
    text: String,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn exports_all_four_traits_and_derives() {
    let value = Note {
        text: "hello & goodbye".into(),
    };
    let xml = value
        .to_xml_element_string(XmlName::new("message"))
        .unwrap();
    assert_eq!(xml, "<message><text>hello &amp; goodbye</text></message>");
    assert_eq!(Note::from_xml(&xml).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("message")).unwrap();
    assert_eq!(
        Note::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = value.encoder(XmlName::new("message"));
    let mut decoder = Note::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
    assert_eq!(
        encode(&value, XmlName::new("message")),
        b"<?xml version=\"1.0\"?><message><text>hello &amp; goodbye</text></message>"
    );
}

#[derive(FromXmlEvents, ToXmlEvents)]
struct Generic<R, S, const N: usize> {
    scalar: R,
    #[xml(nested)]
    nested: S,
}

#[derive(ToXmlEvents)]
struct Borrowed<'__exemel_events_0> {
    text: &'__exemel_events_0 str,
}

#[derive(FromXmlEvents, ToXmlEvents)]
struct Shadowed<Option, Result> {
    first: Option,
    second: Result,
}

#[expect(unreachable_pub, reason = "public paths used by derive expansion")]
mod aliases {
    pub use exemel::{model, serialization};
}

#[derive(FromXmlEvents, ToXmlEvents)]
#[xml(crate = "crate::derive::aliases")]
struct Aliased {
    value: String,
}

#[test]
fn generic_nested_and_borrowed_values_have_hygienic_sessions() {
    let value = Generic::<u32, Child, 2> {
        scalar: 42,
        nested: Child {
            text: "child".into(),
        },
    };
    let bytes = encode(&value, XmlName::new("generic"));
    let mut reader = ByteReader::new();
    let mut decoder = Generic::<u32, Child, 2>::decoder();
    feed(&mut reader.push(bytes).unwrap(), &mut decoder);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    let actual = decoder.finish().unwrap();
    assert_eq!(actual.scalar, 42);
    assert_eq!(actual.nested.text, "child");
    let text = String::from("borrowed");
    let bytes = encode(&Borrowed { text: &text }, XmlName::new("r"));
    assert!(
        str::from_utf8(&bytes)
            .unwrap()
            .contains("<text>borrowed</text>")
    );
    let bytes = encode(
        &Shadowed {
            first: 1u8,
            second: 2u8,
        },
        XmlName::new("r"),
    );
    let mut reader = ByteReader::new();
    let mut decoder = Shadowed::<u8, u8>::decoder();
    feed(&mut reader.push(bytes).unwrap(), &mut decoder);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    let actual = decoder.finish().unwrap();
    assert_eq!((actual.first, actual.second), (1, 2));
    let bytes = encode(
        &Aliased {
            value: "aliased".into(),
        },
        XmlName::new("r"),
    );
    let mut reader = ByteReader::new();
    let mut decoder = Aliased::decoder();
    feed(&mut reader.push(bytes).unwrap(), &mut decoder);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    assert_eq!(decoder.finish().unwrap().value, "aliased");
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn derive_helpers_format_errors_and_escape_xml_specials() {
    use {
        exemel::dom::derive_support::error_for_node,
        exemel::dom::derive_support::esc_attr,
        exemel::dom::derive_support::missing_field,
        exemel::serialization::{Context, Limits},
    };

    assert_eq!(missing_field("title"), "missing field 'title'");

    let doc = Document::parse(StringEventReader::from_str(
        r#"<p:item xmlns:p="urn:items"/>"#,
    ))
    .unwrap();
    let item = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        error_for_node("invalid element", doc.resolve(item).unwrap()),
        concat!("invalid element ", "{urn:items}", " item")
    );

    let mut text = String::new();
    let context = Context::new(Limits::default());
    context.write_text(&"safe & < >\r done", &mut text).unwrap();
    assert_eq!(text, "safe &amp; &lt; &gt;&#13; done");

    let mut attr = String::new();
    esc_attr("safe & < > \"\t\n\r done", &mut attr);
    assert_eq!(attr, "safe &amp; &lt; &gt; &quot;&#9;&#10;&#13; done");

    let mut streamed_text = String::new();
    context
        .write_text(&format_args!("{} < {}", 1, 2), &mut streamed_text)
        .unwrap();
    assert_eq!(streamed_text, "1 &lt; 2");

    let mut streamed_attr = String::new();
    context
        .write_attribute(&format_args!("\"{}\"\n", 7), &mut streamed_attr)
        .unwrap();
    assert_eq!(streamed_attr, "&quot;7&quot;&#10;");
}

#[cfg(feature = "readwrite-dom")]
mod runtime_tagged {
    use super::*;
    use crate::support::{fails, output_error};
    use exemel::serialization::{Error, Limit};

    #[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
    #[xml(tag = "kind")]
    enum Internal {
        Ready,
        Record {
            #[xml(attribute)]
            id: u32,
            value: String,
        },
    }

    #[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
    #[xml(tag = "kind", content = "payload", deny_unknown)]
    enum Adjacent {
        Ready,
        Text(String),
        Record { value: u32 },
    }

    #[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
    #[xml(tag = "kind", tag_child)]
    enum ChildTag {
        Ready,
        Record { value: u32 },
    }

    #[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
    #[xml(tag = "kind", tag_child, late_tag)]
    enum LateTag {
        Ready,
        Record { value: u32 },
    }

    #[test]
    fn tagged_payloads_round_trip_through_all_runtime_output_paths() {
        all(&Internal::Ready);
        all(&Internal::Record {
            id: 8,
            value: "a & b".into(),
        });
        all(&Adjacent::Ready);
        all(&Adjacent::Text("payload & text".into()));
        all(&Adjacent::Record { value: 19 });
        all(&ChildTag::Ready);
        all(&ChildTag::Record { value: 23 });
        all(&LateTag::Ready);
        all(&LateTag::Record { value: 29 });
        assert_eq!(
            LateTag::from_xml("<v><value>7</value><kind>Record</kind></v>").unwrap(),
            LateTag::Record { value: 7 }
        );
        assert_eq!(
            <LateTag as FromXmlEvents>::from_xml_str(
                "<v><value>7</value><kind>Rec<![CDATA[ord]]><!--x--><?p x?></kind></v>"
            )
            .unwrap(),
            LateTag::Record { value: 7 }
        );
        assert_eq!(<ChildTag as FromXmlEvents>::from_xml_str("<v> <!--before--><kind>Rec<![CDATA[ord]]><!--tag--><?p x?></kind><value>3</value></v>").unwrap(), ChildTag::Record { value: 3 });
    }

    #[test]
    fn tag_framing_rejects_missing_duplicate_late_and_non_scalar_tags() {
        for xml in [
            "<v/>",
            "<v><kind>Ready</kind><kind>Ready</kind></v>",
            "<v><value>1</value><kind>Record</kind></v>",
            "<v>text<kind>Ready</kind></v>",
            "<v><kind><nested/></kind></v>",
        ] {
            fails::<ChildTag>(xml);
        }
        for xml in [
            "<v><value>1</value></v>",
            "<v><kind>Ready</kind><kind>Ready</kind></v>",
            "<v><kind><nested/></kind></v>",
        ] {
            fails::<LateTag>(xml);
        }
        for xml in [
            "<v/>",
            "<v kind='Unknown'/>",
            "<v kind='Ready' extra='x'/>",
            "<v kind='Ready'><extra/></v>",
            "<v kind='Ready'>not-empty</v>",
        ] {
            fails::<Internal>(xml);
        }
        for xml in [
            "<v kind='Ready'/>",
            "<v kind='Ready' extra='x'><payload/></v>",
            "<v kind='Ready'>text<payload/></v>",
            "<v kind='Ready'><other/></v>",
            "<v kind='Ready'><payload/><payload/></v>",
            "<v kind='Text'><payload>x</payload><extra/></v>",
        ] {
            fails::<Adjacent>(xml);
        }
        let limits = Limits::default().with_depth(1);
        assert!(matches!(
            output_error(&ChildTag::Ready, &limits).cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                ..
            }
        ));
        let limits = Limits::default().with_buffered_bytes(0);
        let error =
            crate::support::decode::<LateTag>("<v><kind>Ready</kind></v>", &limits).unwrap_err();
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                maximum: 0
            }
        ));
    }
}

#[cfg(feature = "readwrite-dom")]
mod runtime_capture {
    use super::*;
    use exemel::model::XmlEvent;
    use exemel::serialization::EventSource;
    use exemel::serialization::PublicState;
    use exemel::serialization::derive_support::field_routing::{
        FieldKind, FieldName, FromXmlElementFields, FromXmlEventsFields, ToXmlElementFields,
        ToXmlEventsFields, validate_capture, validate_static,
    };
    use exemel::serialization::{
        BufferedElement, Context, ElementState, Error, Limit, OwnedName, UnknownChildren,
    };
    #[cfg(feature = "std")]
    use std::collections::HashMap;
    use std::panic;

    #[test]
    fn dom_field_validation_rejects_unclaimed_children_and_ambiguous_prefixes() {
        use exemel::serialization::derive_support::{field_events, field_routing};
        let doc = Document::parse(StringEventReader::from_str("<v><unclaimed/></v>")).unwrap();
        let root = doc.document_element().unwrap();
        let mut context = Context::new(Limits::default());
        assert!(
            matches!(field_routing::validate_element(root, &[], true, &mut context).unwrap_err(), Error::UnknownField(name) if name == "unclaimed")
        );
        field_routing::validate_element(
            root,
            &[FieldName::Flatten(&[FieldName::CatchAll(
                FieldKind::Element,
            )])],
            true,
            &mut context,
        )
        .unwrap();
        for prefix in [None, Some("p")] {
            let mut doc = Document::new().unwrap();
            let mut document = doc.root_mut();
            let mut root = document
                .append_element_ns(Some("urn:root"), Some("p"), "v")
                .unwrap();
            root.set_attribute_ns(Some("urn:other"), prefix, "a", "value")
                .unwrap();
            let error = field_events::validate_dom_prefixes(root.as_ref()).unwrap_err();
            assert!(error.to_string().contains(if prefix.is_some() {
                "conflicting flattened"
            } else {
                "requires a prefix"
            }));
        }
    }

    struct DefaultValidatedText(UnknownText);

    impl ToXmlEventsFields for DefaultValidatedText {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Text)];

        fn fields_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            self.0.fields_source(name)
        }
    }

    #[test]
    fn manual_field_mappings_can_use_the_default_validation_hook() {
        let value = DefaultValidatedText(UnknownText("manual & text".into()));
        ToXmlEventsFields::validate_fields(&value, &[]).unwrap();
        let xml = Fields(value).to_xml_string(XmlName::new("v")).unwrap();
        assert_eq!(
            <String as FromXmlEvents>::from_xml_str(xml).unwrap(),
            "manual & text"
        );
    }

    #[test]
    fn optional_field_presence_excludes_reserved_attributes_but_detects_direct_text() {
        use exemel::serialization::derive_support::{field_events, field_routing};
        const ATTRIBUTES: &[FieldName] = &[FieldName::CatchAll(FieldKind::Attribute)];
        const TEXT: &[FieldName] = &[FieldName::CatchAll(FieldKind::Text)];
        const RESERVED: &[FieldName] = &[FieldName::Name(FieldKind::Attribute, "known", None)];
        for (xml, attributes_present, text_present) in [
            ("<v known='1'/>", false, false),
            ("<v known='1' extra='2'/>", true, false),
            ("<v><!--ignored--><?pi data?></v>", false, false),
            ("<v> \t</v>", false, true),
        ] {
            let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            let root = doc.document_element().unwrap();
            assert_eq!(
                field_events::present_element(root, ATTRIBUTES, RESERVED),
                attributes_present
            );
            assert_eq!(
                field_events::present_element(root, TEXT, RESERVED),
                text_present
            );
        }
        validate_static(&[
            FieldName::Name(FieldKind::Element, "same", None),
            FieldName::Name(FieldKind::Element, "same", Some("urn:other")),
        ]);
        let doc = Document::parse(StringEventReader::from_str(
            "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='false'/>",
        ))
        .unwrap();
        field_routing::validate_element(
            doc.document_element().unwrap(),
            &[],
            true,
            &mut Context::new(Limits::default()),
        )
        .unwrap();
    }

    #[test]
    fn child_capture_preserves_nonbuffer_errors_in_input_and_dom_output() {
        use exemel::model::EventKind;
        let mut state = UnknownChildren::fields_state();
        let mut context = Context::new(Limits::default());
        for event in [
            XmlEvent::start_element(XmlName::new("v")),
            XmlEvent::start_element(XmlName::new("child")),
        ] {
            state.push_event(&event, &mut context).unwrap();
        }
        assert_eq!(
            state
                .push_event(
                    &XmlEvent::new(EventKind::Comment("invalid--comment")),
                    &mut context
                )
                .unwrap_err()
                .to_string(),
            "invalid XML comment",
        );
        let child = <BufferedElement as FromXmlEvents>::from_xml_str("<child/>").unwrap();
        let children = UnknownChildren(vec![child]);
        let mut doc = Document::new().unwrap();
        let mut document = doc.root_mut();
        let mut root = document.append_element("v").unwrap();
        let mut context = Context::new(Limits::default().with_depth(0));
        assert!(matches!(
            children
                .append_content(&mut root, &mut context)
                .unwrap_err()
                .cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 0
            },
        ));
        assert_eq!(context.depth(), 0);
    }

    struct Fields<T>(T);

    impl<T: FromXmlEventsFields> FromXmlEvents for Fields<T> {
        fn element_state() -> impl ElementState<Self> {
            let mut state = T::fields_state();
            PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
                state
                    .push_event(event, context)
                    .map(|value| value.map(Self))
            })
        }
    }

    impl<T: ToXmlEventsFields> ToXmlEvents for Fields<T> {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            self.0.fields_source(name)
        }
    }

    #[test]
    fn standalone_field_sources_and_flattened_maps_finish_after_their_root() {
        let attrs = Fields(UnknownAttributes(vec![(
            OwnedName::new(XmlName::new("extra")),
            "a & b".into(),
        )]));
        let xml = attrs.to_xml_string(XmlName::new("v")).unwrap();
        let decoded = Fields::<UnknownAttributes>::from_xml_str(&xml).unwrap().0;
        assert_eq!(decoded, attrs.0);
        let children = Fields(UnknownChildren(vec![
            <BufferedElement as FromXmlEvents>::from_xml_str("<other><deep/></other>").unwrap(),
        ]));
        let xml = children.to_xml_string(XmlName::new("v")).unwrap();
        let decoded = Fields::<UnknownChildren>::from_xml_str(&xml).unwrap().0;
        assert_eq!(decoded.0.len(), 1);
        assert_eq!(decoded.0[0].name().local, "other");
        let text = Fields(UnknownText("text & detail".into()));
        let xml = text.to_xml_string(XmlName::new("v")).unwrap();
        assert_eq!(Fields::<UnknownText>::from_xml_str(xml).unwrap().0, text.0);
        let map = Fields(BTreeMap::from([
            ("alpha".to_owned(), 3u32),
            ("beta".to_owned(), 5),
        ]));
        let xml = map.to_xml_string(XmlName::new("v")).unwrap();
        assert_eq!(
            Fields::<BTreeMap<String, u32>>::from_xml_str(xml)
                .unwrap()
                .0,
            map.0
        );
        let mut state = BTreeMap::<String, u32>::fields_state();
        let mut context = Context::new(Limits::default());
        assert_eq!(
            state
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected flattened map root"
        );
        state
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert_eq!(
            state
                .push_event(&XmlEvent::text("invalid child"), &mut context)
                .unwrap_err()
                .to_string(),
            "flattened map requires child elements"
        );
        let reserved = [FieldName::Name(FieldKind::Element, "alpha", None)];
        assert!(ToXmlEventsFields::validate_fields(&map.0, &reserved).is_err());
        #[cfg(feature = "std")]
        let hash_map = HashMap::from([("alpha".to_owned(), 3u32)]);
        #[cfg(feature = "std")]
        assert_eq!(
            ToXmlEventsFields::validate_fields(&hash_map, &reserved)
                .unwrap_err()
                .to_string(),
            "flattened map key collides with a known field"
        );
        let error = crate::support::output_error(
            &Fields(BTreeMap::from([("long-key".to_owned(), 1u32)])),
            &Limits::default().with_scalar_bytes(3),
        );
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 3
            }
        ));
    }

    #[test]
    fn attribute_capture_checks_duplicates_and_budgets_before_retaining_values() {
        use exemel::model::{Attribute, Attributes, EventKind, Namespaces};
        let attributes = [
            Attribute {
                name: XmlName::new("a"),
                value: "first",
            },
            Attribute {
                name: XmlName::new("a"),
                value: "second",
            },
        ];
        let event = XmlEvent::new(EventKind::StartElement {
            name: XmlName::new("v"),
            attributes: Attributes::new(&attributes),
            namespaces: Namespaces::new(&[]),
            empty: false,
        });
        let mut state = UnknownAttributes::fields_state();
        assert!(
            state
                .push_event(&event, &mut Context::new(Limits::default()))
                .unwrap_err()
                .to_string()
                .contains("duplicate captured attribute")
        );
        for limits in [
            Limits::default().with_collection_entries(0),
            Limits::default().with_scalar_bytes(0),
            Limits::default().with_buffered_bytes(0),
        ] {
            let mut state = UnknownAttributes::fields_state();
            assert!(matches!(
                state
                    .push_event(&event, &mut Context::new(limits))
                    .unwrap_err()
                    .cause(),
                Error::LimitExceeded { .. }
            ));
        }
        let child =
            <BufferedElement as FromXmlEvents>::from_xml_str("<other>text</other>").unwrap();
        let limits = Limits::default().with_scalar_bytes(0);
        let error = crate::support::output_error(&Fields(UnknownChildren(vec![child])), &limits);
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 0
            }
        ));
    }

    #[derive(Debug, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
    #[xml(deny_unknown)]
    struct Captured {
        #[xml(attribute)]
        id: u32,
        known: u32,
        #[xml(catch_all = "attributes")]
        attributes: UnknownAttributes,
        #[xml(catch_all = "children")]
        children: UnknownChildren,
        #[xml(catch_all = "text")]
        text: UnknownText,
    }

    #[test]
    fn catch_all_fields_preserve_only_unclaimed_names_and_text() {
        let xml = "<v id='7' extra='a' xmlns:p='urn:p' p:a='b'>before<known>11</known><other><nested/></other>after</v>";
        let values = [
            <Captured as FromXmlEvents>::from_xml_str(xml).unwrap(),
            Captured::from_xml(xml).unwrap(),
        ];
        for value in values {
            assert_eq!(value.id, 7);
            assert_eq!(value.known, 11);
            assert_eq!(value.attributes.0.len(), 2);
            assert_eq!(value.attributes.0[0].0.as_name().local, "extra");
            assert_eq!(value.attributes.0[1].0.as_name().namespace, Some("urn:p"));
            assert_eq!(value.children.0.len(), 1);
            assert_eq!(value.children.0[0].name().local, "other");
            assert_eq!(value.text.0, "beforeafter");
            let xml = value.to_xml_element_string(XmlName::new("v")).unwrap();
            let decoded = <Captured as FromXmlEvents>::from_xml_str(&xml).unwrap();
            assert_eq!(decoded.attributes, value.attributes);
            assert_eq!(decoded.text, value.text);
            let doc = value.to_xml_document(XmlName::new("v")).unwrap();
            let decoded = Captured::from_xml_element(doc.document_element().unwrap()).unwrap();
            assert_eq!(decoded.attributes, value.attributes);
            assert_eq!(decoded.text, value.text);
        }
    }

    #[test]
    fn capture_output_rejects_reserved_names_duplicate_attributes_and_missing_prefixes() {
        let known_attr = [FieldName::Name(FieldKind::Attribute, "id", None)];
        let known_child = [FieldName::Name(FieldKind::Element, "known", None)];
        let attrs = UnknownAttributes(vec![(OwnedName::new(XmlName::new("id")), "x".into())]);
        assert!(ToXmlEventsFields::validate_fields(&attrs, &known_attr).is_err());
        assert!(ToXmlElementFields::validate_fields(&attrs, &known_attr).is_err());
        let duplicate = UnknownAttributes(vec![
            (OwnedName::new(XmlName::new("a")), "first".into()),
            (OwnedName::new(XmlName::new("a")), "second".into()),
        ]);
        assert!(
            ToXmlEventsFields::validate_fields(&duplicate, &[])
                .unwrap_err()
                .to_string()
                .contains("duplicate")
        );
        let children = UnknownChildren(vec![
            <BufferedElement as FromXmlEvents>::from_xml_str("<known/>").unwrap(),
        ]);
        assert!(ToXmlEventsFields::validate_fields(&children, &known_child).is_err());
        assert!(ToXmlElementFields::validate_fields(&children, &known_child).is_err());
        let attrs = UnknownAttributes(vec![(
            OwnedName::new(XmlName {
                local: "a",
                namespace: Some("urn:a"),
                prefix: None,
            }),
            "x".into(),
        )]);
        assert!(
            attrs
                .write_attributes(&mut String::new(), &mut Context::new(Limits::default()))
                .unwrap_err()
                .to_string()
                .contains("requires a prefix")
        );
    }

    #[test]
    fn capture_states_reject_wrong_categories_and_enforce_aggregate_buffer_budget() {
        let mut context = Context::new(Limits::default());
        let mut attrs = UnknownAttributes::fields_state();
        assert_eq!(
            attrs
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected capture root"
        );
        attrs
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert_eq!(
            attrs
                .push_event(&XmlEvent::text("child content"), &mut context)
                .unwrap_err()
                .to_string(),
            "attribute capture received child content"
        );
        let mut children = UnknownChildren::fields_state();
        assert_eq!(
            children
                .push_event(&XmlEvent::text("outside"), &mut context)
                .unwrap_err()
                .to_string(),
            "expected capture root"
        );
        children
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert_eq!(
            children
                .push_event(&XmlEvent::text("not a child"), &mut context)
                .unwrap_err()
                .to_string(),
            "child capture received non-element content"
        );
        let xml = "<v id='1'><known>2</known><a/><b/></v>";
        let value = <Captured as FromXmlEvents>::from_xml_str(xml).unwrap();
        let budget = value
            .children
            .0
            .iter()
            .map(BufferedElement::buffered_bytes)
            .sum::<usize>()
            - 1;
        let limits = Limits::default().with_buffered_bytes(budget);
        for error in [
            crate::support::decode::<Captured>(xml, &limits).unwrap_err(),
            Captured::from_xml_with_limits(xml, limits).unwrap_err(),
        ] {
            assert!(
                matches!(error.cause(), Error::LimitExceeded { limit: Limit::BufferedBytes, maximum } if *maximum == budget)
            );
        }
    }

    #[test]
    fn metadata_validation_recurses_and_rejects_ambiguous_claims() {
        let valid = [
            FieldName::Flatten(&[FieldName::Name(FieldKind::Element, "a", Some("urn:a"))]),
            FieldName::Name(FieldKind::Element, "a", Some("urn:b")),
            FieldName::Name(FieldKind::Attribute, "a", None),
            FieldName::CatchAll(FieldKind::Element),
        ];
        validate_static(&valid);
        validate_capture(
            &[FieldName::Flatten(&[FieldName::CatchAll(FieldKind::Text)])],
            FieldKind::Text,
        );
        for entries in [
            vec![
                FieldName::Name(FieldKind::Element, "a", None),
                FieldName::Name(FieldKind::Element, "a", None),
            ],
            vec![
                FieldName::CatchAll(FieldKind::Text),
                FieldName::Flatten(&[FieldName::CatchAll(FieldKind::Text)]),
            ],
        ] {
            assert!(panic::catch_unwind(|| validate_static(&entries)).is_err());
        }
        for entries in [
            vec![],
            vec![FieldName::CatchAll(FieldKind::Element)],
            vec![FieldName::Name(FieldKind::Text, "", None)],
        ] {
            assert!(panic::catch_unwind(|| validate_capture(&entries, FieldKind::Text)).is_err());
        }
        let doc = Document::parse(StringEventReader::from_str("<v>claimed</v>")).unwrap();
        let text = <UnknownText as FromXmlElementFields>::read_fields(
            doc.document_element().unwrap(),
            &mut Context::new(Limits::default()),
            &[FieldName::Name(FieldKind::Text, "", None)],
        )
        .unwrap();
        assert_eq!(text, UnknownText::default());
    }
}
