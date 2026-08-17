use exemel::dom::Document;
use exemel::model::XmlName;
use exemel::serialization;
use exemel::serialization::{FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement)]
#[xml(deny_unknown, rename = "Root", namespace = "urn:root", prefix = "r")]
struct Item<T>
where
    T: Clone,
{
    #[xml(attribute, rename = "id")]
    id_value: Option<String>,
    #[xml(text)]
    body: String,
    values: Vec<u32>,
    #[xml(nested, namespace = "urn:child", prefix = "c")]
    child: T,
}

#[test]
fn field_modes_and_container_options_round_trip() -> Result<(), Box<dyn Error>> {
    let value = Item {
        id_value: Some("a&b".into()),
        body: "before & after".into(),
        values: vec![3, 5],
        child: 7_u32,
    };
    let xml = value.to_xml_element_string(XmlName::new("ignored"))?;
    let document = Document::parse(StringEventReader::from_str(&xml))?;
    let root = document.document_element().ok_or("missing root")?;
    assert_eq!(root.local_name(), "Root");
    assert_eq!(root.namespace_uri(), Some("urn:root"));
    assert_eq!(root.attribute("id").as_deref(), Some("a&b"));
    let children: Vec<_> = root
        .as_node()
        .child_elements()
        .map(|child| {
            (
                child.local_name().to_owned(),
                child.namespace_uri().map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        children,
        [
            ("values".into(), None),
            ("values".into(), None),
            ("child".into(), Some("urn:child".into())),
        ]
    );
    assert_eq!(Item::<u32>::from_xml(&xml)?, value);
    Ok(())
}

#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement)]
struct Generic<T> {
    #[xml(attribute)]
    scalar: T,
    #[xml(nested)]
    nested: T,
    #[xml(attribute, namespace = "urn:a", prefix = "a")]
    first: String,
    #[xml(attribute, namespace = "urn:a", prefix = "a")]
    again: String,
    #[xml(attribute, namespace = "urn:a", prefix = "b")]
    second: String,
}

#[test]
fn generic_field_bounds_and_namespace_bindings_work_together() -> Result<(), Box<dyn Error>> {
    let value = Generic {
        scalar: 11_u32,
        nested: 13,
        first: "one".into(),
        again: "two".into(),
        second: "three".into(),
    };
    let xml = value.to_xml_element_string(XmlName::new("root"))?;
    let document = Document::parse(StringEventReader::from_str(&xml))?;
    let root = document.document_element().ok_or("missing root")?;
    for (local, expected) in [("first", "one"), ("again", "two"), ("second", "three")] {
        assert_eq!(
            root.attribute_ns(Some("urn:a"), local).as_deref(),
            Some(expected)
        );
    }
    assert_eq!(Generic::<u32>::from_xml(&xml)?, value);
    Ok(())
}

#[derive(Debug, FromXmlElement)]
#[xml(deny_unknown)]
struct StrictAttributes {
    #[xml(attribute)]
    id: u8,
}

#[derive(FromXmlElement)]
struct PermissiveAttributes {
    #[xml(attribute)]
    id: u8,
}

#[test]
fn attribute_only_structs_apply_the_unknown_child_policy() -> Result<(), Box<dyn Error>> {
    let xml = "<root id='7'><unexpected/></root>";
    assert!(matches!(
        StrictAttributes::from_xml(xml).expect_err("unknown child").cause(),
        serialization::Error::UnknownField(name) if name == "unknown element unexpected"
    ));
    assert_eq!(PermissiveAttributes::from_xml(xml)?.id, 7);
    assert_eq!(StrictAttributes::from_xml("<root id='7'/>")?.id, 7);
    Ok(())
}

#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
struct StreamGeneric<T> {
    #[xml(attribute)]
    optional: Option<u32>,
    #[xml(attribute, namespace = "urn:a", prefix = "a")]
    first: T,
    #[xml(attribute, namespace = "urn:a", prefix = "a")]
    second: T,
    #[xml(text)]
    body: String,
    #[xml(nested)]
    nested: T,
    values: Vec<String>,
}

#[test]
fn streaming_optional_attributes_generic_fields_and_repeated_values_work_together()
-> Result<(), Box<dyn Error>> {
    for optional in [None, Some(11)] {
        let value = StreamGeneric {
            optional,
            first: 3_u32,
            second: 5,
            body: "before & after".into(),
            nested: 7,
            values: vec!["one".into(), "two & three".into()],
        };
        let xml = value.to_xml_string(XmlName::new("root"))?;
        let document = Document::parse(StringEventReader::from_str(&xml))?;
        let root = document.document_element().ok_or("missing root")?;
        assert_eq!(root.attribute("optional").is_some(), optional.is_some());
        assert_eq!(
            root.attribute_ns(Some("urn:a"), "first").as_deref(),
            Some("3")
        );
        assert_eq!(
            root.attribute_ns(Some("urn:a"), "second").as_deref(),
            Some("5")
        );
        assert_eq!(StreamGeneric::<u32>::from_xml_str(&xml)?, value);
    }
    Ok(())
}
