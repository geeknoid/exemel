//! Unit and transparent mappings across DOM and incremental events.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "derive shape integration tests"
)]

use core::cell::Cell;
use core::fmt::{self, Debug, Display};

use exemel::model::EventKind;
use exemel::model::XmlName;
use exemel::serialization::{
    self, Error, FromXmlElement as _, FromXmlEvents as _, Limit, Limits, PathSegment, Scalar,
    ToXmlElement as _, ToXmlEvents as _,
};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Unit;

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Newtype<T>(T);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(transparent)]
struct Transparent<T>
where
    T: Debug,
{
    value: T,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "Named", namespace = "urn:wrapper", prefix = "w")]
struct NamedRoot(u32);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "Done", namespace = "urn:unit", prefix = "u")]
struct NamedUnit;

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "Root")]
struct RenamedNamed {
    #[xml(text)]
    value: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "Root")]
struct RenamedNewtype(String);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(rename = "Strict", namespace = "urn:strict", prefix = "s")]
struct StrictNamespace {
    #[xml(text)]
    value: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Container {
    unit: Unit,
    number: Newtype<u32>,
    text: Transparent<String>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Payload {
    #[xml(attribute)]
    id: u32,
    label: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Boxed<T>(Box<T>);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Recursive(Box<Link>);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Link {
    value: u32,
    next: Option<Recursive>,
}

#[derive(ToXmlElement, ToXmlEvents)]
struct Borrowed<'__exemel_borrow>(&'__exemel_borrow str);

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct ConstValue<const N: usize> {
    value: u32,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct ConstWrapper<const N: usize>(ConstValue<N>);

struct Counted<'a>(&'a Cell<usize>);

impl Display for Counted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.set(self.0.get() + 1);
        f.write_str("x")
    }
}

impl serialization::ToXmlValue for Counted<'_> {
    fn xml_value(&self) -> impl Display + '_ {
        self
    }
}

#[derive(ToXmlEvents)]
struct AttributeProbe<'a> {
    #[xml(attribute)]
    value: Counted<'a>,
}

#[derive(ToXmlEvents)]
struct NestedProbe<T> {
    #[xml(nested)]
    child: T,
}

#[derive(ToXmlEvents)]
struct ScalarProbe<'a> {
    #[xml(scalar)]
    value: Counted<'a>,
}

struct SourceProbe<'a>(&'a Cell<usize>);

impl serialization::ToXmlEvents for SourceProbe<'_> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl serialization::EventSource + 'a {
        self.0.set(self.0.get() + 1);
        ().element_source(name)
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
struct Aggregate {
    value: String,
}

fn decode_events<T: serialization::FromXmlEvents>(xml: &str) -> Result<T, Error> {
    <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
}

fn encode_events<T: serialization::ToXmlEvents>(value: &T, root: &str) -> String {
    let mut writer = Vec::new();
    serialization::ToXmlEvents::to_writer(value, XmlName::new(root), &mut writer).unwrap();
    String::from_utf8(writer).unwrap()
}

fn round_trip<T>(value: &T)
where
    T: serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents
        + PartialEq
        + Debug,
{
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(&T::from_xml(&xml).unwrap(), value);
    assert_eq!(&decode_events::<T>(&xml).unwrap(), value);
    let document = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        &T::from_xml_element(document.document_element().unwrap()).unwrap(),
        value
    );
    let events = encode_events(value, "root");
    assert_eq!(&T::from_xml(&events).unwrap(), value);
    assert_eq!(&decode_events::<T>(&events).unwrap(), value);
}

#[test]
fn unit_structs_require_an_empty_present_element() {
    round_trip(&Unit);
    assert_eq!(
        Unit.to_xml_element_string(XmlName::new("unit")).unwrap(),
        "<unit/>"
    );
    assert_eq!(Unit::from_xml("<unit/>").unwrap(), Unit);
    assert_eq!(Unit::from_xml("<unit></unit>").unwrap(), Unit);
    assert_eq!(decode_events::<Unit>("<unit/>").unwrap(), Unit);
    for xml in [
        "",
        "<unit> </unit>",
        "<unit>x</unit>",
        "<unit a='1'/>",
        "<unit><x/></unit>",
    ] {
        assert!(Unit::from_xml(xml).is_err(), "{xml}");
        assert!(decode_events::<Unit>(xml).is_err(), "{xml}");
    }
    let xml = "<root><number>1</number><text>x</text></root>";
    assert!(
        matches!(Container::from_xml(xml).unwrap_err().cause(), Error::MissingField(name) if name == "unit")
    );
    assert!(
        matches!(decode_events::<Container>(xml).unwrap_err().cause(), Error::MissingField(name) if name == "unit")
    );
}

