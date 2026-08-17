//! `StringEventReader`: borrowing, fusion, options, DTD handling, and metadata over in-memory input.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use crate::owned_events::{OwnedEvent, OwnedEvents};
use crate::support::contract::{
    EXTERNAL_INPUTS, MALFORMED_INPUTS, METADATA_INPUT, assert_metadata, drain, failure,
    requesting_resources, text,
};
use crate::support::events::{display_name, exemel};
use exemel::ErrorCategory;
use exemel::model::{EventKind, EventKind as XmlEvent};
use exemel::stream::{
    DtdPolicy, ReaderOptions,
    adapters::{EventReader, StringEventReader},
};

#[test]
fn borrows_values_and_explicit_snapshots_keep_names_after_consumption() {
    let input = String::from("<root a='unchanged'>borrowed<child/></root>");
    let mut events: StringEventReader<'_> = StringEventReader::from_str(&input);
    let mut retained = Vec::new();
    let mut starts = Vec::new();
    while let Some(event) = events.next_event() {
        let event = event.unwrap();
        match event.kind() {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                starts.push(display_name(name));
                if let Some(attribute) = attributes.iter().next() {
                    let offset = input.find("unchanged").unwrap();
                    assert_eq!(attribute.value.as_ptr(), input[offset..].as_ptr());
                }
            }
            XmlEvent::Text(value) => {
                let offset = input.find("borrowed").unwrap();
                assert_eq!(value.as_ptr(), input[offset..].as_ptr());
            }
            _ => {}
        }
        retained.push(OwnedEvent::capture(&event));
    }
    assert_eq!(starts, ["root", "child"]);
    assert!(events.next_event().is_none());
    drop(events);
    let retained = OwnedEvents(retained);
    let prepared = retained.prepare();
    let retained = prepared.events();
    assert!(matches!(
        retained.first().unwrap().kind(),
        XmlEvent::StartDocument { .. }
    ));
    assert!(matches!(
        retained.last().unwrap().kind(),
        XmlEvent::EndDocument
    ));
    let retained_names: Vec<_> = retained
        .iter()
        .filter_map(|event| match event.kind() {
            XmlEvent::StartElement { name, .. } => Some(display_name(name)),
            _ => None,
        })
        .collect();
    assert_eq!(retained_names, starts);
}

#[test]
fn every_constructor_fuses_after_a_complete_document() {
    fn standard<'a>(mut events: impl EventReader<'a>) {
        assert_eq!(drain(&mut events), 4);
        assert!(events.next_event().is_none());
        assert!(events.next_event().is_none());
    }
    standard(StringEventReader::from_str_with_options(
        "<r/>",
        &ReaderOptions::default(),
    ));
    standard(StringEventReader::from_str("<r/>"));
    standard(StringEventReader::from_utf8(b"<r/>").unwrap());
}

#[test]
fn named_string_reader_fuses_across_all_reading_interfaces() {
    for input in MALFORMED_INPUTS {
        let mut reader = StringEventReader::from_str(input);
        failure(&mut reader);
        assert!(reader.next_event().is_none());
        assert!(EventReader::next_event(&mut reader).is_none());
        assert!(
            reader
                .next_event_with_resources(None, &mut |_| {
                    panic!("a failed reader must not request resources")
                })
                .is_none()
        );
    }

    let mut reader = StringEventReader::from_str("<r/>");
    reader.next_event().unwrap().unwrap();
    assert_eq!(drain(&mut reader), 3);
    assert!(reader.next_event().is_none());

    let mut reader = StringEventReader::from_str("<r><broken></r>");
    failure(&mut reader);
    assert!(reader.next_event().is_none());
    assert!(reader.next_event().is_none());
}

#[test]
fn direct_construction_preserves_internal_only_dtd_policy() {
    let input = "<!DOCTYPE r SYSTEM 'not-loaded.dtd'><r/>";
    drain(StringEventReader::from_str(input));
    drain(StringEventReader::from_str_with_options(
        input,
        &ReaderOptions::default(),
    ));
    #[cfg(feature = "std")]
    {
        use exemel::stream::adapters::IoEventReader;

        drain(IoEventReader::from_reader(input.as_bytes()));
        drain(IoEventReader::from_reader_with_options(
            input.as_bytes(),
            &ReaderOptions::default(),
        ));
        for input in MALFORMED_INPUTS {
            let mut reader = IoEventReader::from_reader(input.as_bytes());
            failure(&mut reader);
            assert!(reader.next_event().is_none());
        }
    }
}

