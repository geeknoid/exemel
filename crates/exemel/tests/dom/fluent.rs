#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::LegacyNavigator as _;
use exemel::dom::ElementHandle;
use exemel::dom::{AttributeRef, Document, NodeAccessError};

#[test]
fn direct_document_construction_chains_attributes_and_scoped_children() {
    let mut doc = Document::new().unwrap();
    let title = String::from("Dune");
    let id = String::from("7");
    let root = doc.root().handle();
    let returned = doc
        .append_element_with("book", |book| {
            book.set_attribute(String::from("id"), id)?
                .set_attribute("language", "en")?
                .append_element_with("title", |element| {
                    element.set_attribute("language", "en")?.set_text(title)
                })?
                .append_element_with("author", |author| author.set_text("Frank Herbert"))?
                .set_attribute("edition", "first")
        })
        .unwrap();
    assert_eq!(returned.root().handle(), root);
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<book id=\"7\" language=\"en\" edition=\"first\"><title language=\"en\">Dune</title>\
         <author>Frank Herbert</author></book>"
    );
}

#[test]
fn document_and_node_views_return_the_parent_after_scoped_edits() {
    let mut doc = Document::new().unwrap();
    let root = doc.root().handle();
    assert_eq!(
        doc.root_mut()
            .append_element_with("first", |element| element.set_text("one"))
            .unwrap()
            .append_element_with("second", |element| Ok(element))
            .unwrap()
            .handle(),
        root
    );
    let first = doc.document_element().unwrap().handle();
    let mut parent = doc.edit(first).unwrap();
    assert_eq!(
        parent
            .append_element_with("child", |child| {
                child.append_element_with("leaf", |leaf| leaf.set_text("two"))
            })
            .unwrap()
            .handle(),
        first.as_node()
    );
    assert_eq!(
        doc.resolve_element(first)
            .unwrap()
            .as_node()
            .to_xml_string()
            .unwrap(),
        "<first>one<child><leaf>two</leaf></child></first>"
    );
    assert_eq!(doc.root().as_node().child_elements().count(), 2);
    assert_eq!(
        doc.root()
            .as_node()
            .child_elements()
            .last()
            .unwrap()
            .local_name(),
        "second"
    );
}

#[test]
fn attribute_setters_return_parent_or_the_same_updated_attribute() {
    let mut doc = Document::new().unwrap();
    let mut root = doc.append_element("r").unwrap();
    let root_handle = root.handle();
    assert_eq!(
        root.set_attribute("a", "one")
            .unwrap()
            .set_attribute("b", "two")
            .unwrap()
            .handle(),
        root_handle
    );
    let a = root.as_ref().attributes().next().unwrap().handle();
    let mut updated = root.set_attribute_node("a", "three").unwrap();
    assert_eq!(updated.handle(), a);
    assert_eq!(updated.parent().unwrap().handle(), root_handle);
    updated.set_value(42).unwrap();
    let b = root.set_attribute_node("b", "four").unwrap().into_handle();
    let c = root.set_attribute_node("c", "five").unwrap().into_handle();
    assert_ne!(a, b);
    assert_ne!(b, c);
    assert_eq!(
        root.as_ref()
            .attributes()
            .map(AttributeRef::handle)
            .collect::<Vec<_>>(),
        [a, b, c]
    );
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<r a=\"42\" b=\"four\" c=\"five\"></r>"
    );
}

#[test]
fn namespace_variants_preserve_attribute_identity_and_child_names() {
    let mut doc = Document::new().unwrap();
    let mut root = doc
        .append_element_ns(Some("urn:r"), Some("r"), "root")
        .unwrap();
    let root_handle = root.handle();
    let attr = root
        .set_attribute_ns_node(Some("urn:a"), Some("a"), "id", "old")
        .unwrap()
        .into_handle();
    assert_eq!(
        root.set_attribute_ns(Some("urn:a"), Some("b"), "id", "new")
            .unwrap()
            .handle(),
        root_handle
    );
    assert_eq!(
        root.set_attribute_ns_node(Some("urn:a"), Some("c"), "id", "final")
            .unwrap()
            .handle(),
        attr
    );
    root.set_attribute_node("id", "plain").unwrap();
    assert_eq!(root.as_ref().attributes().count(), 2);
    assert_eq!(
        root.append_element_ns_with(Some("urn:child"), Some("p"), "child", |child| {
            child
                .set_attribute_ns(Some("urn:attr"), Some("a"), "key", "value")?
                .set_text("content")
        })
        .unwrap()
        .handle(),
        root_handle
    );
    let attr = doc.resolve_attribute(attr).unwrap();
    assert_eq!(attr.value(), "final");
    assert_eq!(attr.namespace_uri(), Some("urn:a"));
    assert_eq!(attr.display_name(), "c:id");
    let child = doc
        .resolve_element(root_handle)
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(child.namespace_uri(), Some("urn:child"));
    assert_eq!(child.display_name(), "p:child");
    assert_eq!(child.local_name(), "child");
    assert_eq!(child.as_node().string_value(), "content");
    let attr = child.attributes().next().unwrap();
    assert_eq!(attr.namespace_uri(), Some("urn:attr"));
    assert_eq!(attr.local_name(), "key");
    assert_eq!(attr.value(), "value");
}

