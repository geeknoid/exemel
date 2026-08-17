#![expect(clippy::unwrap_used, reason = "mapping regression assertions")]

use core::cell::Cell;
use core::fmt;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::model::XmlName;
use exemel::serialization::PathSegment;
use exemel::serialization::{
    self, Context, Error, EventSource, FromXmlElement as _, FromXmlElementBorrowed as _, Limit,
    Limits, ToXmlElement as _, ToXmlEvents as _, UnknownText,
};
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{
    FromXmlElement, FromXmlElementBorrowed, FromXmlEvents, FromXmlEventsBorrowed, ToXmlElement,
    ToXmlEvents,
};

fn round_trip<T>(value: &T)
where
    T: fmt::Debug
        + PartialEq
        + serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents,
{
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(&T::from_xml(&xml).unwrap(), value, "{xml}");
    assert_eq!(
        &<T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(&xml))
            .unwrap(),
        value
    );
    let document = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        &T::from_xml_element(document.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = value.encoder(XmlName::new("root"));
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(&decoder.finish().unwrap(), value);
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Leaf {
    value: u32,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(namespace = "urn:root")]
struct Namespaced {
    scalar: u32,
    nested: Leaf,
    #[xml(namespace = "urn:child", prefix = "p")]
    qualified: Leaf,
}

#[test]
fn default_namespaces_do_not_change_child_expanded_names() {
    let value = Namespaced {
        scalar: 1,
        nested: Leaf { value: 2 },
        qualified: Leaf { value: 3 },
    };
    round_trip(&value);
    let xml = value.to_xml_element_string(XmlName::new("root")).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let root = doc.document_element().unwrap();
    assert_eq!(root.namespace_uri(), Some("urn:root"));
    let children: Vec<_> = root.as_node().child_elements().collect();
    assert_eq!(children[0].namespace_uri(), None);
    assert_eq!(children[1].namespace_uri(), None);
    assert_eq!(children[2].namespace_uri(), Some("urn:child"));
    for child in &children[1..] {
        assert_eq!(
            child
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .namespace_uri(),
            None
        );
    }
}

fn seven() -> u32 {
    7
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
struct DefaultText {
    #[xml(text, default = "seven")]
    value: u32,
}

#[derive(Debug, PartialEq, FromXmlElementBorrowed, FromXmlEventsBorrowed)]
#[xml(default = "default_text")]
struct ContainerDefaultText {
    #[xml(text)]
    value: u32,
}

fn default_text() -> ContainerDefaultText {
    ContainerDefaultText { value: 9 }
}

fn borrowed<T>(xml: &str) -> Result<T, Error>
where
    for<'a> T: serialization::FromXmlEventsBorrowed<'a>,
{
    let limits = Limits::default();
    let mut decoder = T::borrowed_decoder(limits);
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        if decoder.push(&event.unwrap()).is_err() {
            break;
        }
    }
    decoder.finish()
}

#[test]
fn borrowed_text_defaults_apply_only_to_absent_text() {
    for (xml, expected) in [("<root/>", 7), ("<root>4</root>", 4)] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            DefaultText::from_xml_element_borrowed(doc.document_element().unwrap())
                .unwrap()
                .value,
            expected
        );
        assert_eq!(borrowed::<DefaultText>(xml).unwrap().value, expected);
    }
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    assert_eq!(
        ContainerDefaultText::from_xml_element_borrowed(doc.document_element().unwrap())
            .unwrap()
            .value,
        9
    );
    assert_eq!(
        borrowed::<ContainerDefaultText>("<root/>").unwrap().value,
        9
    );
    let doc = Document::parse(StringEventReader::from_str("<root>bad</root>")).unwrap();
    DefaultText::from_xml_element_borrowed(doc.document_element().unwrap()).unwrap_err();
    borrowed::<DefaultText>("<root>bad</root>").unwrap_err();
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct TextFields {
    #[xml(text)]
    known: String,
    #[xml(catch_all = "text")]
    unknown: UnknownText,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct TextOwner {
    #[xml(text)]
    known: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct FlattenedTextFields {
    #[xml(flatten)]
    owner: TextOwner,
    #[xml(catch_all = "text")]
    unknown: UnknownText,
}

#[test]
fn named_text_is_not_duplicated_into_catch_all_fields() {
    let xml = "<root>x</root>";
    let value = TextFields {
        known: "x".into(),
        unknown: UnknownText::default(),
    };
    assert_eq!(TextFields::from_xml(xml).unwrap(), value);
    assert_eq!(
        <TextFields as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(xml)
        )
        .unwrap(),
        value
    );
    round_trip(&value);
    let nested = FlattenedTextFields {
        owner: TextOwner { known: "x".into() },
        unknown: UnknownText::default(),
    };
    assert_eq!(FlattenedTextFields::from_xml(xml).unwrap(), nested);
    round_trip(&nested);
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind", content = "data")]
enum AdjacentAttribute {
    V(u32),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind", content = "data", tag_child)]
enum AdjacentChild {
    V(u32),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind", content = "data", tag_child, late_tag)]
enum AdjacentLate {
    V(u32),
}

fn reject<T>(xml: &str)
where
    T: fmt::Debug + serialization::FromXmlElement + serialization::FromXmlEvents,
{
    T::from_xml(xml).unwrap_err();
    <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
        .unwrap_err();
}

#[test]
fn adjacent_wrappers_reject_nil_and_significant_text() {
    for extra in ["junk", ""] {
        let nil = if extra.is_empty() {
            " xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'"
        } else {
            ""
        };
        reject::<AdjacentAttribute>(&format!("<root kind='V'{nil}>{extra}<data>1</data></root>"));
        let xml = format!("<root{nil}><kind>V</kind>{extra}<data>1</data></root>");
        reject::<AdjacentChild>(&xml);
        reject::<AdjacentLate>(&xml);
    }
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind", tag_child)]
enum ChildUnit {
    V,
}

#[test]
fn discriminator_children_charge_depth_and_split_text() {
    let xml = "<root><kind>V</kind></root>";
    let limits = Limits::default().with_depth(1);
    for error in [
        ChildUnit::from_xml_with_limits(xml, limits).unwrap_err(),
        <ChildUnit as serialization::FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(xml),
            limits,
        )
        .unwrap_err(),
    ] {
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::Depth,
                ..
            }
        ));
    }
    let limits = Limits::default().with_depth(2).with_scalar_bytes(1);
    ChildUnit::from_xml_with_limits(xml, limits).unwrap();
    let split = "<root><kind>V<![CDATA[V]]></kind></root>";
    assert!(matches!(
        ChildUnit::from_xml_with_limits(split, limits)
            .unwrap_err()
            .cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
}

#[derive(ToXmlElement, ToXmlEvents)]
struct CollisionPayload {
    #[xml(attribute)]
    kind: String,
}

#[derive(ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind")]
enum TagCollision {
    V(CollisionPayload),
    Flat {
        #[xml(flatten)]
        payload: CollisionPayload,
    },
}

#[test]
fn dynamic_tag_collisions_fail_in_every_output_path() {
    for value in [
        TagCollision::V(CollisionPayload {
            kind: "data".into(),
        }),
        TagCollision::Flat {
            payload: CollisionPayload {
                kind: "data".into(),
            },
        },
    ] {
        value
            .to_xml_element_string(XmlName::new("root"))
            .unwrap_err();
        value.to_xml_document(XmlName::new("root")).unwrap_err();
        value
            .element_encoder(XmlName::new("root"))
            .next_event()
            .unwrap_err();
    }
}

#[test]
fn tag_insertion_respects_quoted_values_and_qualified_attributes() {
    let mut output = String::new();
    serialization::derive_support::tagged::dom::write(
        XmlName::new("root"),
        &mut output,
        "kind",
        "V",
        false,
        &mut Context::new(Limits::default()),
        |out, _| {
            out.push_str("<root xmlns:p='urn:payload' p:kind='payload' note='> kind=\"fake\"'/>");
            Ok(())
        },
    )
    .unwrap();
    let doc = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let root = doc.document_element().unwrap();
    assert!(root.attributes().any(|attr| attr.local_name() == "kind"
        && attr.namespace_uri().is_none()
        && attr.value() == "V"));
    assert!(root.attributes().any(|attr| attr.local_name() == "kind"
        && attr.namespace_uri() == Some("urn:payload")
        && attr.value() == "payload"));
    assert!(
        root.attributes()
            .any(|attr| attr.local_name() == "note" && attr.value() == "> kind=\"fake\"")
    );
}

struct Probe<'a>(&'a Cell<usize>);

impl serialization::ToXmlEvents for Probe<'_> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.0.set(self.0.get() + 1);
        ().element_source(name)
    }
}