#[test]
fn event_lookups_accept_independent_owned_and_cow_names() {
    use std::borrow::Cow;
    let mut reader = StringEventReader::from_str("<v xmlns='urn:v' id='7'/>");
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    let XmlEvent::StartElement {
        name, attributes, ..
    } = event.kind()
    else {
        panic!("expected element");
    };
    assert!(name.matches(Some("urn:v"), "v"));
    assert!(name.matches(Some("urn:v"), String::from("v")));
    assert!(name.matches(Some("urn:v"), Cow::Borrowed("v")));
    assert_eq!(attributes.get(None, "id"), Some("7"));
    assert_eq!(
        attributes.get(None, Cow::<str>::Owned(String::from("id"))),
        Some("7")
    );
    let value = {
        let name = String::from("id");
        attributes.get(None, name)
    };
    assert_eq!(value, Some("7"));
}

#[test]
fn attribute_lookup_preserves_namespaces_and_borrows_values_from_both_storage_forms() {
    use exemel::model::Attributes;

    let mut reader = StringEventReader::from_str(
        "<r xmlns='urn:root' xmlns:a='urn:a' xmlns:b='urn:b' id='plain' a:id='first' b:id='second' empty=''/>",
    );
    reader.next_event().unwrap().unwrap();
    let event = reader.next_event().unwrap().unwrap();
    let XmlEvent::StartElement { attributes, .. } = event.kind() else {
        panic!("expected element");
    };
    let values: Vec<_> = attributes.iter().collect();
    for attributes in [attributes, Attributes::new(&values)] {
        assert_eq!(attributes.get(None, "id"), Some("plain"));
        assert_eq!(attributes.get(Some("urn:a"), "id"), Some("first"));
        assert_eq!(attributes.get(Some("urn:b"), "id"), Some("second"));
        assert_eq!(attributes.get(None, "empty"), Some(""));
        assert_eq!(attributes.get(None, "missing"), None);
        assert_eq!(attributes.get(Some("urn:root"), "id"), None);
        assert_eq!(attributes.get(Some("urn:unknown"), "id"), None);
        assert_eq!(attributes.get(Some("urn:a"), "a:id"), None);
        assert_eq!(
            attributes.get(Some("urn:a"), "id").unwrap().as_ptr(),
            values[1].value.as_ptr()
        );
    }
}

#[test]
fn errors_are_terminal_including_preparation_errors() {
    for input in MALFORMED_INPUTS {
        assert_eq!(
            failure(StringEventReader::from_str(input)).category(),
            ErrorCategory::InvalidInput
        );
    }
}

#[test]
fn options_are_copied_and_limits_are_enforced() {
    let events = {
        let options = ReaderOptions::new().with_max_depth(1);
        StringEventReader::from_str_with_options("<r><child/></r>", &options)
    };
    assert!(failure(events).is_depth_limit_exceeded());
    for options in [
        ReaderOptions::new().with_max_document_size(3),
        ReaderOptions::new().with_max_text_len(2),
        ReaderOptions::new().with_max_name_len(2),
        ReaderOptions::new().with_max_attributes_per_element(0),
        ReaderOptions::new().with_entity_expansion_limit(1),
    ] {
        let input = "<!DOCTYPE root [<!ENTITY e 'long'>]><root a='1'>&e;</root>";
        assert_eq!(
            failure(StringEventReader::from_str_with_options(input, &options)).category(),
            ErrorCategory::ResourceLimit
        );
    }
}

#[test]
fn external_resources_fail_without_a_handler_after_opt_in() {
    for input in EXTERNAL_INPUTS {
        let error = failure(requesting_resources(StringEventReader::from_str(input)));
        assert!(error.context().unwrap().contains("cannot supply one"));
    }
}

#[test]
fn explicit_entity_events_preserve_unexpanded_content() {
    let input = "<!DOCTYPE r [<!ENTITY local 'expanded'><!ENTITY ext SYSTEM 'not-loaded.xml'>]><r>&local;&ext;</r>";
    let options = ReaderOptions::new().with_entity_references_as_events(true);
    let mut events = StringEventReader::from_str_with_options(input, &options);
    let mut references = Vec::new();
    let mut ended = false;
    while let Some(event) = events.next_event() {
        match event.unwrap().kind() {
            XmlEvent::EntityReference(name) => references.push(name.to_owned()),
            XmlEvent::EndDocument => ended = true,
            _ => {}
        }
    }
    assert_eq!(references, ["local", "ext"]);
    assert!(ended);
}

