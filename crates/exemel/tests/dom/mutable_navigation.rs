#![expect(clippy::unwrap_used, reason = "test assertions")]

use exemel::dom::{Document, ElementMut, ElementRef, NodeAccessError, NodeMut};
use exemel::model::NodeKind;

fn document() -> Document {
    let mut doc = Document::new().unwrap();
    let mut root = doc.root_mut();
    let mut element = root.append_element("r").unwrap();
    element
        .append_element("a")
        .unwrap()
        .append_text("one")
        .unwrap();
    element
        .append_element("b")
        .unwrap()
        .append_text("two")
        .unwrap();
    doc
}

#[test]
fn reborrows_release_the_parent_and_consuming_moves_preserve_absent_position() {
    let mut doc = document();
    let mut root = doc.root_mut();
    {
        let mut element = root.first_child().unwrap().into_element().unwrap();
        element.first_child().unwrap().set_value("changed").unwrap();
        assert_eq!(
            element
                .as_ref()
                .as_node()
                .first_child()
                .unwrap()
                .string_value(),
            "changed"
        );
        element.last_child().unwrap().set_value("last").unwrap();
    };
    let root = root.into_parent().unwrap_err();
    let element = root.into_first_child().unwrap().into_element().unwrap();
    let first = element.into_first_child().unwrap();
    let first = first.into_prev_sibling().unwrap_err();
    assert_eq!(first.as_ref().local_name(), Some("a"));
    let last = first.into_next_sibling().unwrap();
    assert_eq!(last.as_ref().local_name(), Some("b"));
    let last = last.into_next_sibling().unwrap_err();
    let element = last.into_parent().unwrap();
    assert_eq!(element.as_ref().local_name(), Some("r"));
}

#[test]
fn attribute_navigation_keeps_attribute_and_owner_kinds() {
    let mut doc = document();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    root.set_attribute("a", "1").unwrap();
    root.set_attribute("b", "2").unwrap();
    {
        let mut first = root.first_attribute().unwrap();
        first.set_value("first").unwrap();
        first.next_attribute().unwrap().set_value("second").unwrap();
        let owner: ElementMut<'_> = first.parent().unwrap();
        assert_eq!(owner.as_ref().local_name(), "r");
    };
    let first = root.first_attribute().unwrap();
    let last = first.into_next_attribute().unwrap();
    let last = last.into_next_attribute().unwrap_err();
    let owner: ElementMut<'_> = last.into_parent().unwrap();
    assert_eq!(owner.as_ref().attribute("a").as_deref(), Some("first"));
    assert_eq!(owner.as_ref().attribute("b").as_deref(), Some("second"));
}

#[test]
fn detached_positions_keep_children_but_lose_parent_and_siblings() {
    let mut doc = document();
    let mut root = doc.root_mut().into_node();
    assert_eq!(root.detach(), Err(NodeAccessError::NoParent));
    let mut element = root.into_first_child().unwrap();
    let mut first = element.first_child().unwrap();
    first.detach().unwrap();
    assert!(first.parent().is_none());
    assert!(first.next_sibling().is_none());
    assert!(first.prev_sibling().is_none());
    let first = first.into_parent().unwrap_err();
    assert_eq!(
        first.into_first_child().unwrap().as_ref().string_value(),
        "one"
    );
    assert_eq!(
        element.as_ref().first_child().unwrap().local_name(),
        Some("b")
    );
}

#[test]
fn snapshot_descendant_visitors_survive_detachment_and_ignore_insertions() {
    let mut doc = document();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    let mut seen = Vec::new();
    root.for_each_descendant(|mut node| {
        seen.push(node.as_ref().local_name().unwrap_or("#text").to_owned());
        if node.as_ref().local_name() == Some("a") {
            for _ in 0..64 {
                node.append_element("inserted").unwrap();
            }
            node.detach().unwrap();
        } else if node.as_ref().kind() == NodeKind::Text {
            node.set_value("visited").unwrap();
        }
    });
    assert_eq!(seen, ["a", "#text", "b", "#text"]);
    assert_eq!(root.as_ref().as_node().string_value(), "visited");
}

#[test]
fn snapshot_children_are_visited_once_after_reparenting() {
    let mut doc = document();
    let b = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .nth(1)
        .unwrap()
        .handle();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    let mut names = Vec::new();
    root.for_each_child(|mut node| {
        names.push(node.as_ref().local_name().unwrap().to_owned());
        if node.as_ref().local_name() == Some("a") {
            node.append_child(b).unwrap();
        }
    });
    assert_eq!(names, ["a", "b"]);
    assert_eq!(root.as_ref().as_node().children().count(), 1);
    assert_eq!(
        root.as_ref()
            .as_node()
            .first_child()
            .unwrap()
            .children()
            .count(),
        2
    );
}

