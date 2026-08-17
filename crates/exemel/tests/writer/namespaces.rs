//! Namespace declarations and namespace validation for written elements and attributes.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::ErrorCategory;
use exemel::model::{EventKind, NamespaceBinding, XmlEvent, XmlName};
use exemel::stream::WriterOptions;
use exemel::stream::adapters::StringEventReader;
use std::num::NonZero;

#[test]
fn borrowed_names_declare_namespaces_and_reset_an_inherited_default() {
    use exemel::model::Attribute;
    use exemel::stream::adapters::BytesWriter;

    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let options = WriterOptions::new()
        .with_fragments(true)
        .with_write_declaration(false);
    let mut writer = BytesWriter::with_options(options, &memory);
    let root = XmlName {
        local: "root",
        namespace: Some("urn:root"),
        prefix: None,
    };
    let plain = XmlName::new("plain");
    let leaf = XmlName {
        local: "leaf",
        namespace: Some("urn:leaf"),
        prefix: Some("p"),
    };
    let value = String::from("borrowed & unchanged");
    let attributes = [Attribute {
        name: XmlName {
            local: "id",
            namespace: Some("urn:attributes"),
            prefix: Some("a"),
        },
        value: &value,
    }];
    writer.push(&XmlEvent::start_element(root)).unwrap();
    writer.push(&XmlEvent::start_element(plain)).unwrap();
    writer.push(&XmlEvent::end_element(plain)).unwrap();
    for _ in 0..2 {
        let event = XmlEvent::start_element(leaf)
            .with_attributes(&attributes)
            .unwrap();
        let EventKind::StartElement {
            attributes: view, ..
        } = event.kind()
        else {
            unreachable!();
        };
        assert_eq!(view.iter().next().unwrap().value.as_ptr(), value.as_ptr());
        writer.push(&event).unwrap();
        writer.push(&XmlEvent::end_element(leaf)).unwrap();
    }
    writer.push(&XmlEvent::end_element(root)).unwrap();
    let xml = writer.finish_string().unwrap();
    assert!(xml.contains("<plain xmlns=\"\">"));
    let document = roxmltree::Document::parse(&xml).unwrap();
    let root = document.root_element();
    assert_eq!(root.tag_name().namespace(), Some("urn:root"));
    let children: Vec<_> = root
        .children()
        .filter(roxmltree::Node::is_element)
        .collect();
    assert_eq!(children[0].tag_name().namespace().unwrap_or_default(), "");
    for child in &children[1..] {
        assert_eq!(child.tag_name().namespace(), Some("urn:leaf"));
        assert_eq!(
            child.attribute(("urn:attributes", "id")),
            Some(value.as_str())
        );
    }
    let mut reader = StringEventReader::from_str(&xml);
    let mut plain_elements = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { name, .. } = event.unwrap().kind()
            && name.local == "plain"
        {
            assert_eq!(name.namespace, None);
            plain_elements += 1;
        }
    }
    assert_eq!(plain_elements, 1);
}

#[test]
fn conflicting_namespace_declarations_and_unprefixed_namespaced_attributes_fail() {
    use exemel::model::Attribute;
    use exemel::stream::adapters::BytesWriter;

    let memory = FixedBlockMemory::new(NonZero::new(7).unwrap());
    let options = WriterOptions::new().with_fragments(true);
    for prefix in [None, Some("p")] {
        let name = XmlName {
            local: "root",
            namespace: Some("urn:expected"),
            prefix,
        };
        let namespaces = [NamespaceBinding {
            prefix,
            uri: "urn:conflicting",
        }];
        let event = XmlEvent::start_element(name)
            .with_namespaces(&namespaces)
            .unwrap();
        let mut writer = BytesWriter::with_options(options.clone(), &memory);
        let error = writer.push(&event).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(writer.failure(), Some(&error));
        assert_eq!(writer.finish_bytes().unwrap_err(), error);
    }
    let attributes = [Attribute {
        name: XmlName {
            local: "id",
            namespace: Some("urn:attributes"),
            prefix: None,
        },
        value: "one",
    }];
    let event = XmlEvent::start_element(XmlName::new("root"))
        .with_attributes(&attributes)
        .unwrap();
    let mut writer = BytesWriter::with_options(options, &memory);
    assert_eq!(
        writer.push(&event).unwrap_err().category(),
        ErrorCategory::InvalidInput
    );
}

#[test]
fn wide_attribute_sets_distinguish_prefix_aliases_from_distinct_namespaces() {
    use exemel::model::Attribute;
    use exemel::stream::adapters::BytesWriter;

    let memory = FixedBlockMemory::new(NonZero::new(7).unwrap());
    let options = WriterOptions::new()
        .with_fragments(true)
        .with_write_declaration(false);
    let names = (0..33)
        .map(|index| format!("field{index}"))
        .collect::<Vec<_>>();
    for duplicate in [false, true] {
        let mut attributes = names
            .iter()
            .map(|name| Attribute {
                name: XmlName::new(name),
                value: "value",
            })
            .collect::<Vec<_>>();
        attributes.extend([
            Attribute {
                name: XmlName {
                    local: "shared",
                    namespace: Some("urn:first"),
                    prefix: Some("a"),
                },
                value: "first",
            },
            Attribute {
                name: XmlName {
                    local: "shared",
                    namespace: Some(if duplicate { "urn:first" } else { "urn:second" }),
                    prefix: Some("b"),
                },
                value: "second",
            },
        ]);
        let event = XmlEvent::start_element(XmlName::new("root"))
            .with_attributes(&attributes)
            .unwrap();
        let mut writer = BytesWriter::with_options(options.clone(), &memory);
        if duplicate {
            let error = writer.push(&event).unwrap_err();
            assert_eq!(
                error.context(),
                Some("duplicate attribute: two attributes on one element share an expanded name")
            );
            assert_eq!(writer.failure(), Some(&error));
            assert_eq!(writer.finish_bytes().unwrap_err(), error);
        } else {
            writer.push(&event).unwrap();
            writer
                .push(&XmlEvent::end_element(XmlName::new("root")))
                .unwrap();
            let xml = writer.finish_string().unwrap();
            let document = roxmltree::Document::parse(&xml).unwrap();
            let root = document.root_element();
            assert_eq!(root.attributes().len(), 35);
            assert_eq!(root.attribute(("urn:first", "shared")), Some("first"));
            assert_eq!(root.attribute(("urn:second", "shared")), Some("second"));
        }
    }
}
