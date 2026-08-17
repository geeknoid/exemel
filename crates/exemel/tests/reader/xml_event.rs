//! Caller-created XML event views and configuration.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use exemel::stream::adapters::StringEventReader;

#[test]
fn standard_api_cloned_event_iterators_preserve_progress_and_resolved_hashes() {
    use exemel::model::{Attribute, Attributes, EventKind, NamespaceBinding, Namespaces, XmlName};
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut reader = StringEventReader::from_str("<r xmlns:p='urn:p' a='1' p:b='2'/>");
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    let EventKind::StartElement {
        attributes,
        namespaces,
        ..
    } = event.kind()
    else {
        panic!("start tag")
    };
    let mut iter = attributes.iter();
    assert_eq!(iter.next().unwrap().value, "1");
    assert_eq!(iter.clone().collect::<Vec<_>>(), iter.collect::<Vec<_>>());
    let namespace_iter = namespaces.iter();
    assert_eq!(
        namespace_iter.clone().collect::<Vec<_>>(),
        namespace_iter.collect::<Vec<_>>()
    );
    let caller_attributes = [
        Attribute {
            name: XmlName::new("a"),
            value: "1",
        },
        Attribute {
            name: XmlName {
                local: "b",
                namespace: Some("urn:p"),
                prefix: Some("p"),
            },
            value: "2",
        },
    ];
    let caller_namespaces = [NamespaceBinding {
        prefix: Some("p"),
        uri: "urn:p",
    }];
    let hash = |attributes: Attributes<'_>, namespaces: Namespaces<'_>| {
        let mut state = DefaultHasher::new();
        attributes.hash(&mut state);
        namespaces.hash(&mut state);
        state.finish()
    };
    assert_eq!(
        hash(attributes, namespaces),
        hash(
            Attributes::new(&caller_attributes),
            Namespaces::new(&caller_namespaces)
        )
    );
    assert_eq!(
        event
            .attribute_cow(Some("urn:p"), String::from("b"))
            .as_deref(),
        Some("2")
    );
}

#[test]
fn interrupted_campaign_native_retained_attributes_match_both_name_components() {
    let mut reader = StringEventReader::from_str(
        "<r xmlns:p='urn:a' xmlns:q='urn:b' p:other='wrong-local' q:id='wrong-namespace' p:id='right'/>",
    );
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    assert_eq!(
        event.attribute_cow(Some("urn:a"), "id").as_deref(),
        Some("right")
    );
    assert_eq!(event.attribute_cow(Some("urn:a"), "missing"), None);
    assert_eq!(event.attribute_cow(Some("urn:missing"), "id"), None);
    assert_eq!(event.attribute_cow(None, "id"), None);
    let debug = format!("{event:?}");
    assert!(debug.starts_with("XmlEvent { kind: "), "{debug}");
    assert!(debug.contains(", origin: "), "{debug}");
}

#[test]
fn interrupted_campaign_event_iterators_report_remaining_lengths_and_compare_bindings() {
    use exemel::model::{Attribute, Attributes, NamespaceBinding, Namespaces, XmlName};

    let attributes = [
        Attribute {
            name: XmlName::new("a"),
            value: "1",
        },
        Attribute {
            name: XmlName::new("b"),
            value: "2",
        },
    ];
    let bindings = [
        NamespaceBinding {
            prefix: Some("p"),
            uri: "urn:p",
        },
        NamespaceBinding {
            prefix: None,
            uri: "urn:default",
        },
    ];
    let mut attrs = Attributes::new(&attributes).iter();
    let mut ns = Namespaces::new(&bindings).iter();
    for remaining in (0..=2).rev() {
        assert_eq!(attrs.size_hint(), (remaining, Some(remaining)));
        assert_eq!(ns.size_hint(), (remaining, Some(remaining)));
        assert_eq!(attrs.next().is_some(), remaining != 0);
        assert_eq!(ns.next().is_some(), remaining != 0);
    }
    assert!(Attributes::new(&[]).is_empty());
    assert!(Namespaces::new(&[]).is_empty());
    let changed = [
        NamespaceBinding {
            prefix: Some("q"),
            ..bindings[0]
        },
        bindings[1],
    ];
    assert_ne!(Namespaces::new(&bindings), Namespaces::new(&changed));
    assert_eq!(Namespaces::new(&bindings), Namespaces::new(&bindings));
}

