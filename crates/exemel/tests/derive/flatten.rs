#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "flatten mapping fixtures"
)]
use exemel::serialization::{
    self, FromXmlElement as _, FromXmlEvents as _, ToXmlElement as _, ToXmlEvents as _,
};
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::hash::BuildHasherDefault;
use std::hash::DefaultHasher;
use std::iter;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use core::fmt;
use exemel::model::EventKind;
use exemel::model::XmlName;
use exemel::serialization::Error;
use exemel::serialization::Limit;
use exemel::stream::adapters::StringEventReader;
use exemel_derive::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};

#[derive(Debug, Default, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Header {
    #[xml(attribute, alias = "old", default)]
    id: u32,
    #[xml(default)]
    label: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
struct Node {
    #[xml(flatten)]
    header: Header,
    next: Option<Box<Self>>,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents)]
#[expect(clippy::use_self, reason = "explicit type control for Self rebinding")]
struct NamedNode {
    #[xml(flatten)]
    header: Header,
    next: Option<Box<NamedNode>>,
}

#[test]
fn flattened_reader_resolves_recursive_self_to_the_enclosing_node() {
    let xml = "<node id='1'><label>outer</label><next id='2'><label>inner</label></next></node>";
    let expected = Node {
        header: Header {
            id: 1,
            label: "outer".into(),
        },
        next: Some(Box::new(Node {
            header: Header {
                id: 2,
                label: "inner".into(),
            },
            next: None,
        })),
    };
    assert_eq!(Node::from_xml(xml).unwrap(), expected);
    assert_eq!(Node::from_xml_str(xml).unwrap(), expected);
    for named in [
        NamedNode::from_xml(xml).unwrap(),
        NamedNode::from_xml_str(xml).unwrap(),
    ] {
        assert_eq!(named.header, expected.header);
        let inner = named.next.unwrap();
        assert_eq!(inner.header, expected.next.as_ref().unwrap().header);
        assert_eq!(inner.next, None);
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Flat {
    value: u32,
    #[xml(flatten)]
    header: Header,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Outer {
    #[xml(flatten)]
    inner: Flat,
    extra: String,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
enum FlatVariant {
    Named {
        #[xml(flatten)]
        header: Header,
        value: u32,
    },
}

fn check<T>(xml: &str, value: &T)
where
    T: fmt::Debug
        + PartialEq
        + serialization::FromXmlElement
        + serialization::FromXmlEvents
        + serialization::ToXmlElement
        + serialization::ToXmlEvents,
{
    assert_eq!(&T::from_xml(xml).unwrap(), value);
    assert_eq!(
        &<T as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(xml))
            .unwrap(),
        value
    );
    let output = value.to_xml_element_string(XmlName::new("root")).unwrap();
    assert_eq!(&T::from_xml(&output).unwrap(), value);
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    assert_eq!(
        &T::from_xml_element(doc.document_element().unwrap()).unwrap(),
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
fn flattened_fields_keep_aliases_defaults_and_outer_unknown_rules() {
    let value = Flat {
        value: 3,
        header: Header {
            id: 2,
            label: String::new(),
        },
    };
    check("<root old='2'><value>3</value></root>", &value);
    check(
        "<root old='2'><value>3</value><extra>x</extra></root>",
        &Outer {
            inner: value,
            extra: "x".into(),
        },
    );
    check(
        "<root><Named old='2'><value>3</value></Named></root>",
        &FlatVariant::Named {
            header: Header {
                id: 2,
                label: String::new(),
            },
            value: 3,
        },
    );
    for xml in [
        "<root id='1' old='2'><value>3</value></root>",
        "<root><value>3</value><unexpected/></root>",
        "<root extra='1'><value>3</value></root>",
    ] {
        assert!(Flat::from_xml(xml).is_err());
        assert!(
            <Flat as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
                xml
            ))
            .is_err()
        );
    }
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Generic<T> {
    #[xml(flatten)]
    header: T,
    value: u32,
}

#[test]
fn flatten_supports_generic_contained_schemas() {
    check(
        "<root><value>1</value></root>",
        &Generic {
            header: Header::default(),
            value: 1,
        },
    );
    let unknown = "<root><value>1</value><unexpected/></root>";
    assert!(Generic::<Header>::from_xml(unknown).is_err());
    assert!(
        <Generic<Header> as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(unknown)
        )
        .is_err()
    );
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct MapFields {
    #[xml(alias = "old")]
    known: u32,
    #[xml(flatten)]
    rest: BTreeMap<String, u32>,
}

#[test]
fn flattened_maps_route_unknown_names_and_reject_dynamic_collisions() {
    let value = MapFields {
        known: 1,
        rest: [("extra".into(), 2)].into(),
    };
    check("<root><old>1</old><extra>2</extra></root>", &value);
    for xml in [
        "<root><known>1</known><extra>2</extra><extra>3</extra></root>",
        "<root><known>1</known><extra>bad</extra></root>",
    ] {
        assert!(MapFields::from_xml(xml).is_err());
        assert!(
            <MapFields as serialization::FromXmlEvents>::from_events(
                &mut StringEventReader::from_str(xml)
            )
            .is_err()
        );
    }
    let value = MapFields {
        known: 1,
        rest: [("known".into(), 2)].into(),
    };
    assert!(value.to_xml_element_string(XmlName::new("root")).is_err());
    assert!(value.to_xml_document(XmlName::new("root")).is_err());
    let mut encoder = value.element_encoder(XmlName::new("root"));
    let rejected = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break false,
            Err(_) => break true,
        }
    };
    assert!(rejected);
    let value = MapFields {
        known: 1,
        rest: [("ab".into(), 1234)].into(),
    };
    let limits = serialization::Limits::default().with_scalar_bytes(3);
    let mut encoder = value.element_encoder_with_limits(XmlName::new("root"), limits);
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            end => break end.unwrap_err(),
        }
    };
    assert!(matches!(
        error.cause(),
        serialization::Error::LimitExceeded {
            limit: serialization::Limit::ScalarBytes,
            ..
        }
    ));
    assert_eq!(
        error.path().collect::<Vec<_>>(),
        [
            &serialization::PathSegment::Field("rest".into()),
            &serialization::PathSegment::Index(0)
        ]
    );
}

