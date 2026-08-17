//! Optional element mappings retain absence, empty values, and explicit nil.

#![expect(
    clippy::unwrap_used,
    clippy::option_option,
    reason = "optional mapping integration assertions"
)]

use core::fmt::Debug;

use exemel::model::XmlName;
use exemel::serialization::{
    self, Error, FromXmlElement as _, Limit, Limits, PathSegment, ToXmlElement as _,
};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use std::str;

const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

mod alloc_only {
    #![no_implicit_prelude]

    extern crate alloc;

    use ::core::prelude::rust_2024::*;

    #[derive(
        ::exemel_derive::FromXmlElement,
        ::exemel_derive::FromXmlEvents,
        ::exemel_derive::ToXmlElement,
        ::exemel_derive::ToXmlEvents,
    )]
    pub(super) struct Optional {
        pub(super) value: ::core::option::Option<alloc::string::String>,
    }

    #[derive(
        ::exemel_derive::FromXmlElement,
        ::exemel_derive::FromXmlEvents,
        ::exemel_derive::ToXmlElement,
        ::exemel_derive::ToXmlEvents,
    )]
    pub(super) struct Newtype(pub(super) ::core::option::Option<alloc::string::String>);
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Optional {
    value: Option<String>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Required {
    value: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Payload {
    #[xml(attribute)]
    id: u32,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Nested {
    value: Option<Payload>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Newtype<T>(T);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(transparent)]
struct Transparent<T> {
    value: T,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Layers {
    direct: Option<Option<String>>,
    newtype: Option<Newtype<Option<String>>>,
    transparent: Option<Transparent<Option<String>>>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Generic<T> {
    value: Option<T>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct GenericNested<T> {
    #[xml(nested)]
    value: Option<T>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct GenericLayers<T> {
    value: Option<Option<T>>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct RepeatedOptions<T> {
    value: Vec<Option<T>>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Attributes {
    #[xml(attribute)]
    value: Option<String>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Repeated {
    value: Vec<String>,
}

fn events<T: serialization::FromXmlEvents>(xml: &str) -> Result<T, Error> {
    <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
}

fn assert_decodes<T>(xml: &str, expected: &T)
where
    T: serialization::FromXmlElement + serialization::FromXmlEvents + Debug + PartialEq,
{
    assert_eq!(&T::from_xml(xml).unwrap(), expected, "{xml}");
    assert_eq!(&events::<T>(xml).unwrap(), expected, "{xml}");
}

fn round_trip<T>(value: &T)
where
    T: serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents
        + Debug
        + PartialEq,
{
    assert_decodes(
        &value.to_xml_element_string(XmlName::new("root")).unwrap(),
        value,
    );
    let document = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        &T::from_xml_element(document.document_element().unwrap()).unwrap(),
        value
    );
    let mut writer = Vec::new();
    serialization::ToXmlEvents::to_writer(value, XmlName::new("root"), &mut writer).unwrap();
    let streamed = String::from_utf8(writer).unwrap();
    assert_decodes(&streamed, value);
    let direct_string =
        serialization::ToXmlEvents::to_xml_string(value, XmlName::new("root")).unwrap();
    assert_eq!(direct_string, streamed);
    assert_decodes(&direct_string, value);
    let direct_bytes = serialization::ToXmlEvents::to_bytes(value, XmlName::new("root")).unwrap();
    assert_eq!(direct_bytes, streamed.as_bytes());
    assert_decodes(str::from_utf8(&direct_bytes).unwrap(), value);
}

#[test]
fn absent_optional_fields_stay_omitted_and_empty_strings_stay_present() {
    for value in [None, Some(String::new()), Some(String::from("<&>"))] {
        round_trip(&Optional { value });
    }
    let absent = Optional { value: None }
        .to_xml_element_string(XmlName::new("root"))
        .unwrap();
    assert!(!absent.contains("value") && !absent.contains("nil"));
    assert_decodes(
        "<root><value/></root>",
        &Optional {
            value: Some(String::new()),
        },
    );
    assert_decodes("<root/>", &Optional { value: None });
    assert_decodes(
        "<root value=''/>",
        &Optional {
            value: Some(String::new()),
        },
    );
    round_trip(&Attributes { value: None });
    round_trip(&Attributes {
        value: Some(String::new()),
    });
}

#[test]
fn generated_options_need_only_core_and_alloc_paths() {
    let xml = format!("<root xmlns:n='{XSI}'><value n:nil='true'/></root>");
    assert!(
        alloc_only::Optional::from_xml(&xml)
            .unwrap()
            .value
            .is_none()
    );
    assert!(
        events::<alloc_only::Optional>(&xml)
            .unwrap()
            .value
            .is_none()
    );
    let xml = alloc_only::Newtype(None)
        .to_xml_element_string(XmlName::new("root"))
        .unwrap();
    assert!(alloc_only::Newtype::from_xml(&xml).unwrap().0.is_none());
    assert!(events::<alloc_only::Newtype>(&xml).unwrap().0.is_none());
}

#[test]
fn optional_scalar_and_nested_fields_decode_nil_by_expanded_name() {
    for lexical in ["true", "1"] {
        for content in ["", "<!-- ignored --><?ignored value?>"] {
            let xml =
                format!("<root xmlns:n='{XSI}'><value n:nil='{lexical}'>{content}</value></root>");
            assert_decodes(&xml, &Optional { value: None });
            assert_decodes(&xml, &Nested { value: None });
            assert_decodes(&xml, &Generic::<u32> { value: None });
            assert_decodes(&xml, &GenericNested::<Payload> { value: None });
        }
    }
    assert_decodes(
        "<root><value xmlns:n='urn:not-xsi' n:nil='true'/></root>",
        &Optional {
            value: Some(String::new()),
        },
    );
    assert_decodes(
        "<root><value nil='true'/></root>",
        &Optional {
            value: Some(String::new()),
        },
    );
}

#[test]
fn false_nil_is_recognized_metadata_even_under_deny_unknown() {
    for lexical in ["false", "0"] {
        assert_decodes(
            &format!("<root xmlns:n='{XSI}' n:nil='{lexical}'><value n:nil='{lexical}'/></root>"),
            &Required {
                value: String::new(),
            },
        );
        assert_decodes(
            &format!("<root xmlns:n='{XSI}'><value n:nil='{lexical}' id='4'/></root>"),
            &Nested {
                value: Some(Payload { id: 4 }),
            },
        );
    }
    let wrong_namespace = "<root xmlns:xsi='urn:not-xsi' xsi:nil='false'><value/></root>";
    for error in [
        Required::from_xml(wrong_namespace).unwrap_err(),
        events::<Required>(wrong_namespace).unwrap_err(),
    ] {
        assert!(matches!(error.cause(), Error::UnknownField(_)));
    }
}

#[test]
fn nil_children_and_attribute_fallbacks_count_as_duplicates() {
    for xml in [
        format!("<root xmlns:n='{XSI}' value='fallback'><value n:nil='true'/></root>"),
        String::from("<root value='fallback'><value/></root>"),
    ] {
        for error in [
            Optional::from_xml(&xml).unwrap_err(),
            events::<Optional>(&xml).unwrap_err(),
        ] {
            assert!(matches!(error.cause(), Error::DuplicateField(name) if name == "value"));
        }
    }
    for children in [
        "<value n:nil='true'/><value/>",
        "<value/><value n:nil='true'/>",
        "<value n:nil='1'/><value n:nil='true'/>",
    ] {
        let xml = format!("<root xmlns:n='{XSI}'>{children}</root>");
        for error in [
            Optional::from_xml(&xml).unwrap_err(),
            events::<Optional>(&xml).unwrap_err(),
        ] {
            assert!(matches!(error.cause(), Error::DuplicateField(name) if name == "value"));
            assert_eq!(
                error.path().collect::<Vec<_>>(),
                vec![&PathSegment::Field("value".into())]
            );
        }
        let nested = format!("<root xmlns:n='{XSI}'><value n:nil='true'/><value id='1'/></root>");
        for error in [
            Nested::from_xml(&nested).unwrap_err(),
            events::<Nested>(&nested).unwrap_err(),
        ] {
            assert!(matches!(error.cause(), Error::DuplicateField(name) if name == "value"));
        }
    }
}

#[test]
fn nil_rejects_value_content_and_invalid_lexical_forms() {
    for content in ["x", " ", "<![CDATA[x]]>", "<child/>"] {
        let xml = format!("<root xmlns:n='{XSI}'><value n:nil='true'>{content}</value></root>");
        for error in [
            Optional::from_xml(&xml).unwrap_err(),
            events::<Optional>(&xml).unwrap_err(),
            Nested::from_xml(&xml).unwrap_err(),
            events::<Nested>(&xml).unwrap_err(),
        ] {
            assert_eq!(
                error.path().next(),
                Some(&PathSegment::Field("value".into()))
            );
        }
    }
    for lexical in ["", "yes", "TRUE", "2"] {
        let xml = format!("<root xmlns:n='{XSI}'><value n:nil='{lexical}'/></root>");
        for error in [
            Optional::from_xml(&xml).unwrap_err(),
            events::<Optional>(&xml).unwrap_err(),
            Required::from_xml(&xml).unwrap_err(),
            events::<Required>(&xml).unwrap_err(),
            Nested::from_xml(&xml).unwrap_err(),
            events::<Nested>(&xml).unwrap_err(),
        ] {
            assert!(matches!(error.cause(), Error::InvalidValue { field, .. } if field == "nil"));
            assert_eq!(
                error.path().next(),
                Some(&PathSegment::Field("value".into()))
            );
        }
    }
}

#[test]
fn required_scalar_named_and_repeated_values_reject_nil_with_paths() {
    let child = format!("<root xmlns:n='{XSI}'><value n:nil='true'/></root>");
    for error in [
        Required::from_xml(&child).unwrap_err(),
        events::<Required>(&child).unwrap_err(),
    ] {
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            vec![&PathSegment::Field("value".into())]
        );
    }
    for error in [
        Repeated::from_xml(&child).unwrap_err(),
        events::<Repeated>(&child).unwrap_err(),
    ] {
        assert_eq!(
            error.path().collect::<Vec<_>>(),
            vec![&PathSegment::Field("value".into()), &PathSegment::Index(0)]
        );
    }
    let root = format!("<root xmlns:n='{XSI}' n:nil='true'/>");
    for error in [
        Optional::from_xml(&root).unwrap_err(),
        events::<Optional>(&root).unwrap_err(),
    ] {
        assert!(matches!(error.cause(), Error::Mapping(_)));
    }
}

#[test]
fn nil_metadata_and_present_nil_elements_obey_limits() {
    let child = format!("<root xmlns:n='{XSI}'><value n:nil='true'/></root>");
    for (limits, expected) in [
        (Limits::default().with_depth(1), Limit::Depth),
        (Limits::default().with_scalar_bytes(3), Limit::ScalarBytes),
    ] {
        for error in [
            Optional::from_xml_with_limits(&child, limits).unwrap_err(),
            <Optional as serialization::FromXmlEvents>::from_events_with_limits(
                &mut StringEventReader::from_str(&child),
                limits,
            )
            .unwrap_err(),
        ] {
            assert!(
                matches!(error.cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
            );
        }
    }
    let limits = Limits::default().with_depth(2).with_scalar_bytes(4);
    assert_eq!(
        Optional::from_xml_with_limits(&child, limits).unwrap(),
        Optional { value: None },
    );
    assert_eq!(
        <Optional as serialization::FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(&child),
            limits
        )
        .unwrap(),
        Optional { value: None },
    );
    let root = format!("<root xmlns:n='{XSI}' n:nil='false'/>");
    for error in [
        Optional::from_xml_with_limits(&root, limits).unwrap_err(),
        <Optional as serialization::FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(&root),
            limits,
        )
        .unwrap_err(),
    ] {
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                ..
            }
        ));
    }
}

#[test]
fn nested_option_layers_and_transparent_wrappers_preserve_every_state() {
    for value in [
        None,
        Some(None),
        Some(Some(String::new())),
        Some(Some("value".into())),
    ] {
        round_trip(&Layers {
            direct: value.clone(),
            newtype: value.clone().map(Newtype),
            transparent: value.map(|value| Transparent { value }),
        });
    }
    round_trip(&Newtype(None::<String>));
    round_trip(&Transparent {
        value: None::<String>,
    });
    round_trip(&Generic {
        value: Some(12_u32),
    });
    round_trip(&GenericNested {
        value: Some(Payload { id: 12 }),
    });
    round_trip(&GenericLayers::<u32> { value: Some(None) });
    round_trip(&GenericLayers::<u32> {
        value: Some(Some(5)),
    });
    round_trip(&RepeatedOptions::<u32> {
        value: vec![None, Some(5), None],
    });
    let sample = Layers {
        direct: Some(None),
        newtype: None,
        transparent: None,
    };
    let xml = sample.to_xml_element_string(XmlName::new("root")).unwrap();
    assert!(xml.contains("<some") && xml.contains("nil="), "{xml}");
    let direct_xml =
        serialization::ToXmlEvents::to_xml_string(&sample, XmlName::new("root")).unwrap();
    assert!(
        direct_xml.contains("<some") && direct_xml.contains("nil="),
        "{direct_xml}"
    );
    let direct_bytes = serialization::ToXmlEvents::to_bytes(&sample, XmlName::new("root")).unwrap();
    assert_eq!(direct_bytes, direct_xml.as_bytes());
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
struct NonXsiNilAlias {
    #[xml(attribute, namespace = "urn:other", prefix = "p", alias = "nil")]
    flag: bool,
}

#[test]
fn alias_nil_in_non_xsi_namespace_still_compiles_and_maps() {
    assert_decodes(
        r#"<root xmlns:p="urn:other" p:nil="true"/>"#,
        &NonXsiNilAlias { flag: true },
    );
    assert_decodes(
        r#"<root xmlns:p="urn:other" p:flag="false"/>"#,
        &NonXsiNilAlias { flag: false },
    );
}
