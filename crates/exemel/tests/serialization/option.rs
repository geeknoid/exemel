//! Optional values, nil markers, and nested nullable layers.
#![cfg(feature = "derive")]
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use exemel::model::XmlName;
use exemel::serialization::FromXmlEvents;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{FromXmlElement, Limit, Limits, ToXmlElement, ToXmlEvents};
use exemel::stream::ByteReader;

#[cfg(feature = "readwrite-dom")]
use crate::support::{assert_limit_with_maximum, decode, round_trip};
use crate::support::{encode, feed};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::Context;

#[cfg(feature = "readwrite-dom")]
#[test]
fn layers_preserve_null_empty_and_present_values() {
    round_trip(&None::<String>);
    round_trip(&Some(String::new()));
    round_trip(&Some(()));
    round_trip(&None::<Option<String>>);
    round_trip(&Some(None::<String>));
    round_trip(&Some(Some(String::new())));
    round_trip(&Some(Some(Some(7u32))));
    round_trip(&Some(Box::new(None::<u32>)));
    assert_eq!(
        None::<String>
            .to_xml_element_string(XmlName::new("v"))
            .unwrap(),
        "<v xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"true\"/>"
    );
    assert_eq!(
        Some(String::new())
            .to_xml_element_string(XmlName::new("v"))
            .unwrap(),
        "<v></v>"
    );
    for (marker, expected) in [
        ("true", None),
        ("1", None),
        ("false", Some(String::new())),
        ("0", Some(String::new())),
    ] {
        let xml =
            format!("<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='{marker}'/>");
        assert_eq!(Option::<String>::from_xml(&xml).unwrap(), expected);
        assert_eq!(
            decode::<Option<String>>(&xml, &Limits::default()).unwrap(),
            expected
        );
    }
    let xml = "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='false'/>";
    assert_eq!(Option::<()>::from_xml(xml).unwrap(), Some(()));
    assert_eq!(
        decode::<Option<()>>(xml, &Limits::default()).unwrap(),
        Some(())
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn null_elements_reject_payloads_and_invalid_markers() {
    for xml in [
        "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='true'> </v>",
        "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='true'><child/></v>",
        "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='yes'/>",
        "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='TRUE'/>",
    ] {
        Option::<String>::from_xml(xml).unwrap_err();
        decode::<Option<String>>(xml, &Limits::default()).unwrap_err();
        String::from_xml(xml).unwrap_err();
        decode::<String>(xml, &Limits::default()).unwrap_err();
    }
    for xml in [
        "<v/>",
        "<v><other/></v>",
        "<v><some/><some/></v>",
        "<v>x<some/></v>",
    ] {
        Option::<Option<String>>::from_xml(xml).unwrap_err();
        decode::<Option<Option<String>>>(xml, &Limits::default()).unwrap_err();
    }
    let xml = "<v xmlns:n='http://www.w3.org/2001/XMLSchema-instance' n:nil='true'><!-- allowed --><?pi allowed?></v>";
    assert_eq!(Option::<String>::from_xml(xml).unwrap(), None);
    assert_eq!(
        decode::<Option<String>>(xml, &Limits::default()).unwrap(),
        None
    );
    let limits = Limits::default().with_scalar_bytes(3);
    assert_limit_with_maximum(
        &Option::<String>::from_xml_with_limits(xml, limits).unwrap_err(),
        Limit::ScalarBytes,
        3,
    );
    assert_limit_with_maximum(
        &decode::<Option<String>>(xml, &limits).unwrap_err(),
        Limit::ScalarBytes,
        3,
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn null_output_handles_existing_xsi_prefix_bindings() {
    for namespace in ["urn:other", "http://www.w3.org/2001/XMLSchema-instance"] {
        let name = XmlName {
            local: "value",
            namespace: Some(namespace),
            prefix: Some("xsi"),
        };
        let mut xml = String::new();
        None::<u32>.write_xml_element(name, &mut xml).unwrap();
        assert_eq!(Option::<u32>::from_xml(&xml).unwrap(), None);
        let value = None::<u32>;
        let mut encoder = value.encoder(name);
        let mut decoder = Option::<u32>::decoder();
        while let Some(frame) = encoder.next_event().unwrap() {
            decoder.push(&frame).unwrap();
        }
        assert_eq!(decoder.finish().unwrap(), None);
    }
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[xml(rename = "number", namespace = "urn:numbers", prefix = "n")]
struct NamedNumber(u32);

#[cfg(feature = "readwrite-dom")]
#[test]
fn wrapping_preserves_inner_root_metadata_without_changing_subtree_names() {
    round_trip(&Some(NamedNumber(7)));
    round_trip(&None::<NamedNumber>);
    round_trip(&Some(Some(NamedNumber(7))));
    let xml = None::<NamedNumber>
        .to_xml_element_string(XmlName::new("ignored"))
        .unwrap();
    assert!(xml.starts_with("<n:number xmlns:n=\"urn:numbers\""));
    Option::<NamedNumber>::from_xml("<wrong/>").unwrap_err();
    decode::<Option<NamedNumber>>("<wrong/>", &Limits::default()).unwrap_err();
    let mut xml = String::new();
    Some(NamedNumber(7))
        .write_xml_element(XmlName::new("caller"), &mut xml)
        .unwrap();
    assert_eq!(xml, "<caller>7</caller>");
}

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct NullableNumber(Option<u32>);

#[cfg(feature = "readwrite-dom")]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
struct OptionalFields {
    #[expect(clippy::option_option, reason = "verify distinct nested option states")]
    field: Option<Option<String>>,
    wrapped: Option<NullableNumber>,
    entries: Vec<Option<u32>>,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn nested_optional_fields_and_repeated_null_entries_keep_every_layer() {
    for field in [
        None,
        Some(None),
        Some(Some(String::new())),
        Some(Some("value".into())),
    ] {
        for wrapped in [
            None,
            Some(NullableNumber(None)),
            Some(NullableNumber(Some(7))),
        ] {
            round_trip(&OptionalFields {
                field: field.clone(),
                wrapped,
                entries: vec![None, Some(1), None],
            });
        }
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn nested_option_depth_and_context_spill_boundaries_are_exact() {
    let value = Some(Some(Some(1u32)));
    let xml = value.to_xml_element_string(XmlName::new("value")).unwrap();
    let limits = Limits::default().with_depth(2);
    for error in [
        Option::<Option<Option<u32>>>::from_xml_with_limits(&xml, limits).unwrap_err(),
        decode::<Option<Option<Option<u32>>>>(&xml, &limits).unwrap_err(),
        value
            .to_xml_element_string_with_limits(XmlName::new("value"), limits)
            .unwrap_err(),
        value
            .to_xml_document_with_limits(XmlName::new("value"), limits)
            .unwrap_err(),
    ] {
        assert_limit_with_maximum(&error, Limit::Depth, 2);
    }
    let mut encoder = value.encoder_with_limits(XmlName::new("value"), limits);
    for _ in 0..3 {
        encoder.next_event().unwrap().unwrap();
    }
    assert_limit_with_maximum(&encoder.next_event().unwrap_err(), Limit::Depth, 2);
    assert!(encoder.next_event().unwrap().is_none());

    let mut context = Context::new(Limits::default().with_depth(9));
    for depth in 1..=9 {
        context.enter_element().unwrap();
        assert_eq!(context.depth(), depth);
    }
    assert_limit_with_maximum(&context.enter_element().unwrap_err(), Limit::Depth, 9);
    assert_eq!(context.depth(), 9);
    for depth in (0..9).rev() {
        context.leave_element();
        assert_eq!(context.depth(), depth);
    }
}

#[test]
fn nested_nullable_sequences_need_only_stream_and_derive() {
    let value = vec![Some(vec![]), None, Some(vec![7u32, 8])];
    let bytes = encode(&value, XmlName::new("values"));
    let mut reader = ByteReader::new();
    let mut decoder = Vec::<Option<Vec<u32>>>::decoder();
    feed(&mut reader.push(bytes).unwrap(), &mut decoder);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    assert_eq!(decoder.finish().unwrap(), value);
}

#[test]
fn option_states_accept_empty_nil_fragments_and_nested_wrapper_whitespace() {
    use exemel::model::{Attribute, Attributes, EventKind, Namespaces, XmlEvent};
    use exemel::serialization::{Context, ElementState, Limits};
    let mut context = Context::new(Limits::default());
    let mut state = Option::<String>::element_state();
    assert_eq!(
        state
            .push_event(&XmlEvent::text("not a header"), &mut context)
            .unwrap_err()
            .to_string(),
        "expected option element"
    );
    let attrs = [Attribute {
        name: XmlName {
            local: "nil",
            namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
            prefix: Some("xsi"),
        },
        value: "true",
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
    for event in [XmlEvent::text(""), XmlEvent::new(EventKind::CData(""))] {
        assert_eq!(state.push_event(&event, &mut context).unwrap(), None);
    }
    assert_eq!(
        state
            .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(None)
    );
    assert_eq!(
        state
            .push_event(&XmlEvent::text("late"), &mut context)
            .unwrap_err()
            .to_string(),
        "option mapping is already complete"
    );
    assert_eq!(
        <Option<Option<u32>> as FromXmlEvents>::from_xml_str(
            "<v> <!--before--><some>7</some> <?run x?></v>"
        )
        .unwrap(),
        Some(Some(7)),
    );
}