#[derive(Debug, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(deny_unknown)]
struct Captured {
    #[xml(attribute)]
    id: u32,
    #[xml(catch_all = "attributes")]
    attributes: serialization::UnknownAttributes,
    #[xml(catch_all = "children")]
    children: serialization::UnknownChildren,
    #[xml(catch_all = "text")]
    text: serialization::UnknownText,
}

fn inspect_capture(value: &Captured) {
    assert_eq!(value.id, 2);
    assert_eq!(value.attributes.0.len(), 1);
    assert_eq!(value.attributes.0[0].0.as_name().local, "flag");
    assert_eq!(
        value.attributes.0[0].0.as_name().namespace,
        Some("urn:extra")
    );
    assert_eq!(value.attributes.0[0].1, "x");
    assert_eq!(value.children.0.len(), 1);
    assert_eq!(value.children.0[0].name().namespace, Some("urn:extra"));
    assert!(
        value.children.0[0]
            .events()
            .any(|event| matches!(event.kind(),EventKind::Comment(text) if text=="c"))
    );
    assert_eq!(value.text.0, "leadtail");
}

#[test]
fn explicit_capture_keeps_names_and_child_content_under_limits() {
    let xml = "<root id='2' xmlns:q='urn:extra' q:flag='x'>lead<q:extra><![CDATA[v]]><!--c--></q:extra>tail</root>";
    let value = Captured::from_xml(xml).unwrap();
    inspect_capture(&value);
    inspect_capture(
        &<Captured as serialization::FromXmlEvents>::from_events(&mut StringEventReader::from_str(
            xml,
        ))
        .unwrap(),
    );
    inspect_capture(
        &Captured::from_xml(value.to_xml_element_string(XmlName::new("root")).unwrap()).unwrap(),
    );
    let doc = value.to_xml_document(XmlName::new("root")).unwrap();
    inspect_capture(&Captured::from_xml_element(doc.document_element().unwrap()).unwrap());
    let mut encoder = value.encoder(XmlName::new("root"));
    let mut decoder = Captured::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    inspect_capture(&decoder.finish().unwrap());
    let limits = serialization::Limits::default().with_buffered_bytes(0);
    assert!(Captured::from_xml_with_limits(xml, limits).is_err());
}

