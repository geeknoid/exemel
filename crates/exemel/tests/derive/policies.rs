#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "mapping policy assertions"
)]

use core::num::ParseIntError;
use exemel::model::XmlName;
use exemel::serialization::Error;
use exemel::serialization::{self, FromXmlElement as _, ToXmlElement as _};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

fn seven() -> u32 {
    7
}
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "conditional skip hook signature"
)]
fn zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename_all = "kebab-case")]
struct Policies<T> {
    #[xml(default = "seven", alias = "old")]
    item_count: u32,
    #[xml(default, skip_if = "zero")]
    empty_count: u32,
    #[xml(skip)]
    ignored: T,
}

#[derive(Debug, Default, PartialEq)]
struct NotMapped;

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Composite<T, const N: usize> {
    values: [T; N],
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum SkippedPayload {
    Value(u32),
    #[xml(skip)]
    Hidden(NotMapped),
}

#[test]
fn generic_array_bounds_and_skipped_variants_follow_actual_use() {
    let value = Composite { values: [1_u32, 2] };
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(Composite::<u32, 2>::from_xml(&xml).unwrap(), value);
    assert_eq!(
        <Composite<u32, 2> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(&xml)
        )
        .unwrap(),
        value
    );
    let hidden = SkippedPayload::Hidden(NotMapped);
    let expected = hidden
        .to_xml_element_string(XmlName::new("root"))
        .unwrap_err();
    let mut encoder = serialization::ToXmlEvents::encoder(&hidden, XmlName::new("root"));
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break None,
            Err(error) => break Some(error),
        }
    };
    let error = error.expect("a skipped variant must fail rather than emit an empty event stream");
    assert_eq!(error.category(), expected.category());
    assert_eq!(error.to_string(), expected.to_string());
    assert!(SkippedPayload::from_xml("<root><Hidden/></root>").is_err());
    assert!(
        <SkippedPayload as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str("<root><Hidden/></root>")
        )
        .is_err()
    );
}

#[derive(Debug, PartialEq)]
struct Code(u32);

mod code {
    use super::Code;
    use core::convert::Infallible;
    use core::num::ParseIntError;
    pub(super) fn read(text: &str) -> Result<Code, ParseIntError> {
        text.parse().map(Code)
    }
    #[expect(clippy::unnecessary_wraps, reason = "fallible scalar hook signature")]
    pub(super) fn write(value: &Code) -> Result<u32, Infallible> {
        Ok(value.0)
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Hooked {
    #[xml(with = "code")]
    value: Code,
    #[xml(attribute, with = "code")]
    attribute: Code,
}

#[test]
fn scalar_hooks_preserve_errors_and_use_no_value_trait_bounds() {
    let xml = "<root attribute=\"1\"><value>2</value></root>";
    let value = Hooked {
        value: Code(2),
        attribute: Code(1),
    };
    assert_eq!(Hooked::from_xml(xml).unwrap(), value);
    assert_eq!(
        <Hooked as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            xml
        ))
        .unwrap(),
        value
    );
    assert_eq!(
        value.to_xml_element_string(XmlName::new("root")).unwrap(),
        xml
    );
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        Hooked::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = serialization::ToXmlEvents::encoder(&value, XmlName::new("root"));
    let mut decoder = <Hooked as exemel::serialization::FromXmlEvents>::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
    let xml = "<root attribute=\"1\"><value>bad</value></root>";
    for error in [
        Hooked::from_xml(xml).unwrap_err(),
        <Hooked as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            xml,
        ))
        .unwrap_err(),
    ] {
        assert!(matches!(error.cause(), Error::Custom(_)));
        assert!(matches!(
            error.cause(),
            Error::Custom(source) if source.is::<ParseIntError>()
        ));
    }
}

#[test]
fn defaults_aliases_and_skips_do_not_require_mapping_bounds() {
    let xml = "<root><old>5</old></root>";
    let value = Policies::<NotMapped> {
        item_count: 5,
        empty_count: 0,
        ignored: NotMapped,
    };
    assert_eq!(Policies::<NotMapped>::from_xml(xml).unwrap(), value);
    assert_eq!(
        <Policies<NotMapped> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(xml)
        )
        .unwrap(),
        value
    );
    assert_eq!(
        value.to_xml_element_string(XmlName::new("root")).unwrap(),
        "<root><item-count>5</item-count></root>"
    );
    let mut encoder = serialization::ToXmlEvents::encoder(&value, XmlName::new("root"));
    let mut decoder = <Policies<NotMapped> as exemel::serialization::FromXmlEvents>::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
    assert_eq!(
        Policies::<NotMapped>::from_xml("<root/>")
            .unwrap()
            .item_count,
        7
    );
    for xml in [
        "<root><old>bad</old></root>",
        "<root><old>1</old><item-count>2</item-count></root>",
        "<root old=\"1\"><item-count>2</item-count></root>",
    ] {
        assert!(Policies::<NotMapped>::from_xml(xml).is_err());
        assert!(
            <Policies<NotMapped> as serialization::FromXmlEvents>::from_events(
                &mut StringEventReader::from_str(xml)
            )
            .is_err()
        );
    }
}