#[test]
fn namespace_scoped_methods_return_each_parent_kind() {
    let mut doc = Document::new().unwrap();
    let root = doc.root().handle();
    assert_eq!(
        doc.append_element_ns_with(Some("urn:r"), Some("r"), "one", |one| Ok(one))
            .unwrap()
            .root()
            .handle(),
        root
    );
    assert_eq!(
        doc.root_mut()
            .append_element_ns_with(Some("urn:r"), Some("r"), "two", |two| Ok(two))
            .unwrap()
            .handle(),
        root
    );
    assert_eq!(
        doc.root_mut()
            .into_node()
            .append_element_ns_with(Some("urn:r"), Some("r"), "three", |three| Ok(three))
            .unwrap()
            .handle(),
        root.as_node()
    );
    let names: Vec<_> = doc
        .root()
        .as_node()
        .child_elements()
        .map(|element| {
            assert_eq!(element.namespace_uri(), Some("urn:r"));
            assert!(element.display_name().starts_with("r:"));
            element.local_name().to_owned()
        })
        .collect();
    assert_eq!(names, ["one", "two", "three"]);
}

#[test]
fn text_setters_replace_children_and_keep_detached_handles_valid() {
    let mut doc = Document::new().unwrap();
    let mut root = doc.append_element("r").unwrap();
    let root_handle = root.handle();
    let original = root.append_element("old").unwrap().into_handle();
    assert_eq!(
        root.set_text("first")
            .unwrap()
            .set_attribute("id", "1")
            .unwrap()
            .handle(),
        root_handle
    );
    let first = root
        .as_ref()
        .as_node()
        .first_child()
        .unwrap()
        .as_text()
        .unwrap()
        .handle();
    let mut second = root.set_text_node("second").unwrap();
    let second_handle = second.handle();
    assert_ne!(first, second_handle);
    second.set_data("final").unwrap();
    assert_eq!(doc.resolve_text(second_handle).unwrap().data(), "final");
    assert_eq!(doc.resolve_text(first).unwrap().data(), "first");
    assert!(
        doc.resolve_text(first)
            .unwrap()
            .as_node()
            .parent()
            .is_none()
    );
    assert!(
        doc.resolve_element(original)
            .unwrap()
            .as_node()
            .parent()
            .is_none()
    );
    assert_eq!(doc.to_xml_string().unwrap(), "<r id=\"1\">final</r>");
}

#[test]
fn closure_errors_propagate_without_rolling_back_completed_edits() {
    let mut doc = Document::new().unwrap();
    let error = doc
        .append_element_with("r", |root| {
            root.set_attribute("id", "1")?
                .append_element_with("kept", |child| child.set_text("before"))?
                .append_element_with("failed", |child| {
                    child.set_attribute("partial", "yes")?;
                    Err(NodeAccessError::InvalidMetadata)
                })?
                .append_element_with("unreachable", |child| Ok(child))
        })
        .unwrap_err();
    assert_eq!(error, NodeAccessError::InvalidMetadata);
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<r id=\"1\"><kept>before</kept><failed partial=\"yes\"></failed></r>"
    );
    let error = doc
        .root_mut()
        .append_element_with("also-kept", |_element| Err(NodeAccessError::NoParent))
        .unwrap_err();
    assert_eq!(error, NodeAccessError::NoParent);
    assert_eq!(doc.root().as_node().child_elements().count(), 2);
}

#[test]
fn non_container_rejection_does_not_call_the_closure() {
    let mut doc = Document::new().unwrap();
    let text = doc
        .append_element("r")
        .unwrap()
        .append_text("text")
        .unwrap()
        .into_handle();
    let before = doc.to_xml_string().unwrap();
    let mut called = false;
    assert_eq!(
        doc.edit(text)
            .unwrap()
            .append_element_with("invalid", |element| {
                called = true;
                Ok(element)
            })
            .unwrap_err(),
        NodeAccessError::NotContainer
    );
    assert!(!called);
    assert_eq!(doc.to_xml_string().unwrap(), before);
}

#[test]
fn edits_construct_complete_document() {
    let mut doc = Document::new().unwrap();
    doc.append_element_with("book", |book| {
        book.set_attribute("id", "a")?.set_text("Dune")
    })
    .unwrap();

    assert_eq!(doc.declaration(), None);
    let book = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        doc.resolve(book)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("id")
            .as_deref(),
        Some("a")
    );
    assert_eq!(doc.string_value(book), "Dune");
}

#[test]
fn edits_append_iterator_items_in_order() {
    struct Person {
        name: String,
    }

    let people = [
        Person {
            name: String::from("Ada"),
        },
        Person {
            name: String::from("Lin"),
        },
    ];
    let mut doc = Document::new().unwrap();
    doc.append_element_with("report", |report| {
        report.set_attribute("generated", "now")?;
        for person in &people {
            report.append_element_with("person", |element| element.set_text(&person.name))?;
        }
        Ok(report)
    })
    .unwrap();

    assert_eq!(
        doc.document_element()
            .unwrap()
            .as_node()
            .to_xml_string()
            .unwrap(),
        r#"<report generated="now"><person>Ada</person><person>Lin</person></report>"#
    );
}
