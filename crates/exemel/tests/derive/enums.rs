#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    clippy::panic,
    reason = "enum mapping assertions"
)]

use core::fmt;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::serialization::{self, FromXmlElement as _, ToXmlElement as _};
use exemel::stream::WriterOptions;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use std::str;

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum Value {
    Ready,
    Number(u32),
    Pair(u32, String),
    Record {
        #[xml(attribute)]
        id: u32,
        text: String,
    },
    #[xml(rename = "named", alias = "old", namespace = "urn:v", prefix = "v")]
    Namespaced(String),
    #[xml(other)]
    Unknown,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind")]
enum Internal<T> {
    Empty,
    Value(T),
    Named {
        #[xml(attribute)]
        id: u32,
        text: String,
    },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
struct OptionalKind {
    kind: Option<String>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(deny_unknown)]
struct StrictPayload {
    #[xml(attribute)]
    id: String,
}

#[test]
fn internal_newtypes_hide_only_the_discriminator_from_the_payload() {
    use serialization::FromXmlEvents as _;

    for (xml, kind) in [
        ("<r kind='Value'/>", None),
        ("<r kind='Value'><kind>data</kind></r>", Some("data".into())),
    ] {
        let expected = Internal::Value(OptionalKind { kind });
        assert_eq!(Internal::<OptionalKind>::from_xml(xml).unwrap(), expected);
        assert_eq!(
            Internal::<OptionalKind>::from_xml_str(xml).unwrap(),
            expected
        );
    }

    let xml = "<r id='a&amp;b' kind='Value'/>";
    let expected = Internal::Value(StrictPayload { id: "a&b".into() });
    assert_eq!(Internal::<StrictPayload>::from_xml(xml).unwrap(), expected);
    assert_eq!(
        Internal::<StrictPayload>::from_xml_str(xml).unwrap(),
        expected
    );

    for xml in [
        "<r kind='Value' extra='x' id='ok'/>",
        "<r xmlns:p='urn:p' id='ok' kind='Value' p:kind='extra'/>",
    ] {
        assert!(Internal::<StrictPayload>::from_xml(xml).is_err());
        assert!(Internal::<StrictPayload>::from_xml_str(xml).is_err());
    }
}

#[test]
fn internal_newtype_view_preserves_namespaces_and_document_metadata() {
    use exemel::dom::{Document, ElementRef, NamespaceAxisView, Navigator, NavigatorExt as _};

    #[derive(Debug, PartialEq)]
    struct Metadata;

    impl serialization::FromXmlElement for Metadata {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut serialization::Context,
        ) -> Result<Self, serialization::Error> {
            context.enter_element()?;
            assert_eq!(elem.attribute_count(), 1);
            assert_eq!(elem.attribute("kind"), None);
            assert_eq!(
                elem.attribute_ns(Some("urn:p"), "kind").as_deref(),
                Some("Value")
            );
            let namespace = elem
                .namespaces_in_scope()
                .find(|ns| ns.prefix() == Some("p"))
                .unwrap();
            assert_eq!(namespace.as_node().parent(), Some(elem.as_node()));
            let node = elem.as_node();
            assert_eq!(
                node.document().unparsed_entity_uri("logo"),
                Some("logo.gif")
            );
            assert_eq!(node.element_by_id("target").unwrap().local_name(), "item");
            assert_eq!(node.element_by_id("Value"), None);
            context.leave_element();
            Ok(Self)
        }
    }

    let xml = r#"<!DOCTYPE root [
            <!NOTATION gif SYSTEM "image/gif">
            <!ENTITY logo SYSTEM "logo.gif" NDATA gif>
            <!ATTLIST v kind ID #REQUIRED>
            <!ATTLIST item key ID #REQUIRED>
        ]><root xmlns:p="urn:p"><v kind="Value" p:kind="Value"><item key="target"/></v></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let view = NamespaceAxisView::new(&doc).unwrap();
    let root = view.document_element().unwrap();
    let tagged = root.as_node().child_elements().next().unwrap();
    assert_eq!(tagged.as_node().element_by_id("Value"), Some(tagged));
    assert_eq!(
        Internal::<Metadata>::from_xml_element(tagged).unwrap(),
        Internal::Value(Metadata)
    );
}