#[derive(ToXmlEvents)]
#[xml(into = "u32")]
struct Converted<'a>(&'a Cell<usize>);

impl From<&Converted<'_>> for u32 {
    fn from(value: &Converted<'_>) -> Self {
        value.0.set(value.0.get() + 1);
        1
    }
}

#[derive(ToXmlEvents)]
#[xml(into = "OwnedProbe<'a>")]
struct ConvertedSource<'a> {
    conversions: &'a Cell<usize>,
    sources: &'a Cell<usize>,
}

struct OwnedProbe<'a>(&'a Cell<usize>);

impl<'a> From<&ConvertedSource<'a>> for OwnedProbe<'a> {
    fn from(value: &ConvertedSource<'a>) -> Self {
        value.conversions.set(value.conversions.get() + 1);
        Self(value.sources)
    }
}

impl serialization::IntoXmlEvents for OwnedProbe<'_> {
    fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
    where
        Self: 'a,
    {
        self.0.set(self.0.get() + 1);
        serialization::IntoXmlEvents::into_element_source(1u32, name)
    }
}

#[test]
fn result_payload_sources_are_lazy_and_depth_checked() {
    for depth in [0, 1, 2] {
        for is_ok in [true, false] {
            let calls = Cell::new(0);
            let value = if is_ok {
                Ok(Probe(&calls))
            } else {
                Err(Probe(&calls))
            };
            let limits = Limits::default().with_depth(depth);
            let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
            assert_eq!(calls.get(), 0);
            if depth == 2 {
                let mut count = 0;
                while encoder.next_event().unwrap().is_some() {
                    count += 1;
                }
                assert_eq!(count, 4);
                assert!(encoder.next_event().unwrap().is_none());
            } else {
                if depth == 1 {
                    assert!(encoder.next_event().unwrap().is_some());
                }
                let error = encoder.next_event().unwrap_err();
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            }
            assert_eq!(calls.get(), usize::from(depth == 2));
        }
    }
}