#[test]
fn newtypes_and_named_transparent_values_delegate_without_an_extra_element() {
    round_trip(&Newtype(42_u32));
    round_trip(&Transparent {
        value: String::from("<&>"),
    });
    round_trip(&Newtype(Scalar::new(27_u16)));
    round_trip(&Boxed(Box::new(7_u32)));
    round_trip(&ConstWrapper(ConstValue::<7> { value: 9 }));
    assert_eq!(
        Newtype(42_u32)
            .to_xml_element_string(XmlName::new("count"))
            .unwrap(),
        "<count>42</count>"
    );
    assert_eq!(
        Transparent {
            value: String::from("<&>")
        }
        .to_xml_element_string(XmlName::new("text"))
        .unwrap(),
        "<text>&lt;&amp;&gt;</text>"
    );
    let payload = Newtype(Payload {
        id: 3,
        label: String::from("a"),
    });
    round_trip(&payload);
    assert_eq!(
        payload.to_xml_element_string(XmlName::new("item")).unwrap(),
        "<item id=\"3\"><label>a</label></item>"
    );
    round_trip(&Container {
        unit: Unit,
        number: Newtype(2),
        text: Transparent {
            value: String::from("ok"),
        },
    });
}

#[test]
fn root_metadata_and_caller_selected_subtree_names_are_preserved() {
    round_trip(&NamedRoot(5));
    round_trip(&NamedUnit);
    let limits = Limits::default();
    assert_eq!(
        NamedRoot(5)
            .to_xml_element_string_with_limits(XmlName::new("ignored"), limits)
            .unwrap(),
        "<w:Named xmlns:w=\"urn:wrapper\">5</w:Named>"
    );
    assert_eq!(
        NamedUnit
            .to_xml_element_string_with_limits(XmlName::new("ignored"), limits)
            .unwrap(),
        "<u:Done xmlns:u=\"urn:unit\"/>"
    );
    assert!(matches!(
        NamedRoot::from_xml("<wrong>5</wrong>").unwrap_err().cause(),
        Error::Mapping(_)
    ));
    assert!(matches!(
        decode_events::<NamedRoot>("<wrong>5</wrong>")
            .unwrap_err()
            .cause(),
        Error::Mapping(_)
    ));
    let caller = XmlName {
        local: "Caller",
        namespace: Some("urn:caller"),
        prefix: Some("c"),
    };
    let mut output = String::new();
    NamedRoot(5).write_xml_element(caller, &mut output).unwrap();
    assert_eq!(output, "<c:Caller xmlns:c=\"urn:caller\">5</c:Caller>");
    let mut encoder = NamedRoot(5).element_encoder(caller);
    let frame = encoder.next_event().unwrap().unwrap();
    let EventKind::StartElement { name, .. } = frame.kind() else {
        panic!("start element");
    };
    assert_eq!(name.local, "Caller");
    assert_eq!(name.namespace, Some("urn:caller"));
}

#[test]
fn rename_only_roots_accept_the_callers_namespace_but_explicit_namespaces_stay_strict() {
    fn check<T>(value: &T)
    where
        T: serialization::ToXmlElement
            + serialization::FromXmlElement
            + serialization::ToXmlEvents
            + serialization::FromXmlEvents
            + Debug
            + PartialEq,
    {
        let caller = XmlName {
            local: "Root",
            namespace: Some("urn:caller"),
            prefix: Some("c"),
        };
        let mut xml = String::new();
        value.write_xml_element(caller, &mut xml).unwrap();
        assert_eq!(&T::from_xml(&xml).unwrap(), value);
        assert_eq!(
            &T::from_xml_with_limits(&xml, Limits::default()).unwrap(),
            value
        );
        assert_eq!(&decode_events::<T>(&xml).unwrap(), value);
        let mut encoder = value.encoder(XmlName {
            local: "ignored",
            ..caller
        });
        let mut decoder = T::decoder();
        while let Some(frame) = encoder.next_event().unwrap() {
            decoder.push(&frame).unwrap();
        }
        assert_eq!(&decoder.finish().unwrap(), value);
    }

    check(&RenamedNamed {
        value: String::from("text"),
    });
    check(&RenamedNewtype(String::from("text")));
    for xml in [
        "<Strict>text</Strict>",
        "<s:Strict xmlns:s=\"urn:wrong\">text</s:Strict>",
    ] {
        assert!(StrictNamespace::from_xml(xml).is_err(), "{xml}");
        assert!(decode_events::<StrictNamespace>(xml).is_err(), "{xml}");
    }
    for xml in [
        "<Named>5</Named>",
        "<w:Named xmlns:w=\"urn:wrong\">5</w:Named>",
    ] {
        assert!(NamedRoot::from_xml(xml).is_err(), "{xml}");
        assert!(decode_events::<NamedRoot>(xml).is_err(), "{xml}");
    }
}