#[test]
fn internal_event_headers_limit_the_decoded_attribute_value() {
    use serialization::{Error, FromXmlEvents as _, Limit, Limits};

    let xml = "<r kind='Value' id='a&amp;bcde'/>";
    let decode = |maximum| {
        Internal::<StrictPayload>::from_events_with_limits(
            &mut StringEventReader::from_str(xml),
            Limits::default().with_scalar_bytes(maximum),
        )
    };
    assert_eq!(
        decode(6).unwrap(),
        Internal::Value(StrictPayload {
            id: "a&bcde".into()
        })
    );
    assert!(matches!(
        decode(5).unwrap_err().cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            maximum: 5
        }
    ));
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind", content = "data", tag_child)]
enum Adjacent {
    Empty,
    Value(u32, String),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind", content = "data", tag_child, late_tag)]
enum Late {
    Value(u32),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(untagged)]
enum Untagged {
    Number(u32),
    Text(String),
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum ReservedLocals {
    Named {
        name: String,
        context: u32,
        out: bool,
    },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind", deny_unknown)]
enum StrictInternal {
    Named { value: u32 },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(tag = "kind", tag_child, deny_unknown)]
enum StrictChild {
    Named {
        #[xml(attribute, rename = "kind")]
        value: String,
    },
}

#[test]
fn strict_enum_payloads_allow_only_the_discriminator_and_mapped_fields() {
    round_trip(
        "<root kind=\"Named\"><value>4</value></root>",
        StrictInternal::Named { value: 4 },
    );
    round_trip(
        "<root kind=\"payload\"><kind>Named</kind></root>",
        StrictChild::Named {
            value: "payload".into(),
        },
    );
    for xml in [
        "<root kind=\"Named\" extra=\"x\"><value>4</value></root>",
        "<root kind=\"Named\"><value>4</value><extra/></root>",
    ] {
        assert!(StrictInternal::from_xml(xml).is_err());
        assert!(
            <StrictInternal as serialization::FromXmlEvents>::from_events(
                &mut StringEventReader::from_str(xml)
            )
            .is_err()
        );
    }
}

#[test]
fn unknown_tag_values_are_escaped_and_truncated_in_error_messages() {
    let xml = "<root kind=\"x&#10;2026-01-01 INFO login ok&#9;\"/>";
    let tree = Internal::<u32>::from_xml(xml).unwrap_err().to_string();
    let events = <Internal<u32> as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(xml),
    )
    .unwrap_err()
    .to_string();
    for message in [tree, events] {
        assert!(!message.contains(['\n', '\t']), "{message}");
        assert!(
            message.contains("'x\\n2026-01-01 INFO login ok\\t'"),
            "{message}"
        );
    }

    let long = format!("<root kind=\"{}\"/>", "v".repeat(4096));
    let message = Internal::<u32>::from_xml(&long).unwrap_err().to_string();
    assert!(message.len() < 1100, "{}", message.len());
    assert!(message.contains("..."), "{message}");
}

#[derive(ToXmlElement, ToXmlEvents)]
enum BorrowedOutput<'a> {
    Text(&'a str),
}

trait Marker<T> {}
impl Marker<u32> for String {}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum Bounded<T, U: Marker<T>> {
    First(U),
    Other(T),
}

#[test]
fn variant_bounds_do_not_reference_unused_helper_parameters() {
    round_trip(
        "<root><First>value</First></root>",
        Bounded::<u32, String>::First("value".into()),
    );
}

#[test]
fn borrowed_enum_output_keeps_the_input_lifetime() {
    let text = String::from("a&b");
    let value = BorrowedOutput::Text(&text);
    assert_eq!(
        value.to_xml_element_string(XmlName::new("root")).unwrap(),
        "<root><Text xmlns=\"\">a&amp;b</Text></root>"
    );
    let options = serialization::WriteOptions::new()
        .with_writer_options(WriterOptions::new().with_write_declaration(false));
    let events = serialization::ToXmlEvents::to_xml_string_with_options(
        &value,
        XmlName::new("root"),
        &options,
    )
    .unwrap();
    assert_eq!(events, "<root><Text>a&amp;b</Text></root>");
    let document = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        document
            .to_bytes_with_options(options.writer_options())
            .unwrap(),
        events.as_bytes(),
    );
}

#[test]
fn variant_fields_do_not_shadow_generator_locals() {
    round_trip(
        "<root><Named><name>x</name><context>2</context><out>true</out></Named></root>",
        ReservedLocals::Named {
            name: "x".into(),
            context: 2,
            out: true,
        },
    );
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "fixture helper owns temporary expected values"
)]
fn round_trip<T>(xml: &str, value: T)
where
    T: fmt::Debug
        + PartialEq
        + serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents,
{
    assert_eq!(T::from_xml(xml).unwrap(), value);
    assert_eq!(
        <T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
            .unwrap(),
        value
    );
    assert_eq!(
        T::from_xml(value.to_xml_element_string(XmlName::new("root")).unwrap()).unwrap(),
        value
    );
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        T::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
    let mut encoder = serialization::ToXmlEvents::encoder(&value, XmlName::new("root"));
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), value);
}