#[test]
fn dtd_policy_controls_expansion_prohibition_and_deferred_validity() {
    let input = "<!DOCTYPE r [<!ENTITY e 'expanded'>]><r>&e;</r>";
    assert_eq!(text(StringEventReader::from_str(input)), "expanded");
    assert!(
        failure(StringEventReader::from_str_with_options(
            input,
            &ReaderOptions::new().with_dtd(DtdPolicy::Prohibit)
        ))
        .is_dtd_prohibited()
    );
    let invalid =
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r ref IDREF #IMPLIED>]><r ref='missing'/>";
    failure(StringEventReader::from_str_with_options(
        invalid,
        &ReaderOptions::new().with_dtd(DtdPolicy::Validate),
    ));
}

#[test]
fn non_normalized_options_remain_available() {
    for options in [
        ReaderOptions::new().with_namespaces(false),
        ReaderOptions::new().with_recover(true),
        ReaderOptions::new().with_coalesce_character_data(true),
    ] {
        assert_eq!(
            text(StringEventReader::from_str_with_options(
                "<r>a<![CDATA[b]]>c</r>",
                &options
            )),
            "abc"
        );
    }
    drain(StringEventReader::from_str_with_options(
        "<p:r/>",
        &ReaderOptions::new().with_namespaces(false),
    ));
}

#[test]
fn leading_bom_is_stripped_and_text_is_normalized() {
    assert_eq!(
        text(StringEventReader::from_str(
            "\u{feff}<r>café\r\n&amp;🌍</r>"
        )),
        "café\n&🌍"
    );
}

#[test]
fn metadata_uses_the_matching_interner() {
    assert_metadata!(StringEventReader::from_str(METADATA_INPUT));
}

#[test]
fn early_string_consumption_does_not_require_valid_trailing_xml() {
    let mut events = StringEventReader::from_str("<root/>trailing");
    assert!(matches!(
        events.next_event().unwrap().unwrap().kind(),
        XmlEvent::StartDocument { .. }
    ));
    let event = events.next_event().unwrap().unwrap();
    let XmlEvent::StartElement { name, .. } = event.kind() else {
        panic!("expected root");
    };
    assert_eq!(display_name(name), "root");
}

#[test]
fn constructor_does_not_request_external_resources() {
    for input in EXTERNAL_INPUTS {
        let mut reader = StringEventReader::from_str(input);
        let mut ended = false;
        while let Some(event) = reader.next_event() {
            ended |= matches!(event.unwrap().kind(), XmlEvent::EndDocument);
        }
        assert!(ended);
    }
}

#[test]
fn from_utf8_borrows_text_without_a_name_table() {
    let input = "<r>héllo</r>".as_bytes().to_vec();
    let text = {
        let mut reader = StringEventReader::from_utf8(&input).expect("valid UTF-8");
        assert!(matches!(
            reader
                .next_event()
                .as_ref()
                .map(|event| event.as_ref().unwrap().kind()),
            Some(EventKind::StartDocument { .. })
        ));
        assert!(matches!(
            reader
                .next_event()
                .as_ref()
                .map(|event| event.as_ref().unwrap().kind()),
            Some(EventKind::StartElement { .. })
        ));
        let event = reader.next_event().expect("text").expect("valid text");
        match event.kind() {
            EventKind::Text(text) => {
                assert_eq!(text, "héllo");
                assert_eq!(text.as_ptr(), input[3..].as_ptr());
                text.to_owned()
            }
            other => panic!("expected borrowed text, got {other:?}"),
        }
    };
    assert_eq!(text, "héllo");
}

#[test]
fn names_and_attributes_compare_across_independent_readers_without_resolution() {
    let first = String::from("<p:item xmlns:p='urn:items' p:id='one'/>");
    let second = first.clone();
    let mut left = StringEventReader::from_str(&first);
    let mut right = StringEventReader::from_str(&second);
    left.next_event().unwrap().unwrap();
    right.next_event().unwrap().unwrap();
    let left_event = left.next_event().unwrap().unwrap();
    let right_event = right.next_event().unwrap().unwrap();
    let EventKind::StartElement {
        name: left_name,
        attributes: left_attributes,
        ..
    } = left_event.kind()
    else {
        panic!("left element");
    };
    let EventKind::StartElement {
        name: right_name,
        attributes: right_attributes,
        ..
    } = right_event.kind()
    else {
        panic!("right element");
    };
    assert_eq!(left_name, right_name);
    assert_eq!(left_name.local, "item");
    assert_eq!(left_name.namespace, Some("urn:items"));
    assert_eq!(left_name.prefix, Some("p"));
    assert_eq!(
        left_attributes.iter().next(),
        right_attributes.iter().next()
    );
    assert_eq!(left_attributes.get(Some("urn:items"), "id"), Some("one"));
    assert!(right_name.matches(Some("urn:items"), "item"));
}