#[test]
fn transparent_layers_share_limits_and_retain_error_paths() {
    let limits = Limits::default().with_depth(1).with_scalar_bytes(2);
    let value = Transparent {
        value: Newtype(12_u32),
    };
    assert_eq!(
        value
            .to_xml_element_string_with_limits(XmlName::new("n"), limits)
            .unwrap(),
        "<n>12</n>"
    );
    let parsed = Transparent::<Newtype<u32>>::from_xml_with_limits("<n>12</n>", limits).unwrap();
    assert_eq!(parsed, value);
    let error = Transparent::<Newtype<u32>>::from_xml("<n>bad</n>").unwrap_err();
    assert!(matches!(error.cause(), Error::InvalidValue { .. }));
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        vec![&PathSegment::Field("value".into()), &PathSegment::Index(0)]
    );
    let error = decode_events::<Transparent<Newtype<u32>>>("<n>bad</n>").unwrap_err();
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        vec![&PathSegment::Field("value".into()), &PathSegment::Index(0)]
    );
    let error = Newtype(String::from("long"))
        .to_xml_element_string_with_limits(XmlName::new("n"), limits)
        .unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
}

#[test]
fn borrowed_output_preserves_lifetimes_and_inner_content() {
    let text = String::from("borrowed & text");
    let value = Borrowed(&text);
    assert_eq!(
        value.to_xml_element_string(XmlName::new("text")).unwrap(),
        "<text>borrowed &amp; text</text>"
    );
    let xml = encode_events(&value, "text");
    assert_eq!(String::from_xml(&xml).unwrap(), text);
}

#[test]
fn boxed_recursive_wrappers_are_finite_in_all_four_directions() {
    let value = Recursive(Box::new(Link {
        value: 1,
        next: Some(Recursive(Box::new(Link {
            value: 2,
            next: None,
        }))),
    }));
    round_trip(&value);
    let limits = Limits::default().with_depth(1);
    assert!(matches!(
        value
            .to_xml_element_string_with_limits(XmlName::new("root"), limits)
            .unwrap_err()
            .cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
}

#[test]
fn unit_and_wrapper_events_decode_with_a_supplied_context() {
    let mut context = serialization::Context::new(Limits::default());
    let value = Newtype(8_u32);
    let mut encoder = value.element_encoder(XmlName::new("n"));
    let mut state = Newtype::<u32>::element_state();
    let mut result = None;
    while let Some(event) = encoder.next_event().unwrap() {
        if let Some(value) =
            serialization::ElementState::push_event(&mut state, &event, &mut context).unwrap()
        {
            result = Some(value);
        }
    }
    assert_eq!(result.as_ref(), Some(&value));
}

#[test]
fn event_depth_limits_precede_root_attribute_formatting_and_child_source_creation() {
    let formats = Cell::new(0);
    let value = AttributeProbe {
        value: Counted(&formats),
    };
    let limits = Limits::default().with_depth(0);
    let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
    assert!(matches!(
        encoder.next_event().unwrap_err().cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    assert_eq!(formats.get(), 0, "root attributes must not be formatted");

    let value = NestedProbe {
        child: AttributeProbe {
            value: Counted(&formats),
        },
    };
    let limits = Limits::default().with_depth(1);
    let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
    assert!(encoder.next_event().unwrap().is_some());
    let error = encoder.next_event().unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        vec![&PathSegment::Field("child".into())]
    );
    assert_eq!(formats.get(), 0, "child attributes must not be formatted");

    let constructions = Cell::new(0);
    let value = Newtype(SourceProbe(&constructions));
    let limits = Limits::default().with_depth(0);
    let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
    assert!(matches!(
        encoder.next_event().unwrap_err().cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    assert_eq!(
        constructions.get(),
        0,
        "delegated sources must remain unconstructed"
    );
}

#[test]
fn scalar_child_depth_is_checked_before_emitting_the_child_or_formatting_its_value() {
    let formats = Cell::new(0);
    let value = ScalarProbe {
        value: Counted(&formats),
    };
    let mut encoder =
        value.element_encoder_with_limits(XmlName::new("root"), Limits::default().with_depth(1));
    let start = encoder.next_event().unwrap().unwrap();
    assert!(matches!(start.kind(), EventKind::StartElement { name, .. } if name.local == "root"));
    let error = encoder.next_event().unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            ..
        }
    ));
    assert_eq!(formats.get(), 0);
}

#[test]
fn scalar_field_limit_counts_all_descendant_text_before_appending() {
    let xml = "<root><value>ab<ignored>cd</ignored>ef</value></root>";
    for maximum in [4, 5, 6, 7] {
        let limits = Limits::default().with_scalar_bytes(maximum);
        let dom = Aggregate::from_xml_with_limits(xml, limits);
        let mut reader = StringEventReader::from_str(xml);
        let events = <Aggregate as serialization::FromXmlEvents>::from_events_with_limits(
            &mut reader,
            limits,
        );
        if maximum < 6 {
            for error in [dom.unwrap_err(), events.unwrap_err()] {
                assert!(matches!(
                    error.cause(),
                    Error::LimitExceeded {
                        limit: Limit::ScalarBytes,
                        ..
                    }
                ));
                assert_eq!(
                    error.path().collect::<Vec<_>>(),
                    vec![&PathSegment::Field("value".into())]
                );
            }
        } else {
            assert_eq!(dom.unwrap().value, "abcdef");
            assert_eq!(events.unwrap().value, "abcdef");
        }
    }
}