#[test]
fn borrowed_event_views_keep_owned_doctype_payloads_in_place() {
    use exemel::model::{DoctypeInfo, EventKind, XmlEvent, XmlText};

    let text = String::from("catalog");
    let pointer = text.as_ptr();
    let event = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
        name: XmlText::from(text),
        public_id: None,
        system_id: None,
    }));
    for _ in 0..2 {
        let EventKind::Doctype(info) = event.kind() else {
            panic!("expected doctype");
        };
        assert_eq!(info.name.as_str().as_ptr(), pointer);
        assert!(matches!(info.name, XmlText::Borrowed("catalog")));
    }
}

#[test]
fn native_event_debug_resolves_names_without_exposing_name_storage() {
    let mut reader = StringEventReader::from_str("<p:root xmlns:p='urn:r' id='x'/>");
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    let debug = format!("{event:?}");
    for resolved in ["\"root\"", "\"urn:r\"", "\"id\"", "\"x\""] {
        assert!(debug.contains(resolved), "{debug}");
    }
    for internal in ["Interner", "Atom", "Native", "Storage"] {
        assert!(!debug.contains(internal), "{debug}");
    }
}

#[test]
fn event_configuration_rejects_non_start_events() {
    use exemel::model::XmlEvent;
    assert!(XmlEvent::text("value").with_attributes(&[]).is_err());
    assert!(XmlEvent::text("value").with_namespaces(&[]).is_err());
}

#[test]
fn retaining_constructed_values_borrows_text_and_matches_expanded_attribute_names() {
    use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
    use std::borrow::Cow;

    let text = String::from("retained text");
    for kind in [EventKind::Text(&text), EventKind::CData(&text)] {
        let event = XmlEvent::new(kind);
        let Some(Cow::Borrowed(value)) = event.text_cow() else {
            panic!("constructed text must remain borrowed");
        };
        assert_eq!(value.as_ptr(), text.as_ptr());
        assert_eq!(value, text);
        assert_eq!(event.attribute_cow(None, "id"), None);
    }

    let attributes = [
        Attribute {
            name: XmlName::new("id"),
            value: "plain",
        },
        Attribute {
            name: XmlName {
                local: "id",
                namespace: Some("urn:ids"),
                prefix: Some("p"),
            },
            value: &text,
        },
    ];
    let event = XmlEvent::start_element(XmlName::new("r"))
        .with_attributes(&attributes)
        .unwrap();
    let EventKind::StartElement {
        attributes: view, ..
    } = event.kind()
    else {
        panic!("start tag");
    };
    assert_eq!(view.get(None, "id"), Some("plain"));
    assert_eq!(view.get(Some("urn:ids"), "id"), Some(text.as_str()));
    assert_eq!(view.get(Some("urn:other"), "id"), None);
    assert_eq!(
        event.attribute_cow(None, "id"),
        Some(Cow::Borrowed("plain"))
    );
    let Some(Cow::Borrowed(value)) = event.attribute_cow(Some("urn:ids"), "id") else {
        panic!("constructed attributes must remain borrowed");
    };
    assert_eq!(value.as_ptr(), text.as_ptr());
    assert_eq!(value, text);
    assert_eq!(event.attribute_cow(Some("urn:ids"), "other"), None);
    assert_eq!(event.attribute_cow(Some("urn:other"), "id"), None);
    assert_eq!(event.text_cow(), None);
    let end = XmlEvent::end_element(XmlName::new("r"));
    assert_eq!(end.text_cow(), None);
    assert_eq!(end.attribute_cow(None, "id"), None);
}

#[test]
fn retaining_native_values_copies_normalized_text_and_keeps_stable_input_borrowed() {
    use std::borrow::Cow;

    let mut reader = StringEventReader::from_str(
        "<r xmlns:p='urn:ids' id='plain' p:id='a&amp;b'>a&amp;b<![CDATA[stable]]></r>",
    );
    let start_document = reader.next_event().unwrap().unwrap();
    assert_eq!(start_document.text_cow(), None);
    assert_eq!(start_document.attribute_cow(None, "id"), None);
    let opening = reader.next_event().unwrap().unwrap();
    assert!(matches!(
        opening.attribute_cow(None, "id"),
        Some(Cow::Borrowed("plain"))
    ));
    let normalized_attribute = opening.attribute_cow(Some("urn:ids"), "id").unwrap();
    assert!(matches!(normalized_attribute, Cow::Owned(_)));
    assert_eq!(normalized_attribute, "a&b");
    assert_eq!(opening.attribute_cow(None, "other"), None);
    assert_eq!(opening.attribute_cow(Some("urn:other"), "id"), None);
    assert_eq!(opening.text_cow(), None);
    let normalized_text = reader.next_event().unwrap().unwrap().text_cow().unwrap();
    assert!(matches!(normalized_text, Cow::Owned(_)));
    assert_eq!(normalized_text, "a&b");
    let cdata = reader.next_event().unwrap().unwrap();
    assert!(matches!(cdata.text_cow(), Some(Cow::Borrowed("stable"))));
    assert_eq!(cdata.attribute_cow(None, "id"), None);
    while let Some(event) = reader.next_event() {
        event.unwrap();
    }
    assert_eq!(normalized_attribute, "a&b");
    assert_eq!(normalized_text, "a&b");
}

