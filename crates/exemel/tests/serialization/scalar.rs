//! Scalar and unit values, custom lexical types, and value errors.
#![cfg(all(feature = "readwrite-dom", feature = "derive"))]
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use core::error::Error as _;

use exemel::serialization::{
    Error, FromXmlElement, FromXmlEvents, FromXmlValue, Limits, ParseValueError, Scalar,
    ToXmlElement, ToXmlValue,
};

use crate::support::{decode, round_trip};
use core::fmt;
#[cfg(feature = "std")]
use core::ptr;
use exemel::model::XmlName;
use exemel::serialization::EventSource;
use exemel::serialization::Limit;
use exemel::serialization::ToXmlEvents;
use exemel::serialization::derive_support::borrowed_events;

#[test]
fn built_in_scalars_and_unit_support_all_four_directions() {
    round_trip(&());
    round_trip(&true);
    round_trip(&false);
    round_trip(&'<');
    round_trip(&String::new());
    round_trip(&String::from("a & b\r\n"));
    round_trip(&i8::MIN);
    round_trip(&i16::MIN);
    round_trip(&i32::MIN);
    round_trip(&i64::MIN);
    round_trip(&i128::MIN);
    round_trip(&isize::MIN);
    round_trip(&u8::MAX);
    round_trip(&u16::MAX);
    round_trip(&u32::MAX);
    round_trip(&u64::MAX);
    round_trip(&u128::MAX);
    round_trip(&usize::MAX);
    round_trip(&1.25f32);
    round_trip(&f64::INFINITY);
    round_trip(&Box::new(String::from("boxed")));
}

#[test]
fn floating_point_values_accept_scientific_notation() {
    for (input, expected, expected_single) in [
        ("1e3", 1000.0_f64, 1000.0_f32),
        ("-2.5E-2", -0.025, -0.025),
        ("+1E+3", 1000.0, 1000.0),
    ] {
        assert_eq!(
            f64::parse_xml_value(input).unwrap().to_bits(),
            expected.to_bits(),
            "{input}"
        );
        assert_eq!(
            f32::parse_xml_value(input).unwrap().to_bits(),
            expected_single.to_bits(),
            "{input}"
        );
    }
    for input in ["1e", "1e3suffix", "1e--3"] {
        assert!(f64::parse_xml_value(input).unwrap_err().is_invalid_float());
        assert!(f32::parse_xml_value(input).unwrap_err().is_invalid_float());
    }
}

#[derive(Debug, PartialEq)]
struct Custom(u32);

struct OwnedScalarConversion;

impl ToXmlEvents for OwnedScalarConversion {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        use exemel::serialization::IntoXmlEvents;
        Scalar::new(Custom(42)).into_element_source(name)
    }
}

#[test]
fn converted_scalar_sources_own_the_temporary_converted_value() {
    let value: Scalar<Custom> = crate::support::event_value(&OwnedScalarConversion);
    assert_eq!(value.into_inner(), Custom(42));
    let error = crate::support::output_error(
        &OwnedScalarConversion,
        &Limits::default().with_scalar_bytes(1),
    );
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            maximum: 1
        }
    ));
}

impl FromXmlValue for Custom {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        u32::parse_xml_value(input).map(Self)
    }
}

impl ToXmlValue for Custom {
    fn xml_value(&self) -> impl fmt::Display + '_ {
        self.0
    }
}

#[derive(Debug)]
struct Domain;

impl FromXmlValue for Domain {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        if input == "approved" {
            Ok(Self)
        } else {
            Err(ParseValueError::custom("expected an approved domain value"))
        }
    }
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
struct DomainRecord {
    value: Scalar<Domain>,
}

