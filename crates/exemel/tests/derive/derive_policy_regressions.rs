#![expect(clippy::unwrap_used, reason = "derive policy regressions")]

use core::num::ParseIntError;
use exemel::serialization::{
    self, Error, FromXmlElement as _, FromXmlElementBorrowed as _, FromXmlEvents as _,
    FromXmlEventsBorrowed as _, Limits, ToXmlElement as _, ToXmlEvents as _,
};

use exemel::dom::Document;
use exemel::model::XmlName;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{
    FromXmlElement, FromXmlElementBorrowed, FromXmlEvents, FromXmlEventsBorrowed, ToXmlElement,
    ToXmlEvents,
};

#[derive(Debug, Default, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(default)]
struct Defaults<T> {
    #[xml(default)]
    value: T,
}

#[derive(Debug, Default, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(default, bound(read = "T: exemel::serialization::FromXmlValue"))]
struct ExplicitBounds<T> {
    #[xml(default)]
    value: T,
}

#[test]
fn generic_container_and_field_defaults_keep_their_bounds() {
    assert_eq!(Defaults::<u32>::from_xml("<root/>").unwrap().value, 0);
    assert_eq!(
        <Defaults<u32> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str("<root/>")
        )
        .unwrap()
        .value,
        0
    );
    assert_eq!(ExplicitBounds::<u32>::from_xml("<root/>").unwrap().value, 0);
    assert_eq!(
        <ExplicitBounds<u32> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str("<root/>")
        )
        .unwrap()
        .value,
        0
    );
}

#[derive(Debug, PartialEq)]
struct Code(u32);

fn read_code(text: &str) -> Result<Code, ParseIntError> {
    text.parse().map(Code)
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct BorrowedHooks {
    #[xml(read_with = "read_code")]
    required: Code,
    #[xml(read_with = "read_code")]
    optional: Option<Code>,
    #[xml(read_with = "read_code")]
    repeated: Vec<Code>,
    #[xml(attribute, read_with = "read_code")]
    attribute: Code,
    #[xml(attribute, read_with = "read_code")]
    optional_attribute: Option<Code>,
    #[xml(text, read_with = "read_code")]
    text: Code,
}

fn events(xml: &str) -> Result<BorrowedHooks, Error> {
    let limits = Limits::default();
    let mut decoder = BorrowedHooks::borrowed_decoder(limits);
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        if decoder.push(&event.unwrap()).is_err() {
            break;
        }
    }
    decoder.finish()
}

#[test]
fn borrowed_scalar_hooks_cover_every_supported_field_shape() {
    let xml = "<root attribute='4' optional_attribute='5'>6<required>1</required><optional>2</optional><repeated>3</repeated></root>";
    let expected = BorrowedHooks {
        required: Code(1),
        optional: Some(Code(2)),
        repeated: vec![Code(3)],
        attribute: Code(4),
        optional_attribute: Some(Code(5)),
        text: Code(6),
    };
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(
        BorrowedHooks::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap(),
        expected
    );
    assert_eq!(events(xml).unwrap(), expected);
    for (before, after) in [
        ("<required>1", "<required>bad"),
        ("<optional>2", "<optional>bad"),
        ("<repeated>3", "<repeated>bad"),
        ("attribute='4'", "attribute='bad'"),
        ("optional_attribute='5'", "optional_attribute='bad'"),
        (">6<required>", ">bad<required>"),
    ] {
        let xml = xml.replace(before, after);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for error in [
            BorrowedHooks::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap_err(),
            events(&xml).unwrap_err(),
        ] {
            assert!(
                matches!(error.cause(), Error::Custom(hook) if hook.is::<ParseIntError>()),
                "{error}"
            );
        }
    }
}

mod external {
    #[derive(Debug, PartialEq)]
    pub(super) struct Pair {
        first: u32,
        second: u32,
    }

    impl Pair {
        pub(super) fn first(&self) -> &u32 {
            &self.first
        }
        pub(super) fn second(&self) -> &u32 {
            &self.second
        }
        pub(super) fn new(first: u32, second: u32) -> Self {
            Self { first, second }
        }
    }
}

#[derive(FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(remote = "external::Pair")]
struct PairSchema {
    #[xml(attribute, getter = "external::Pair::first")]
    first: u32,
    #[xml(attribute, getter = "external::Pair::second")]
    second: u32,
}

impl From<PairSchema> for external::Pair {
    fn from(value: PairSchema) -> Self {
        Self::new(value.first, value.second)
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Envelope {
    #[xml(adapter = "PairSchema")]
    value: external::Pair,
}

#[test]
fn remote_getters_do_not_shadow_the_receiver() {
    let value = Envelope {
        value: external::Pair::new(1, 2),
    };
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(Envelope::from_xml(&xml).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        Envelope::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = value.encoder(XmlName::new("root"));
    let mut decoder = Envelope::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
}
