#![expect(clippy::unwrap_used, reason = "remote adapter integration")]
use exemel::model::XmlName;
use exemel::serialization::{self, FromXmlElement as _, ToXmlElement as _};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

mod external {
    #[derive(Debug, PartialEq)]
    pub(super) struct Value {
        pub(super) id: u32,
        text: String,
    }
    impl Value {
        pub(super) fn new(id: u32, text: String) -> Self {
            Self { id, text }
        }
        pub(super) fn text(&self) -> &String {
            &self.text
        }
    }
}

#[derive(FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(remote = "external::Value")]
struct ValueSchema {
    #[xml(attribute)]
    id: u32,
    #[xml(getter = "external::Value::text")]
    text: String,
}

impl From<ValueSchema> for external::Value {
    fn from(value: ValueSchema) -> Self {
        Self::new(value.id, value.text)
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Envelope {
    #[xml(adapter = "ValueSchema")]
    value: external::Value,
}

#[test]
fn remote_fields_use_borrowed_getters_without_orphan_implementations() {
    let value = Envelope {
        value: external::Value::new(4, String::from("hello")),
    };
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(Envelope::from_xml(&xml).unwrap(), value);
    assert_eq!(
        <Envelope as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            &xml
        ))
        .unwrap(),
        value
    );
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        Envelope::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = serialization::ToXmlEvents::encoder(&value, XmlName::new("root"));
    let mut decoder = <Envelope as exemel::serialization::FromXmlEvents>::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
}