fn empty_header(value: &Header) -> bool {
    value.id == 0 && value.label.is_empty()
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct DefaultFlat {
    value: u32,
    #[xml(flatten, default, skip_if = "empty_header")]
    header: Header,
}

#[test]
fn missing_flattened_values_use_defaults_and_can_be_omitted() {
    check(
        "<root><value>1</value></root>",
        &DefaultFlat {
            value: 1,
            header: Header::default(),
        },
    );
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct FirstNamespace {
    #[xml(attribute, namespace = "urn:a", prefix = "p")]
    first: u32,
}
#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct SecondNamespace {
    #[xml(attribute, namespace = "urn:a", prefix = "p")]
    second: u32,
}
#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct Namespaces {
    #[xml(flatten)]
    first: FirstNamespace,
    #[xml(flatten)]
    second: SecondNamespace,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct QualifiedMap {
    #[xml(flatten)]
    entries: BTreeMap<serialization::OwnedName, u32>,
}

#[test]
fn flattened_namespaces_merge_without_losing_expanded_names() {
    check(
        "<root xmlns:other='urn:a' other:first='1' other:second='2'/>",
        &Namespaces {
            first: FirstNamespace { first: 1 },
            second: SecondNamespace { second: 2 },
        },
    );
    let key = serialization::OwnedName::new(XmlName {
        local: "key",
        namespace: Some("urn:keys"),
        prefix: Some("k"),
    });
    check(
        "<root xmlns:q='urn:keys'><q:key>3</q:key></root>",
        &QualifiedMap {
            entries: [(key, 3)].into(),
        },
    );
}

static DEFAULT_CALLS: AtomicUsize = AtomicUsize::new(0);
fn container_default() -> ContainerDefault {
    DEFAULT_CALLS.fetch_add(1, Ordering::SeqCst);
    ContainerDefault {
        value: 7,
        header: Header {
            id: 3,
            label: "default".into(),
        },
    }
}
#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
#[xml(default = "container_default")]
struct ContainerDefault {
    value: u32,
    #[xml(flatten)]
    header: Header,
}

#[test]
fn flattened_container_defaults_are_constructed_once() {
    DEFAULT_CALLS.store(0, Ordering::SeqCst);
    let value = ContainerDefault::from_xml("<root/>").unwrap();
    assert_eq!(value.value, 7);
    assert_eq!(value.header.id, 3);
    assert_eq!(DEFAULT_CALLS.load(Ordering::SeqCst), 1);
    DEFAULT_CALLS.store(0, Ordering::SeqCst);
    let event = <ContainerDefault as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str("<root/>"),
    )
    .unwrap();
    assert_eq!(event, value);
    assert_eq!(DEFAULT_CALLS.load(Ordering::SeqCst), 1);
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct HashFields {
    known: u32,
    #[xml(flatten)]
    rest: HashMap<String, u32, BuildHasherDefault<DefaultHasher>>,
}

#[test]
fn flattened_hash_maps_need_no_event_buffer() {
    let xml = "<root><known>1</known><extra>2</extra></root>";
    let value = HashFields {
        known: 1,
        rest: iter::once(("extra".into(), 2)).collect(),
    };
    check(xml, &value);
    let limits = serialization::Limits::default().with_buffered_bytes(0);
    assert_eq!(
        HashFields::from_xml_with_limits(xml, limits).unwrap(),
        value
    );
    let mut reader = StringEventReader::from_str(xml);
    assert_eq!(
        <HashFields as serialization::FromXmlEvents>::from_events_with_limits(&mut reader, limits)
            .unwrap(),
        value
    );
    let qualified = "<root xmlns:q='urn:keys'><known>1</known><q:extra>2</q:extra></root>";
    assert!(HashFields::from_xml(qualified).is_err());
    assert!(
        <HashFields as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(qualified)
        )
        .is_err()
    );
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct ConflictingNamespace {
    #[xml(attribute, namespace = "urn:b", prefix = "p")]
    second: u32,
}

#[derive(Debug, PartialEq, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents)]
struct NamespaceConflict {
    #[xml(flatten)]
    first: FirstNamespace,
    #[xml(flatten)]
    second: ConflictingNamespace,
}

#[test]
fn conflicting_flattened_prefixes_are_explicit_output_errors() {
    let value = NamespaceConflict {
        first: FirstNamespace { first: 1 },
        second: ConflictingNamespace { second: 2 },
    };
    let xml = "<root xmlns:a='urn:a' xmlns:b='urn:b' a:first='1' b:second='2'/>";
    assert_eq!(NamespaceConflict::from_xml(xml).unwrap(), value);
    assert_eq!(
        <NamespaceConflict as serialization::FromXmlEvents>::from_events(
            &mut StringEventReader::from_str(xml)
        )
        .unwrap(),
        value
    );
    assert!(value.to_xml_element_string(XmlName::new("root")).is_err());
    assert!(value.to_xml_document(XmlName::new("root")).is_err());
    assert!(
        value
            .element_encoder(XmlName::new("root"))
            .next_event()
            .is_err()
    );
}

#[derive(Debug, FromXmlElement, FromXmlEvents)]
struct ChildCapture {
    #[xml(catch_all = "children")]
    children: serialization::UnknownChildren,
}

#[test]
fn child_capture_checks_remaining_budget_before_next_subtree_allocation() {
    let first = ChildCapture::from_xml("<root><a/></root>").unwrap();
    let budget = first.children.0[0].buffered_bytes();
    let limits = serialization::Limits::default().with_buffered_bytes(budget);
    let xml = "<root><a/><b/></root>";
    assert!(ChildCapture::from_xml_with_limits(xml, limits).is_err());
    let mut reader = StringEventReader::from_str(xml);
    let mut decoder = ChildCapture::decoder_with_limits(limits);
    let mut rejected = false;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if let Err(error) = decoder.push(&event) {
            assert!(matches!(error,Error::Context{source,..}
                if matches!(source.as_ref(),Error::LimitExceeded{limit:Limit::BufferedBytes,maximum} if *maximum==budget)));
            assert!(matches!(event.kind(),EventKind::StartElement{name,..} if name.local=="b"));
            rejected = true;
            break;
        }
    }
    assert!(rejected);
}