#[test]
fn event_views_implement_clone_and_equality() {
    use exemel::model::{Attributes, EventKind, Namespaces, XmlEvent};

    fn assert_traits<T: Clone + PartialEq + Eq>() {}

    assert_traits::<XmlEvent<'_, '_>>();
    assert_traits::<EventKind<'_>>();
    assert_traits::<Attributes<'_>>();
    assert_traits::<Namespaces<'_>>();
}

#[test]
fn reader_events_equal_their_clones_and_constructed_events_with_the_same_contents() {
    use exemel::model::{
        Attribute, Attributes, EventKind, EventOrigin, NamespaceBinding, Namespaces, XmlEvent,
        XmlName,
    };

    let name = XmlName {
        local: "root",
        namespace: Some("urn:r"),
        prefix: Some("p"),
    };
    let attributes = [
        Attribute {
            name: XmlName::new("id"),
            value: "x",
        },
        Attribute {
            name: XmlName::new("lang"),
            value: "en",
        },
    ];
    let swapped = [attributes[1], attributes[0]];
    let namespaces = [NamespaceBinding {
        prefix: Some("p"),
        uri: "urn:r",
    }];
    let constructed = |attributes| {
        XmlEvent::new(EventKind::StartElement {
            name,
            attributes: Attributes::new(attributes),
            namespaces: Namespaces::new(&namespaces),
            empty: true,
        })
    };

    let mut reader = StringEventReader::from_str("<p:root xmlns:p='urn:r' id='x' lang='en'/>");
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    assert_eq!(event.event_origin(), None);
    assert_eq!(event.clone(), event);
    assert_eq!(event, constructed(&attributes));
    assert_ne!(event, constructed(&swapped));
    assert_ne!(event, constructed(&attributes[..1]));
    assert_ne!(
        event,
        constructed(&attributes).with_origin(Some(EventOrigin::new("urn:part")))
    );
    let EventKind::StartElement {
        attributes: read, ..
    } = event.kind()
    else {
        panic!("expected a start tag");
    };
    assert_eq!(read, Attributes::new(&attributes));
    assert_ne!(read, Attributes::new(&swapped));
    assert_eq!(event.kind().clone(), event.kind());
}

#[test]
fn dec10_constructed_event_rejections_explain_the_required_event_kind() {
    use exemel::ErrorCategory;
    use exemel::model::{Attributes, NamespaceBinding, Namespaces, XmlEvent};

    let attributes = XmlEvent::text("body")
        .with_attributes(&[])
        .expect_err("text events cannot carry attributes");
    let namespaces = XmlEvent::text("body")
        .with_namespaces(&[])
        .expect_err("text events cannot carry namespace bindings");
    for (error, context) in [
        (attributes, "attributes require a constructed start element"),
        (namespaces, "namespaces require a constructed start element"),
    ] {
        assert_eq!(error.category(), ErrorCategory::InvalidState);
        assert_eq!(error.context(), Some(context));
    }
    let bindings = [NamespaceBinding {
        prefix: Some("p"),
        uri: "urn:p",
    }];
    assert_eq!(
        format!("{:?}", Namespaces::new(&bindings)),
        "[NamespaceBinding { prefix: Some(\"p\"), uri: \"urn:p\" }]"
    );
    assert!(Attributes::default().is_empty());
    assert!(Namespaces::default().is_empty());
}

#[test]
fn constructed_doctype_view_keeps_both_identifiers() {
    use exemel::model::{DoctypeInfo, EventKind, XmlEvent, XmlText};

    let event = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
        name: XmlText::from("root"),
        public_id: Some(XmlText::from("-//Example//EN")),
        system_id: Some(XmlText::from("root.dtd")),
    }));
    let EventKind::Doctype(info) = event.kind() else {
        panic!("expected a doctype view");
    };
    assert_eq!(info.name.as_str(), "root");
    assert_eq!(
        info.public_id.as_ref().map(XmlText::as_str),
        Some("-//Example//EN")
    );
    assert_eq!(
        info.system_id.as_ref().map(XmlText::as_str),
        Some("root.dtd")
    );
}