#[test]
fn conversions_are_lazy_and_depth_checked() {
    for depth in [0, 1] {
        let calls = Cell::new(0);
        let value = Converted(&calls);
        let limits = Limits::default().with_depth(depth);
        let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
        assert_eq!(calls.get(), 0);
        if depth == 1 {
            let mut count = 0;
            while encoder.next_event().unwrap().is_some() {
                count += 1;
            }
            assert_eq!(count, 3);
            assert!(encoder.next_event().unwrap().is_none());
        } else {
            assert_eq!(
                encoder.next_event().unwrap_err().category(),
                ErrorCategory::ResourceLimit
            );
        }
        assert_eq!(calls.get(), usize::from(depth == 1));
    }
    let calls = Cell::new(0);
    let value = Converted(&calls);
    let mut encoder =
        value.element_encoder_with_limits(XmlName::new("root"), Limits::default().with_depth(0));
    encoder.next_event().unwrap_err();
    assert_eq!(calls.get(), 0);
}

#[test]
fn converted_source_construction_is_lazy_and_runs_once() {
    for depth in [0, 1] {
        let conversions = Cell::new(0);
        let sources = Cell::new(0);
        let value = ConvertedSource {
            conversions: &conversions,
            sources: &sources,
        };
        let limits = Limits::default().with_depth(depth);
        let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
        assert_eq!((conversions.get(), sources.get()), (0, 0));
        if depth == 0 {
            assert_eq!(
                encoder.next_event().unwrap_err().category(),
                ErrorCategory::ResourceLimit
            );
        } else {
            let mut count = 0;
            while encoder.next_event().unwrap().is_some() {
                count += 1;
            }
            assert_eq!(count, 3);
            assert!(encoder.next_event().unwrap().is_none());
        }
        assert_eq!((conversions.get(), sources.get()), (depth, depth));
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "write_with passes fields by reference"
)]
fn fail_write(_: &u32) -> Result<u32, Error> {
    Err(Error::mapping("hook rejected value"))
}

