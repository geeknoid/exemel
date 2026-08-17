#![expect(clippy::unwrap_used, reason = "conversion contract assertions")]

use core::num::ParseIntError;
use exemel::serialization::{self, FromXmlElement as _};

use core::fmt;
use exemel::model::XmlName;
use exemel::serialization::Error;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(from = "String", into = "&str")]
struct Text(String);

impl From<String> for Text {
    fn from(value: String) -> Self {
        Self(value)
    }
}
impl<'a> From<&'a Text> for &'a str {
    fn from(value: &'a Text) -> Self {
        &value.0
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(from = "Option<u32>", into = "&Option<u32>")]
struct Maybe(Option<u32>);

impl From<Option<u32>> for Maybe {
    fn from(value: Option<u32>) -> Self {
        Self(value)
    }
}

impl<'a> From<&'a Maybe> for &'a Option<u32> {
    fn from(value: &'a Maybe) -> Self {
        &value.0
    }
}

#[test]
fn conversions_preserve_each_nested_option_layer_across_writers_and_readers() {
    type Value = Option<Maybe>;
    let name = XmlName::new("root");
    for value in [None, Some(Maybe(None)), Some(Maybe(Some(0)))] {
        let dom = serialization::ToXmlElement::to_xml_element_string(&value, name).unwrap();
        let events = serialization::ToXmlEvents::to_xml_string(&value, name).unwrap();
        for xml in [dom, events] {
            assert_eq!(xml.contains("<some"), value.is_some(), "{xml}");
            assert_eq!(
                xml.contains(":nil=\"true\""),
                value != Some(Maybe(Some(0))),
                "{xml}"
            );
            assert_eq!(Value::from_xml(&xml).unwrap(), value);
            assert_eq!(
                <Value as serialization::FromXmlEvents>::from_xml_str(&xml).unwrap(),
                value
            );
        }
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(try_from = "String", into = "u32")]
struct Number(u32);

impl TryFrom<String> for Number {
    type Error = ParseIntError;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse().map(Self)
    }
}
impl From<&Number> for u32 {
    fn from(value: &Number) -> Self {
        value.0
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Custom {
    #[xml(adapter = "adapter")]
    value: Text,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum CustomPayload {
    Named {
        #[xml(adapter = "adapter")]
        value: Text,
    },
    Many(Vec<Number>),
}

mod adapter {
    use super::Text;
    use exemel::dom::{ElementMut, ElementRef, Navigator, NodeMut};
    use exemel::model::XmlName;
    use exemel::serialization::{
        Context, ElementState, Error, EventSource, FromXmlElement as _, FromXmlEvents as _,
        ToXmlElement as _, ToXmlEvents as _,
    };
    pub(super) fn from_element<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Text, Error> {
        Text::from_xml_element_with_context(elem, context)
    }
    pub(super) fn element_state() -> impl ElementState<Text> {
        Text::element_state()
    }
    pub(super) fn append_element<'a>(
        value: &Text,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<ElementMut<'a>, Error> {
        value.append_xml_element_with_context(parent, name, context)
    }
    pub(super) fn write_element(
        value: &Text,
        name: XmlName<'_>,
        output: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        value.write_xml_element_with_context(name, output, context)
    }
    pub(super) fn element_source<'a>(value: &'a Text, name: XmlName<'a>) -> impl EventSource + 'a {
        value.element_source(name)
    }
}

fn check<T>(value: &T)
where
    T: fmt::Debug
        + PartialEq
        + serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents,
{
    let output = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(&T::from_xml(&output).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        &T::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    assert_eq!(
        &<T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            &output
        ))
        .unwrap(),
        value
    );
    let mut encoder = value.encoder(XmlName::new("root"));
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(&decoder.finish().unwrap(), value);
}

#[test]
fn borrowed_and_owned_conversions_and_incremental_adapters() {
    check(&Text("a&b".into()));
    check(&Number(42));
    check(&Custom {
        value: Text("x".into()),
    });
    check(&vec![Custom {
        value: Text("nested".into()),
    }]);
    check(&CustomPayload::Named {
        value: Text("adapted".into()),
    });
    check(&CustomPayload::Many(vec![Number(1), Number(2)]));
    check(&Result::<Text, Number>::Ok(Text("result".into())));
    for error in [
        Number::from_xml("<root>bad</root>").unwrap_err(),
        <Number as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            "<root>bad</root>",
        ))
        .unwrap_err(),
    ] {
        assert!(matches!(
            error.cause(),
            Error::Custom(source) if source.is::<ParseIntError>()
        ));
    }
}