#[test]
fn internal_adjacent_and_bounded_untagged_mappings() {
    round_trip("<root kind=\"Empty\"/>", Internal::<u32>::Empty);
    round_trip("<root kind=\"Value\">5</root>", Internal::Value(5_u32));
    round_trip(
        "<root kind=\"Named\" id=\"2\"><text>x</text></root>",
        Internal::<u32>::Named {
            id: 2,
            text: "x".into(),
        },
    );
    round_trip("<root><kind>Empty</kind><data/></root>", Adjacent::Empty);
    assert_eq!(
        Adjacent::from_xml("<root> <!--note--><kind>Empty</kind> <data/></root>").unwrap(),
        Adjacent::Empty
    );
    round_trip(
        "<root><kind>Value</kind><data><item>5</item><item>x</item></data></root>",
        Adjacent::Value(5, "x".into()),
    );
    round_trip(
        "<root><data>5</data><kind>Value</kind></root>",
        Late::Value(5),
    );
    round_trip("<root>5</root>", Untagged::Number(5));
    round_trip("<root>x</root>", Untagged::Text("x".into()));
    for xml in [
        "<root><data/><kind>Empty</kind></root>",
        "<root><kind>Empty</kind><kind>Empty</kind><data/></root>",
        "<root><kind>Empty</kind><data/><data/></root>",
    ] {
        assert!(Adjacent::from_xml(xml).is_err());
        assert!(
            <Adjacent as serialization::FromXmlEvents>::from_events(
                &mut StringEventReader::from_str(xml)
            )
            .is_err()
        );
    }
}

#[test]
fn speculative_and_late_tag_buffers_obey_exact_limits() {
    use exemel::serialization::{BufferedElement, Error, Limit, Limits};
    let xml = "<root><data>5</data><kind>Value</kind></root>";
    let charge = BufferedElement::from_xml(xml).unwrap().buffered_bytes();
    let event_charge = <BufferedElement as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(xml),
    )
    .unwrap()
    .buffered_bytes();
    for (events, charge) in [(false, charge), (true, event_charge)] {
        let decode = |limit| {
            let limits = Limits::default().with_buffered_bytes(limit);
            if events {
                <Late as serialization::FromXmlEvents>::from_events_with_limits(
                    &mut StringEventReader::from_str(xml),
                    limits,
                )
            } else {
                Late::from_xml_with_limits(xml, limits)
            }
        };
        for maximum in [charge, charge + 1] {
            assert_eq!(decode(maximum).unwrap(), Late::Value(5));
        }
        let error = decode(charge - 1).unwrap_err();
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                ..
            }
        ));
    }
    let limits = Limits::default().with_scalar_bytes(1);
    for error in [
        Untagged::from_xml_with_limits("<root>12</root>", limits).unwrap_err(),
        <Untagged as serialization::FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str("<root>12</root>"),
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
    for error in [
        Untagged::from_xml("<root><nested/></root>").unwrap_err(),
        <Untagged as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            "<root><nested/></root>",
        ))
        .unwrap_err(),
    ] {
        let Error::NoMatchingVariant(failures) = error.cause() else {
            panic!("candidate errors");
        };
        assert_eq!(failures.len(), 2);
    }
}