#[test]
fn retained_positions_support_checked_insertion_replacement_and_reparenting() {
    let mut doc = document();
    let inserted = doc.create_element("inserted").unwrap().into_handle();
    let replacement = doc.create_element("replacement").unwrap().into_handle();
    let foreign = document().document_element().unwrap().handle();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    let root_handle = root.handle();
    let mut first = root.first_child().unwrap();
    assert_eq!(
        first.append_child(foreign),
        Err(NodeAccessError::InvalidHandle)
    );
    assert_eq!(first.append_child(root_handle), Err(NodeAccessError::Cycle));
    first.insert_after(inserted).unwrap();
    let mut inserted: NodeMut<'_> = first.into_next_sibling().unwrap();
    assert_eq!(inserted.as_ref().local_name(), Some("inserted"));
    inserted.replace_with(replacement).unwrap();
    assert!(inserted.parent().is_none());
    assert_eq!(
        root.as_ref()
            .as_node()
            .child_elements()
            .map(ElementRef::local_name)
            .collect::<Vec<_>>(),
        ["a", "replacement", "b"]
    );
}

#[test]
fn mutable_view_stores_a_borrow_and_compact_local_identity() {
    assert_eq!(size_of::<NodeMut<'_>>(), 2 * size_of::<usize>());
}

#[test]
fn fallible_visitors_stop_and_preserve_completed_edits() {
    let mut doc = document();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    let mut seen = 0;
    let result = root.try_for_each_child(|mut node| {
        seen += 1;
        node.set_value("edited")?;
        Err(NodeAccessError::Cycle)
    });
    assert_eq!(result, Err(NodeAccessError::Cycle));
    assert_eq!(seen, 1);
    assert_eq!(root.as_ref().as_node().string_value(), "editedtwo");
    let mut descendants = 0;
    let result = root.try_for_each_descendant(|_| {
        descendants += 1;
        Err(NodeAccessError::NoParent)
    });
    assert_eq!(result, Err(NodeAccessError::NoParent));
    assert_eq!(descendants, 1);
}

#[test]
fn attributes_do_not_move_into_namespace_or_content_chains() {
    let mut doc = document();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    root.set_attribute("only", "value").unwrap();
    let mut attribute = root.first_attribute().unwrap().into_node();
    assert!(attribute.first_child().is_none());
    assert!(attribute.last_child().is_none());
    assert!(attribute.next_sibling().is_none());
    assert!(attribute.prev_sibling().is_none());
    let mut attribute = attribute.into_next_sibling().unwrap_err();
    attribute.detach().unwrap();
    let attribute = attribute.into_attribute().unwrap();
    let attribute = attribute.into_parent().unwrap_err();
    assert_eq!(attribute.as_ref().local_name(), "only");
}

#[test]
fn create_siblings_and_replace_subtrees_without_retaining_positions() {
    let mut doc = document();
    let mut root = doc
        .root_mut()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    let mut names = Vec::new();
    root.for_each_child(|mut node| {
        names.push(node.as_ref().local_name().unwrap().to_owned());
        node.insert_element_before("before").unwrap();
        node.insert_element_after("after").unwrap();
        node.replace_with_element("replacement")
            .unwrap()
            .append_text("new")
            .unwrap();
        assert!(node.parent().is_none());
    });
    assert_eq!(names, ["a", "b"]);
    assert_eq!(root.as_ref().as_node().string_value(), "newnew");
    assert_eq!(
        root.as_ref()
            .as_node()
            .child_elements()
            .map(ElementRef::local_name)
            .collect::<Vec<_>>(),
        [
            "before",
            "replacement",
            "after",
            "before",
            "replacement",
            "after"
        ]
    );
}

#[test]
fn relative_creation_rejects_root_and_detached_anchors() {
    let mut doc = document();
    let mut root = doc.root_mut().into_node();
    assert_eq!(
        root.insert_element_after("invalid").unwrap_err(),
        NodeAccessError::NotContentNode
    );
    let mut element = root.into_first_child().unwrap().into_element().unwrap();
    element.detach();
    assert_eq!(
        element.insert_element_before("invalid").unwrap_err(),
        NodeAccessError::NoParent
    );
    assert_eq!(
        element.replace_with_element("invalid").unwrap_err(),
        NodeAccessError::NoParent
    );
}

#[test]
fn copied_documents_have_independent_edit_positions() {
    let source = document();
    let source_element = source.document_element().unwrap().handle();
    let mut destination = Document::new().unwrap();
    let copied_root = destination.append_document(&source).unwrap();
    let mut copied = destination
        .edit_document(copied_root)
        .unwrap()
        .into_first_child()
        .unwrap()
        .into_element()
        .unwrap();
    copied.first_child().unwrap().set_value("copied").unwrap();
    assert_eq!(copied.as_ref().as_node().string_value(), "copiedtwo");
    assert_eq!(
        source.document_element().unwrap().as_node().string_value(),
        "onetwo"
    );
    assert_eq!(
        destination.edit_element(source_element).unwrap_err(),
        NodeAccessError::InvalidHandle
    );
}

#[test]
fn text_creation_returns_scoped_edit_views() {
    let mut doc = Document::new().unwrap();
    let mut root = doc.root_mut();
    let mut element = root.append_element("r").unwrap();
    element
        .append_text("initial")
        .unwrap()
        .set_data("appended")
        .unwrap();
    assert_eq!(element.as_ref().as_node().string_value(), "appended");
    element
        .set_text_node("replacement")
        .unwrap()
        .set_data("edited")
        .unwrap();
    assert_eq!(element.as_ref().as_node().string_value(), "edited");
}
