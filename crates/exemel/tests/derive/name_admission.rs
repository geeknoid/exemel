#![expect(clippy::unwrap_used, reason = "name admission regressions")]

use exemel::dom::Document;
use exemel::model::XmlName;
use exemel::serialization;
use exemel::serialization::{FromXmlElement as _, Limits, ToXmlElement as _, ToXmlEvents as _};
use exemel_derive::{FromXmlElement, ToXmlElement, ToXmlEvents};
use proc_macro2::TokenStream;
use std::str;

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, ToXmlEvents)]
struct Record {
    #[xml(attribute, namespace = "urn:attribute", prefix = "p")]
    id: u32,
    value: String,
}

fn record() -> Record {
    Record {
        id: 7,
        value: "text".into(),
    }
}

#[test]
fn named_fields_reject_invalid_runtime_names_in_strings_and_events() {
    let value = record();
    for name in [
        XmlName::new(""),
        XmlName::new("bad name"),
        XmlName::new("p:root"),
        XmlName::new("\u{80}"),
        XmlName::new("\u{300}"),
        XmlName::new("\u{F0000}"),
        XmlName {
            local: "root",
            prefix: Some("p"),
            namespace: None,
        },
        XmlName {
            local: "root",
            prefix: Some("bad prefix"),
            namespace: Some("urn:r"),
        },
        XmlName {
            local: "root",
            prefix: None,
            namespace: Some(""),
        },
        XmlName {
            local: "root",
            prefix: None,
            namespace: Some("urn:\0"),
        },
        XmlName {
            local: "root",
            prefix: Some("xmlns"),
            namespace: Some("urn:r"),
        },
        XmlName {
            local: "root",
            prefix: Some("xml"),
            namespace: Some("urn:r"),
        },
        XmlName {
            local: "root",
            prefix: None,
            namespace: Some("http://www.w3.org/XML/1998/namespace"),
        },
        XmlName {
            local: "root",
            prefix: None,
            namespace: Some("http://www.w3.org/2000/xmlns/"),
        },
        XmlName {
            local: "root",
            prefix: Some("p"),
            namespace: Some("urn:root"),
        },
    ] {
        let limits = Limits::default();
        value.to_xml_element_string(name).unwrap_err();
        value
            .to_xml_element_string_with_limits(name, limits)
            .unwrap_err();
        value
            .write_xml_element(name, &mut String::new())
            .unwrap_err();
        value
            .write_xml_element_with_limits(name, &mut String::new(), limits)
            .unwrap_err();
        serialization::ToXmlEvents::to_bytes(&value, name).unwrap_err();
        let mut encoder = value.encoder_with_limits(name, limits);
        assert!(encoder.next_event().unwrap().is_some());
        encoder.next_event().unwrap_err();
    }
}

#[test]
fn valid_runtime_names_keep_default_and_prefixed_round_trips() {
    let value = record();
    for name in [
        XmlName::new("root"),
        XmlName {
            local: "root",
            prefix: None,
            namespace: Some("urn:root"),
        },
        XmlName {
            local: "root",
            prefix: Some("r"),
            namespace: Some("urn:root"),
        },
        XmlName {
            local: "root",
            prefix: Some("p"),
            namespace: Some("urn:attribute"),
        },
    ] {
        for xml in [
            value.to_xml_element_string(name).unwrap(),
            value
                .to_xml_element_string_with_limits(name, Limits::default())
                .unwrap(),
        ] {
            assert_eq!(xml.matches("xmlns:p=").count(), 1);
            assert_eq!(Record::from_xml(&xml).unwrap(), value);
        }
        let bytes = serialization::ToXmlEvents::to_bytes(&value, name).unwrap();
        assert_eq!(
            Record::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
            value
        );
    }
}

#[test]
fn container_overrides_are_resolved_before_name_validation() {
    #[derive(ToXmlElement, ToXmlEvents)]
    #[xml(rename = "root", namespace = "urn:attribute", prefix = "p")]
    struct Overridden {
        #[xml(attribute, namespace = "urn:attribute", prefix = "p")]
        id: u32,
    }
    let value = Overridden { id: 7 };
    let supplied = XmlName {
        local: "bad name",
        namespace: Some(""),
        prefix: Some("bad prefix"),
    };
    let xml = value.to_xml_element_string(supplied).unwrap();
    assert_eq!(
        xml,
        value
            .to_xml_element_string_with_limits(supplied, Limits::default())
            .unwrap()
    );
    assert_eq!(xml.matches("xmlns:p=").count(), 1);
    assert!(value.encoder(supplied).next_event().unwrap().is_some());
}

#[test]
fn normative_non_ascii_derive_names_parse_through_the_reader() {
    #[derive(Debug, PartialEq, ToXmlElement, FromXmlElement, ToXmlEvents)]
    #[xml(rename = "名\u{300}", namespace = "urn:names", prefix = "é")]
    struct Unicode {
        #[xml(attribute, rename = "é\u{B7}", namespace = "urn:names", prefix = "é")]
        id: u32,
        #[xml(rename = "\u{10000}\u{EFFFF}\u{203F}")]
        value: u32,
    }
    let value = Unicode { id: 7, value: 9 };
    let xml = value.to_xml_element_string(XmlName::new("unused")).unwrap();
    assert_eq!(Unicode::from_xml(&xml).unwrap(), value);
    let bytes = serialization::ToXmlEvents::to_bytes(&value, XmlName::new("unused")).unwrap();
    assert_eq!(
        Unicode::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
        value
    );
}