#[derive(Debug, FromXmlEvents, ToXmlEvents)]
struct AttributeCatchAll {
    #[xml(catch_all = "attributes")]
    attributes: serialization::UnknownAttributes,
}

#[test]
fn large_attribute_list_rejects_conflicting_namespace_prefixes() {
    let mut attributes = serialization::UnknownAttributes::new();
    for index in 0..32 {
        attributes.extend([(
            serialization::OwnedName::new(XmlName::new(&format!("a{index}"))),
            index.to_string(),
        )]);
    }
    attributes.extend([
        (
            serialization::OwnedName::new(XmlName {
                local: "first",
                prefix: Some("p"),
                namespace: Some("urn:first"),
            }),
            String::from("1"),
        ),
        (
            serialization::OwnedName::new(XmlName {
                local: "second",
                prefix: Some("p"),
                namespace: Some("urn:second"),
            }),
            String::from("2"),
        ),
    ]);
    let value = AttributeCatchAll { attributes };
    let direct_error = value
        .to_xml_string(XmlName::new("root"))
        .expect_err("conflicting prefix across >32 attributes must fail direct output");
    assert_eq!(
        direct_error.cause().to_string(),
        "conflicting namespace prefix"
    );
    let event_error = value
        .element_encoder(XmlName::new("root"))
        .next_event()
        .expect_err("conflicting prefix across >32 attributes must fail event output");
    assert_eq!(
        event_error.cause().to_string(),
        "conflicting namespace prefix"
    );
}