#[test]
fn variant_payload_shapes_round_trip_in_all_directions() {
    for (xml, expected) in [
        ("<root><Ready/></root>", Value::Ready),
        ("<root><Number>42</Number></root>", Value::Number(42)),
        (
            "<root><Pair><item>1</item><item>x</item></Pair></root>",
            Value::Pair(1, "x".into()),
        ),
        (
            "<root><Record id=\"7\"><text>x</text></Record></root>",
            Value::Record {
                id: 7,
                text: "x".into(),
            },
        ),
        (
            "<root><p:old xmlns:p=\"urn:v\">x</p:old></root>",
            Value::Namespaced("x".into()),
        ),
        ("<root><Future><anything/></Future></root>", Value::Unknown),
    ] {
        assert_eq!(Value::from_xml(xml).unwrap(), expected);
        assert_eq!(
            <Value as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
                xml
            ))
            .unwrap(),
            expected
        );
        let output = expected
            .to_xml_element_string(XmlName::new("root"))
            .unwrap();
        assert_eq!(Value::from_xml(&output).unwrap(), expected);
        let doc = expected.to_xml_document(XmlName::new("root")).unwrap();
        assert_eq!(
            Value::from_xml_element(doc.document_element().unwrap()).unwrap(),
            expected
        );
        let mut encoder = serialization::ToXmlEvents::encoder(&expected, XmlName::new("root"));
        let mut decoder = <Value as exemel::serialization::FromXmlEvents>::decoder();
        while let Some(frame) = encoder.next_event().unwrap() {
            decoder.push(&frame).unwrap();
        }
        assert_eq!(decoder.finish().unwrap(), expected);
    }
}

#[test]
fn enum_framing_and_payload_errors_are_not_ignored() {
    for xml in [
        "<root/>",
        "<root><Ready/><Ready/></root>",
        "<root>text<Ready/></root>",
        "<root><Number>bad</Number></root>",
    ] {
        assert!(Value::from_xml(xml).is_err());
        assert!(
            <Value as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
                xml
            ))
            .is_err()
        );
    }
}

/// A late-tag enum whose payload mapping accepts every event and never completes.
#[derive(Debug)]
struct LateInternal;

impl serialization::FromXmlEvents for LateInternal {
    fn element_state() -> impl serialization::ElementState<Self> {
        serialization::derive_support::tagged::late_state(
            "kind",
            None,
            false,
            |_: &str, _: &XmlEvent<'_, '_>, _: &mut serialization::Context| Ok(None),
        )
    }
}

#[test]
fn late_tag_rejects_a_payload_that_never_completes() {
    let error = <LateInternal as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str("<root><value/><kind>Value</kind></root>"),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "incomplete late-tag payload");
}

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
#[xml(tag = "kind", tag_child, namespace = "urn:example")]
enum DefaultNsChildTagged {
    Unit,
    Named { value: u32 },
}