#[test]
fn custom_scalar_failures_preserve_domain_message_field_and_source() {
    let expected = ParseValueError::custom("expected an approved domain value");
    let cloned = expected.clone();
    assert_eq!(expected, cloned);
    assert_ne!(expected, ParseValueError::custom("another domain"));
    assert!(!expected.is_invalid_bool());
    assert!(!expected.is_invalid_integer());
    assert!(!expected.is_invalid_float());
    assert!(!expected.is_invalid_character());
    assert!(expected.source().is_none());
    #[cfg(feature = "std")]
    assert!(ptr::eq(expected.backtrace(), cloned.backtrace()));

    for error in [
        Scalar::<Domain>::from_xml("<value>rejected</value>").unwrap_err(),
        decode::<Scalar<Domain>>("<value>rejected</value>", &Limits::default()).unwrap_err(),
        DomainRecord::from_xml("<record><value>rejected</value></record>").unwrap_err(),
        decode::<DomainRecord>(
            "<record><value>rejected</value></record>",
            &Limits::default(),
        )
        .unwrap_err(),
    ] {
        assert!(!error.to_string().contains("approved domain value"));
        let Error::InvalidValue { field, source } = error.cause() else {
            panic!("expected a contextual scalar failure");
        };
        assert_eq!(field, "value");
        assert_eq!(source, &expected);
        assert!(
            source
                .to_string()
                .contains("expected an approved domain value")
        );
        assert_eq!(
            error
                .cause()
                .source()
                .unwrap()
                .downcast_ref::<ParseValueError>(),
            Some(&expected),
        );
    }
    let record = DomainRecord::from_xml("<record><value>approved</value></record>").unwrap();
    assert!(matches!(record.value.into_inner(), Domain));
}

#[test]
fn explicit_scalar_adapter_preserves_custom_lexical_contracts() {
    round_trip(&Scalar::new(Custom(17)));
    assert_eq!(Scalar::new(Custom(9)).value(), &Custom(9));
    assert_eq!(Scalar::new(Custom(9)).into_inner(), Custom(9));
    for error in [
        Scalar::<Custom>::from_xml("<value>bad</value>").unwrap_err(),
        decode::<Scalar<Custom>>("<value>bad</value>", &Limits::default()).unwrap_err(),
    ] {
        assert!(
            matches!(error.cause(), Error::InvalidValue { source, .. } if source.is_invalid_integer())
        );
        assert!(error.cause().source().unwrap().is::<ParseValueError>());
    }
}

#[test]
fn unit_and_scalars_reject_non_value_content() {
    for xml in [
        "<v><nested/></v>",
        "<v xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:nil='true'/>",
    ] {
        assert!(matches!(
            String::from_xml(xml).unwrap_err(),
            Error::Mapping(_)
        ));
        assert!(matches!(
            decode::<String>(xml, &Limits::default()).unwrap_err(),
            Error::Mapping(_)
        ));
    }
}

#[test]
fn scalar_and_unit_states_ignore_misc_but_reject_reuse_after_completion() {
    use exemel::model::{EventKind, XmlEvent, XmlName};
    use exemel::serialization::{Context, ElementState};
    let mut context = Context::new(Limits::default());
    let mut scalar = u32::element_state();
    scalar
        .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    scalar
        .push_event(&XmlEvent::text("1"), &mut context)
        .unwrap();
    scalar
        .push_event(&XmlEvent::new(EventKind::Comment("split")), &mut context)
        .unwrap();
    scalar
        .push_event(
            &XmlEvent::new(EventKind::ProcessingInstruction {
                target: "run",
                data: "",
            }),
            &mut context,
        )
        .unwrap();
    scalar
        .push_event(&XmlEvent::text("2"), &mut context)
        .unwrap();
    assert_eq!(
        scalar
            .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(12)
    );
    assert!(
        scalar
            .push_event(&XmlEvent::text("late"), &mut context)
            .unwrap_err()
            .to_string()
            .contains("already complete")
    );
    let mut unit = <()>::element_state();
    unit.push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    for event in [
        XmlEvent::new(EventKind::Comment("ignored")),
        XmlEvent::new(EventKind::ProcessingInstruction {
            target: "run",
            data: "",
        }),
        XmlEvent::text(""),
        XmlEvent::new(EventKind::CData("")),
    ] {
        assert_eq!(unit.push_event(&event, &mut context).unwrap(), None);
    }
    assert_eq!(
        unit.push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
            .unwrap(),
        Some(())
    );
    assert!(!borrowed_events::nil(&XmlEvent::text("not a header")).unwrap());
}

#[test]
fn unit_rejects_text_attributes_children_and_invalid_output() {
    for xml in ["<v>text</v>", "<v attr='value'/>", "<v><nested/></v>"] {
        assert!(matches!(
            <()>::from_xml(xml).unwrap_err(),
            Error::Mapping(_)
        ));
        assert!(matches!(
            decode::<()>(xml, &Limits::default()).unwrap_err(),
            Error::Mapping(_)
        ));
    }
    assert!(matches!(
        "bad\0text"
            .to_xml_element_string(XmlName::new("v"))
            .unwrap_err(),
        Error::Mapping(_)
    ));
    assert!(matches!(
        "value"
            .to_xml_element_string(XmlName::new("bad:name"))
            .unwrap_err(),
        Error::Mapping(_)
    ));
}
