#![expect(clippy::unwrap_used, reason = "scalar path regression tests")]

use exemel::serialization::{
    self, FromXmlElement as _, FromXmlElementBorrowed as _, FromXmlEventsBorrowed as _,
    FromXmlValue, Limits, ParseValueError, ToXmlElement as _, ToXmlValue,
};

use core::fmt;
use core::marker::PhantomData;
use exemel::model::XmlName;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{
    FromXmlElement, FromXmlElementBorrowed, FromXmlEvents, FromXmlEventsBorrowed, ToXmlElement,
    ToXmlEvents,
};
use std::str;

#[expect(
    unreachable_pub,
    reason = "derive overrides use these public facade exports"
)]
mod aliases {
    pub use exemel::{dom, model, serialization};
}

#[derive(Debug, PartialEq)]
struct Scalar(u32);

impl FromXmlValue for Scalar {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        u32::parse_xml_value(input).map(Self)
    }
}

impl ToXmlValue for Scalar {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        self.0
    }
}

#[derive(
    Debug,
    PartialEq,
    FromXmlElement,
    FromXmlElementBorrowed,
    FromXmlEvents,
    FromXmlEventsBorrowed,
    ToXmlElement,
    ToXmlEvents,
)]
#[xml(crate = "crate::scalar_paths::aliases")]
struct ViaFacade<T> {
    #[xml(attribute)]
    attribute: Option<T>,
    #[xml(text)]
    text: T,
    values: Vec<T>,
}

#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
#[xml(crate = "exemel")]
struct ViaSerialization<T> {
    value: T,
}

#[test]
fn custom_facades_resolve_scalar_traits_for_all_six_derives() {
    let value = ViaFacade {
        attribute: Some(Scalar(7)),
        text: Scalar(11),
        values: vec![Scalar(13), Scalar(17)],
    };
    let xml = "<root attribute=\"7\">11<values>13</values><values>17</values></root>";
    assert_eq!(
        value.to_xml_element_string(XmlName::new("root")).unwrap(),
        xml
    );
    assert_eq!(ViaFacade::<Scalar>::from_xml(xml).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        ViaFacade::<Scalar>::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    assert_eq!(
        ViaFacade::<Scalar>::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
        value
    );
    assert_eq!(
        serialization::ToXmlEvents::to_bytes(&value, XmlName::new("root")).unwrap(),
        format!("<?xml version=\"1.0\"?>{xml}").as_bytes()
    );
    let mut reader = StringEventReader::from_str(xml);
    assert_eq!(
        <ViaFacade<Scalar> as serialization::FromXmlEvents>::from_events(&mut reader).unwrap(),
        value
    );
    let limits = Limits::default();
    let mut decoder = ViaFacade::<Scalar>::borrowed_decoder(limits);
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        decoder.push(&event.unwrap()).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
}

#[test]
fn direct_serialization_override_uses_canonical_scalar_traits() {
    let value = ViaSerialization { value: Scalar(23) };
    let xml = "<root><value>23</value></root>";
    assert_eq!(
        serialization::ToXmlEvents::to_bytes(&value, XmlName::new("root")).unwrap(),
        format!("<?xml version=\"1.0\"?>{xml}").as_bytes()
    );
    let mut reader = StringEventReader::from_str(xml);
    assert_eq!(
        <ViaSerialization<Scalar> as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap(),
        value
    );
}

extern crate alloc;

mod shadowed {
    use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    pub(super) struct Option<T> {
        pub(super) inner: T,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    pub(super) struct Vec<T> {
        pub(super) item: T,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    pub(super) struct String {
        pub(super) text: ::alloc::string::String,
    }

    #[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
    pub(super) struct T {
        pub(super) code: u32,
    }
}

#[derive(Debug, PartialEq)]
struct NotXml;

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct UsesShadowedPaths<T> {
    opt: shadowed::Option<u32>,
    vec: shadowed::Vec<u32>,
    name: shadowed::String,
    other_t: shadowed::T,
    #[xml(skip)]
    marker: PhantomData<T>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct UsesStandardQualifiedPaths {
    #[xml(attribute)]
    attr: ::core::option::Option<::core::primitive::u32>,
    label: ::alloc::string::String,
    items: ::alloc::vec::Vec<::core::primitive::u32>,
}

#[test]
fn shadowed_non_standard_paths_are_not_misclassified_as_std_or_generics() {
    let value = UsesShadowedPaths::<NotXml> {
        opt: shadowed::Option { inner: 1 },
        vec: shadowed::Vec { item: 2 },
        name: shadowed::String {
            text: "hello".into(),
        },
        other_t: shadowed::T { code: 3 },
        marker: PhantomData,
    };
    let name = XmlName::new("root");
    let xml = value.to_xml_element_string(name).unwrap();
    assert_eq!(
        xml,
        "<root><opt><inner>1</inner></opt><vec><item>2</item></vec><name><text>hello</text></name><other_t><code>3</code></other_t></root>"
    );
    assert_eq!(UsesShadowedPaths::<NotXml>::from_xml(&xml).unwrap(), value);
    let mut reader = StringEventReader::from_str(&xml);
    assert_eq!(
        <UsesShadowedPaths<NotXml> as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap(),
        value
    );
    let bytes = serialization::ToXmlEvents::to_bytes(&value, name).unwrap();
    assert_eq!(
        UsesShadowedPaths::<NotXml>::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
        value
    );
}

#[test]
fn standard_qualified_paths_still_classify_as_option_vec_and_scalars() {
    let value = UsesStandardQualifiedPaths {
        attr: Some(9),
        label: "ok".into(),
        items: vec![1, 2],
    };
    let name = XmlName::new("root");
    let xml = value.to_xml_element_string(name).unwrap();
    assert_eq!(
        xml,
        "<root attr=\"9\"><label>ok</label><items>1</items><items>2</items></root>"
    );
    assert_eq!(UsesStandardQualifiedPaths::from_xml(&xml).unwrap(), value);
    let mut reader = StringEventReader::from_str(&xml);
    assert_eq!(
        <UsesStandardQualifiedPaths as serialization::FromXmlEvents>::from_events(&mut reader)
            .unwrap(),
        value
    );
    let bytes = serialization::ToXmlEvents::to_bytes(&value, name).unwrap();
    assert_eq!(
        UsesStandardQualifiedPaths::from_xml(str::from_utf8(&bytes).unwrap()).unwrap(),
        value
    );
}