#[derive(ToXmlElement, ToXmlEvents)]
struct AttributeHook {
    #[xml(attribute, write_with = "fail_write")]
    code: u32,
}

#[derive(ToXmlEvents)]
struct OptionalAttributeHook {
    #[xml(attribute, write_with = "fail_write")]
    code: Option<u32>,
}

fn assert_hook_path(value: &impl serialization::ToXmlEvents) {
    let error = value
        .element_encoder(XmlName::new("root"))
        .next_event()
        .unwrap_err();
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        vec![&PathSegment::Field("code".into())]
    );
    assert!(
        matches!(error.cause(), Error::Custom(hook) if hook.is::<Error>()),
        "{error}"
    );
}

#[test]
fn attribute_output_hooks_retain_field_paths_and_sources() {
    assert_hook_path(&AttributeHook { code: 1 });
    assert_hook_path(&OptionalAttributeHook { code: Some(1) });
}

#[test]
fn namespace_scope_is_restored_after_output_hook_errors() {
    for previous in [false, true] {
        let mut context = Context::new(Limits::default());
        context.replace_default_namespace(previous);
        AttributeHook { code: 1 }
            .write_xml_element_with_context(
                XmlName {
                    local: "root",
                    namespace: Some("urn:root"),
                    prefix: None,
                },
                &mut String::new(),
                &mut context,
            )
            .unwrap_err();
        assert_eq!(context.depth(), 0);
        assert_eq!(context.has_default_namespace(), previous);
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown)]
enum StrictExternal {
    V {
        #[xml(text)]
        value: u32,
    },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown, tag = "kind", content = "data")]
enum StrictAdjacent {
    V {
        #[xml(text)]
        value: u32,
    },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown, tag = "kind", content = "data", tag_child, late_tag)]
enum StrictLate {
    V {
        #[xml(text)]
        value: u32,
    },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown)]
enum StrictExternalNewtype {
    V(u32),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown, tag = "kind", content = "data", tag_child)]
enum StrictChildNewtype {
    V(u32),
}

#[test]
fn strict_enum_wrappers_reject_unknown_attributes() {
    reject::<StrictExternal>("<root extra='1'><V>2</V></root>");
    reject::<StrictAdjacent>("<root kind='V' extra='1'><data>2</data></root>");
    reject::<StrictLate>("<root extra='1'><data>2</data><kind>V</kind></root>");
    reject::<StrictExternalNewtype>("<root extra='1'><V>2</V></root>");
    reject::<StrictChildNewtype>("<root extra='1'><kind>V</kind><data>2</data></root>");
    let adjacent = "<root xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='false' kind='V'><data>2</data></root>";
    assert_eq!(
        StrictAdjacent::from_xml(adjacent).unwrap(),
        StrictAdjacent::V { value: 2 }
    );
    assert_eq!(
        <StrictAdjacent as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(adjacent)
        )
        .unwrap(),
        StrictAdjacent::V { value: 2 }
    );
    let late = "<root><data>2</data><kind>V</kind></root>";
    assert_eq!(
        StrictLate::from_xml(late).unwrap(),
        StrictLate::V { value: 2 }
    );
    assert_eq!(
        <StrictLate as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(late)
        )
        .unwrap(),
        StrictLate::V { value: 2 }
    );
    let child = "<root><kind>V</kind><data>2</data></root>";
    assert_eq!(
        StrictChildNewtype::from_xml(child).unwrap(),
        StrictChildNewtype::V(2)
    );
    assert_eq!(
        <StrictChildNewtype as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(child)
        )
        .unwrap(),
        StrictChildNewtype::V(2)
    );
}