#[test]
fn child_tagged_enum_in_default_namespace_undeclares_tag_element_on_dom_write() {
    for value in [
        DefaultNsChildTagged::Unit,
        DefaultNsChildTagged::Named { value: 42 },
    ] {
        let dom_xml = value
            .to_xml_element_string(XmlName {
                local: "item",
                namespace: Some("urn:example"),
                prefix: None,
            })
            .unwrap();
        assert!(
            dom_xml.contains(r#"<kind xmlns="">"#),
            "expected <kind xmlns=\"\"> in DOM output: {dom_xml}"
        );
        assert_eq!(
            DefaultNsChildTagged::from_xml(&dom_xml).unwrap(),
            value,
            "DOM round-trip failed for {dom_xml}"
        );
        assert_eq!(
            <DefaultNsChildTagged as serialization::FromXmlEvents>::from_xml_str(&dom_xml).unwrap(),
            value,
            "events round-trip failed for {dom_xml}"
        );

        let event_bytes = serialization::ToXmlEvents::to_bytes(
            &value,
            XmlName {
                local: "item",
                namespace: Some("urn:example"),
                prefix: None,
            },
        )
        .unwrap();
        let event_xml = str::from_utf8(&event_bytes).unwrap();
        assert_eq!(
            DefaultNsChildTagged::from_xml(event_xml).unwrap(),
            value,
            "DOM decode of event output failed for {event_xml}"
        );
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind")]
enum AttrTaggedUnit {
    Unit,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[xml(tag = "kind", tag_child)]
enum ChildTaggedUnit {
    Unit,
}

#[test]
fn tagged_dom_unit_matches_from_xml_events_on_xsi_nil_false_and_leading_whitespace() {
    let attr_xml =
        r#"<e xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="false" kind="Unit"/>"#;
    assert_eq!(
        AttrTaggedUnit::from_xml(attr_xml).unwrap(),
        AttrTaggedUnit::Unit
    );
    assert_eq!(
        <AttrTaggedUnit as serialization::FromXmlEvents>::from_xml_str(attr_xml).unwrap(),
        AttrTaggedUnit::Unit
    );

    for xml in [
        r#"<e xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="false"><kind>Unit</kind></e>"#,
        "<e>\n  <kind>Unit</kind></e>",
    ] {
        assert_eq!(
            ChildTaggedUnit::from_xml(xml).unwrap(),
            ChildTaggedUnit::Unit,
            "DOM decode should succeed for {xml:?}"
        );
        assert_eq!(
            <ChildTaggedUnit as serialization::FromXmlEvents>::from_xml_str(xml).unwrap(),
            ChildTaggedUnit::Unit,
            "events decode should succeed for {xml:?}"
        );
    }

    for xml in [
        "<e>\n  <kind>Unit</kind>\n</e>",
        "<e>x<kind>Unit</kind></e>",
        "<e kind='Unit'> </e>",
    ] {
        let dom_ok = ChildTaggedUnit::from_xml(xml).is_ok();
        let events_ok =
            <ChildTaggedUnit as serialization::FromXmlEvents>::from_xml_str(xml).is_ok();
        assert!(
            !dom_ok && !events_ok,
            "expected both DOM and events to reject {xml:?}"
        );
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum SelfRecursiveTree {
    Leaf,
    Branch { next: Box<Self> },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[expect(
    clippy::use_self,
    reason = "control verifying explicit enum name matches Self rebinding"
)]
enum NamedRecursiveTree {
    Leaf,
    Branch { next: Box<NamedRecursiveTree> },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum GenericSelfTree<T> {
    Leaf(T),
    Branch { next: Box<Self> },
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum GenericTupleSelfTree<T> {
    Leaf(T),
    Branch(Box<Self>),
}

#[test]
fn recursive_enums_rebind_self_in_generated_readers_and_generic_payloads() {
    let xml = "<root><Branch><next><Leaf/></next></Branch></root>";
    let self_expected = SelfRecursiveTree::Branch {
        next: Box::new(SelfRecursiveTree::Leaf),
    };
    assert_eq!(SelfRecursiveTree::from_xml(xml).unwrap(), self_expected);
    assert_eq!(
        <SelfRecursiveTree as serialization::FromXmlEvents>::from_xml_str(xml).unwrap(),
        self_expected
    );

    let named_expected = NamedRecursiveTree::Branch {
        next: Box::new(NamedRecursiveTree::Leaf),
    };
    assert_eq!(NamedRecursiveTree::from_xml(xml).unwrap(), named_expected);
    assert_eq!(
        <NamedRecursiveTree as serialization::FromXmlEvents>::from_xml_str(xml).unwrap(),
        named_expected
    );

    let generic_xml = "<root><Branch><next><Leaf>7</Leaf></next></Branch></root>";
    let generic_expected = GenericSelfTree::Branch {
        next: Box::new(GenericSelfTree::Leaf(7_u32)),
    };
    assert_eq!(
        GenericSelfTree::<u32>::from_xml(generic_xml).unwrap(),
        generic_expected
    );
    assert_eq!(
        <GenericSelfTree<u32> as serialization::FromXmlEvents>::from_xml_str(generic_xml).unwrap(),
        generic_expected
    );
    let generic_out =
        serialization::ToXmlEvents::to_xml_string(&generic_expected, XmlName::new("root")).unwrap();
    assert_eq!(
        GenericSelfTree::<u32>::from_xml(&generic_out).unwrap(),
        generic_expected
    );

    let tuple_xml = "<root><Branch><Leaf>9</Leaf></Branch></root>";
    let tuple_expected = GenericTupleSelfTree::Branch(Box::new(GenericTupleSelfTree::Leaf(9_u32)));
    assert_eq!(
        GenericTupleSelfTree::<u32>::from_xml(tuple_xml).unwrap(),
        tuple_expected
    );
    assert_eq!(
        <GenericTupleSelfTree<u32> as serialization::FromXmlEvents>::from_xml_str(tuple_xml)
            .unwrap(),
        tuple_expected
    );
}

#[test]
fn internally_tagged_unit_variant_ignores_empty_text_and_cdata_in_dom() {
    use exemel::dom::Document;

    let mut doc =
        Document::parse(StringEventReader::from_str("<root kind='Empty'/>")).expect("parse root");
    let root = doc.document_element().expect("document element").handle();
    let empty_cdata = doc.create_cdata("").expect("empty CDATA").into_handle();
    let mut edit = doc.edit(root).expect("edit root");
    edit.append_text("").expect("append empty text");
    edit.append_child(empty_cdata.as_node())
        .expect("append empty CDATA");
    let decoded =
        Internal::<u32>::from_xml_element(doc.document_element().expect("document element"))
            .expect("empty text and CDATA nodes must not fail unit variant");
    assert_eq!(decoded, Internal::Empty);
}