#[test]
fn from_utf8_strips_only_the_leading_bom_and_rejects_other_encodings() {
    let mut reader = StringEventReader::from_utf8("\u{feff}<r>\u{feff}</r>".as_bytes())
        .expect("valid UTF-8 with BOM");
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartDocument { .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartElement { .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::Text("\u{feff}"))
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndElement { .. })
    ));
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::EndDocument)
    ));
    assert!(reader.next_event().is_none());

    for bytes in [
        b"\xff\xfe<\0r\0/\0>\0".as_slice(),
        b"<r>\xc3</r>".as_slice(),
    ] {
        assert!(
            StringEventReader::from_utf8(bytes)
                .expect_err("not UTF-8")
                .is_invalid_encoding()
        );
    }
}

#[test]
fn parsed_names_need_no_lookup_table() {
    let mut reader =
        StringEventReader::from_str(r#"<parsedRoot parsedAttr="v"><parsedChild/></parsedRoot>"#);
    let mut names = Vec::new();
    while let Some(event) = reader.next_event() {
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = event.unwrap().kind()
        {
            names.push(name.local.to_owned());
            names.extend(
                attributes
                    .iter()
                    .map(|attribute| attribute.name.local.to_owned()),
            );
        }
    }
    assert_eq!(names, ["parsedRoot", "parsedAttr", "parsedChild"]);
}

#[test]
fn xml_space_is_tracked() {
    let mut r =
        StringEventReader::from_str(r#"<r xml:space="preserve"><c/><d xml:space="default"/></r>"#);
    let mut spaces = Vec::new();
    while let Some(ev) = r.next_event() {
        let name = match ev.unwrap().kind() {
            XmlEvent::StartElement { name, .. } => Some(display_name(name)),
            _ => None,
        };
        if let Some(name) = name {
            spaces.push((name, format!("{:?}", r.xml_space())));
        }
    }
    assert_eq!(
        spaces,
        vec![
            ("r".into(), "Preserve".into()),
            ("c".into(), "Preserve".into()),
            ("d".into(), "Default".into()),
        ]
    );
}

#[test]
fn leading_bom_is_stripped_and_inner_feff_is_content() {
    // A leading byte-order mark is stripped: the byte/decoder layer handles a BOM-prefixed stream,
    // and `StringEventReader::from_str` likewise drops a single leading U+FEFF (which a `String` read from a
    // BOM-prefixed UTF-8 file retains) so it is not mistaken for content before the root element.
    assert_eq!(exemel("\u{FEFF}<a/>"), Ok(()));
    // Only the *leading* mark is special: a U+FEFF inside content is a legitimate zero-width
    // no-break space and is preserved (the document remains well-formed).
    assert_eq!(exemel("<a>\u{FEFF}</a>"), Ok(()));
    // An XML declaration naming a compatible encoding is accepted.
    assert_eq!(
        exemel(r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#),
        Ok(())
    );
}
#[test]
#[cfg(feature = "readonly-dom")]
fn readonly_constructors_match_native_parsing_without_a_mutable_store() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;

    for xml in [
        "<r>value</r>",
        "<?xml version='1.1'?><r>a\u{85}b&#x1;c</r>",
        "<!DOCTYPE r [<!ENTITY x 'value'>]><r>&x;</r>",
    ] {
        let reference = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let expected = reference.root().as_node().string_value().into_owned();
        let owned = xml.to_owned();
        let from_str = ReadOnlyDocument::parse_str(owned).unwrap();
        assert_eq!(from_str.root().as_node().string_value(), expected);
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
        for bytes in [xml.as_bytes().to_vec(), utf16] {
            let from_bytes = ReadOnlyDocument::parse_bytes(bytes).unwrap();
            assert_eq!(from_bytes.root().as_node().string_value(), expected);
            assert_eq!(from_bytes.declaration(), reference.declaration());
        }
    }
}