#[test]
fn namespaced_scalar_fields_agree_across_string_event_and_dom_writers() {
    #[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, ToXmlEvents)]
    struct Namespaced {
        #[xml(attribute, namespace = "urn:a", prefix = "a")]
        id: u32,
        #[xml(namespace = "urn:f", prefix = "f")]
        prefixed: u32,
        #[xml(namespace = "urn:g")]
        generated: String,
        #[xml(
            attribute,
            namespace = "http://www.w3.org/XML/1998/namespace",
            prefix = "xml"
        )]
        lang: String,
    }
    let value = Namespaced {
        id: 7,
        prefixed: 9,
        generated: "text".into(),
        lang: "en".into(),
    };
    let root = XmlName::new("root");
    let string = value.to_xml_element_string(root).unwrap();
    let events = serialization::ToXmlEvents::to_bytes(&value, root).unwrap();
    let events = str::from_utf8(&events).unwrap();
    let document = value.to_xml_document(root).unwrap();
    assert_eq!(
        events.strip_prefix(r#"<?xml version="1.0"?>"#),
        Some(&*string)
    );
    assert_eq!(Namespaced::from_xml(&string).unwrap(), value);
    assert_eq!(Namespaced::from_xml(events).unwrap(), value);
    assert_eq!(
        Namespaced::from_xml_element(document.document_element().unwrap()).unwrap(),
        value
    );
}

#[test]
fn derive_rejects_namespace_uris_with_illegal_xml_1_0_characters() {
    for src in [
        "#[xml(namespace = \"urn:bad\\u{0000}\")] struct Bad { value: u32 }",
        "struct Bad { #[xml(namespace = \"urn:bad\\u{000B}\", prefix = \"p\")] value: u32 }",
    ] {
        let tokens: TokenStream = src.parse().unwrap();
        for expand in [
            exemel_derive_impl::expand_derive_from_xml_element,
            exemel_derive_impl::expand_derive_from_xml_events,
            exemel_derive_impl::expand_derive_to_xml_element,
            exemel_derive_impl::expand_derive_to_xml_events,
        ] {
            let expanded = expand(tokens.clone()).to_string();
            assert!(
                expanded.contains("compile_error") && expanded.contains("legal XML 1.0 characters"),
                "expected compile_error for {src}, got: {expanded}"
            );
        }
    }
}
#[test]
fn derive_rejects_reserved_xmlns_attributes_and_discriminators() {
    for src in [
        "struct Bad { #[xml(attribute)] xmlns: String }",
        "struct Bad { #[xml(attribute, rename = \"xmlns\")] value: String }",
        "#[xml(tag = \"xmlns\")] enum Bad { A }",
        "#[xml(tag = \"xmlns\", content = \"value\")] enum Bad { A(u32) }",
    ] {
        let tokens: TokenStream = src.parse().unwrap();
        for expand in [
            exemel_derive_impl::expand_derive_from_xml_element,
            exemel_derive_impl::expand_derive_from_xml_events,
            exemel_derive_impl::expand_derive_to_xml_element,
            exemel_derive_impl::expand_derive_to_xml_events,
        ] {
            let expanded = expand(tokens.clone()).to_string();
            assert!(
                expanded.contains("compile_error")
                    && expanded.contains("reserved for namespace declarations"),
                "{src}: {expanded}"
            );
        }
    }
}

#[test]
fn captured_xmlns_attributes_cannot_change_child_namespaces() {
    use exemel::serialization::{OwnedName, UnknownAttributes};
    #[derive(ToXmlElement, ToXmlEvents)]
    #[xml(rename = "outer", namespace = "urn:outer", prefix = "p")]
    struct Capture {
        #[xml(catch_all = "attributes")]
        extra: UnknownAttributes,
        value: String,
    }
    let value = Capture {
        extra: UnknownAttributes(vec![(
            OwnedName::new(XmlName::new("xmlns")),
            "urn:attacker".into(),
        )]),
        value: "text".into(),
    };
    value
        .to_xml_element_string(XmlName::new("unused"))
        .unwrap_err();
    value.to_xml_document(XmlName::new("unused")).unwrap_err();
    let mut document = Document::new().unwrap();
    value
        .append_xml_element(&mut document.root_mut().into_node(), XmlName::new("unused"))
        .unwrap_err();
    serialization::ToXmlEvents::to_bytes(&value, XmlName::new("unused")).unwrap_err();
}

#[test]
fn xmlns_element_names_and_prefixed_attribute_local_names_remain_legal() {
    #[derive(ToXmlElement, FromXmlElement, ToXmlEvents, Debug, PartialEq)]
    #[xml(rename = "xmlns")]
    struct Legal {
        #[xml(attribute, namespace = "urn:attributes")]
        xmlns: String,
        #[xml(rename = "xmlns")]
        value: String,
    }
    let value = Legal {
        xmlns: "a".into(),
        value: "b".into(),
    };
    let xml = value.to_xml_element_string(XmlName::new("unused")).unwrap();
    assert_eq!(Legal::from_xml(&xml).unwrap(), value);
    let bytes = serialization::ToXmlEvents::to_bytes(&value, XmlName::new("unused")).unwrap();
    assert_eq!(
        Legal::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
        value
    );
}
