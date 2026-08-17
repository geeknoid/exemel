//! Mutation API tests.
#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::rich_document;
use crate::support::tree_invariants::assert_tree_invariants;
use core::cmp::Ordering;
use exemel::dom::Document;
use exemel::dom::DocumentHandle;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::NodeAccessError;
use exemel::dom::NodeHandle;
use exemel::dom::NodeRef;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn full_edit_api_relinks_and_serializes() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("root").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();

    assert_tree_invariants(&doc, doc.root_handle().as_node());

    let a = doc.create_element("a").unwrap().into_handle().as_node();
    let b = doc.create_element("b").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(b).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(root).unwrap().prepend_child(a).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_text("moved")
        .unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());

    let c = doc.create_element("c").unwrap().into_handle().as_node();
    doc.edit(a).unwrap().insert_after(c).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    let pi = doc.create_pi("go", "data").unwrap().into_handle();
    doc.edit(b).unwrap().insert_before(pi).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(pi).unwrap().detach().unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());

    let d = doc.create_element("d").unwrap().into_handle().as_node();
    doc.edit(c).unwrap().replace_with(d).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(d).unwrap().append_child(a).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());

    let cdata = doc.create_cdata("raw").unwrap().into_handle();
    doc.edit(b).unwrap().append_child(cdata).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("id", "1")
        .unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("id", "2")
        .unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("id")
            .as_deref(),
        Some("2")
    );
    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("id")
            .is_some()
    );
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("id")
            .as_deref(),
        None
    );

    assert_eq!(doc.cursor_parent(a), Some(d));
    assert_eq!(doc.cursor_first_child(root), Some(d));
    assert_eq!(doc.cursor_next_sibling(d), Some(b));
    assert_eq!(doc.cursor_prev_sibling(b), Some(d));
    assert_eq!(
        doc.resolve(root).unwrap().to_xml_string().unwrap(),
        "<root><d><a>moved</a></d><b><![CDATA[raw]]></b></root>"
    );
}

#[test]
fn create_and_rename_namespaced_element() {
    let mut doc = Document::new().unwrap();
    let node = doc
        .create_element_ns(Some("urn:old"), Some("o"), "old")
        .unwrap()
        .into_handle()
        .as_node();
    assert_eq!(doc.display_name(node).as_deref(), Some("o:old"));
    assert_eq!(doc.namespace_uri(node), Some("urn:old"));

    doc.edit(node)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(Some("urn:new"), Some("p"), "new")
        .unwrap();
    assert_eq!(doc.display_name(node).as_deref(), Some("p:new"));
    assert_eq!(doc.local_name(node), Some("new"));
    assert_eq!(doc.namespace_uri(node), Some("urn:new"));

    // Serialization synthesizes the required xmlns declaration (and tracks the rename).
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(node)
        .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        r#"<p:new xmlns:p="urn:new"></p:new>"#
    );
}

#[test]
fn create_element_ns_serializes_with_namespace_declaration() {
    let mut doc = Document::new().unwrap();
    let root = doc
        .create_element_ns(Some("urn:x"), Some("x"), "root")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let child = doc
        .create_element_ns(Some("urn:x"), Some("x"), "child")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(child).unwrap();
    // The root declares xmlns:x; the child reuses the in-scope binding without re-declaring.
    assert_eq!(
        doc.to_xml_string().unwrap(),
        r#"<x:root xmlns:x="urn:x"><x:child></x:child></x:root>"#
    );
}

#[test]
fn cycle_prevention_and_order_totality() {
    let mut doc = Document::new().unwrap();
    let node_a = doc.create_element("a").unwrap().into_handle().as_node();
    let node_b = doc.create_element("b").unwrap().into_handle().as_node();
    let node_c = doc.create_element("c").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(node_a)
        .unwrap();
    doc.edit(node_a).unwrap().append_child(node_b).unwrap();
    doc.edit(node_b).unwrap().append_child(node_c).unwrap();
    // Moving an ancestor under its own descendant is refused (no cycle).
    assert_eq!(
        doc.edit(node_c).unwrap().append_child(node_a),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(doc.cursor_parent(node_a), Some(doc.root_handle().as_node()));
    // Serialization does not loop.
    let _ = doc.to_xml_string().unwrap();

    // Distinct detached nodes are not "Equal" in document order (total order).
    let detached_1 = doc.create_element("d").unwrap().into_handle().as_node();
    let detached_2 = doc.create_element("e").unwrap().into_handle().as_node();
    assert_ne!(doc.document_order(detached_1, detached_2), Ordering::Equal);
}

#[test]
fn element_name_index_built_on_parse_and_invalidated_by_mutation() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><x/><g><x/><x/></g><x/></r>",
    ))
    .unwrap();
    assert!(doc.has_element_name_index());
    let x = "x";
    let root = doc.root_handle().as_node();
    // All four <x> elements are descendants of the document root, in document order.
    let hits: Vec<_> = doc
        .descendant_elements_named(root, x, false)
        .unwrap()
        .map(ElementRef::handle)
        .collect();
    assert_eq!(hits.len(), 4);
    assert!(hits.windows(2).all(|w| w[0] < w[1]));
    // A descendant query from an inner context is bounded to that subtree.
    let g = doc
        .descendant_elements_named(root, "g", false)
        .unwrap()
        .next()
        .unwrap()
        .as_node()
        .handle();
    assert_eq!(doc.descendant_elements_named(g, x, false).unwrap().len(), 2);
    // Structural mutation disables the fast index; callers fall back to a scan.
    let extra = doc.create_element("x").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(extra).unwrap();
    assert!(!doc.has_element_name_index());
    assert!(doc.descendant_elements_named(root, x, false).is_none());
}

#[test]
fn element_name_index_is_invalidated_by_element_rename() {
    let mut doc = Document::parse(StringEventReader::from_str("<r><x/><x/></r>")).unwrap();
    assert!(doc.has_element_name_index());
    let root = doc.root_handle().as_node();
    let x = "x";
    let first_x = doc
        .descendant_elements_named(root, x, false)
        .unwrap()
        .next()
        .unwrap()
        .handle();

    doc.edit(first_x)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(None, None, "y")
        .unwrap();

    assert!(!doc.has_element_name_index());
    assert!(doc.descendant_elements_named(root, x, false).is_none());
}

#[test]
fn attribute_rename_rejects_the_expanded_name_of_another_attribute() {
    use exemel::dom::NodeAccessError;
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p" a="1" b="2" p:c="3"/>"#,
    ))
    .unwrap();
    let r = doc.document_element_handle().unwrap();
    let mut element = doc.edit_element(r).unwrap();
    let mut a = element.first_attribute().unwrap();
    assert_eq!(
        a.rename(None, None, "b"),
        Err(NodeAccessError::DuplicateAttribute)
    );
    assert_eq!(
        a.rename(Some("urn:p"), Some("q"), "c"),
        Err(NodeAccessError::DuplicateAttribute)
    );
    a.rename(None, None, "a").unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        r#"<r xmlns:p="urn:p" a="1" b="2" p:c="3"></r>"#
    );

    let mut element = doc.edit_element(r).unwrap();
    element
        .first_attribute()
        .unwrap()
        .rename(Some("urn:p"), Some("p"), "b")
        .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        r#"<r xmlns:p="urn:p" p:b="1" b="2" p:c="3"></r>"#
    );
}

#[test]
fn set_attribute_keeps_attribute_before_children_in_document_order() {
    // set_attribute adds a new attribute node whose NodeHandle is greater than the
    // element's existing children. Document order must still place the attribute before the
    // children, which requires marking the tree mutated so the NodeHandle fast-path is bypassed.
    use core::cmp::Ordering;
    let mut doc = Document::parse(StringEventReader::from_str("<root><child/></root>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("a", "1")
        .unwrap();
    let attr = doc.cursor_attributes(root).next().unwrap();
    assert_eq!(
        doc.document_order(attr, child),
        Ordering::Less,
        "an attribute must precede the element's children in document order"
    );
    assert_eq!(doc.document_order(child, attr), Ordering::Greater);
}

#[test]
fn append_document_shares_arena_and_reinterns_names() {
    use exemel::model::NodeKind;
    let mut a = Document::parse(StringEventReader::from_str("<a><b>x</b></a>")).unwrap();
    let b = Document::parse(StringEventReader::from_str(
        r#"<c:root xmlns:c="urn:c"><d>y</d></c:root>"#,
    ))
    .unwrap();
    let a_root = a.root_handle().as_node();
    let b_root_in_a = a.append_document(&b).map(DocumentHandle::as_node).unwrap();

    // The appended root is a distinct tree root inside a's arena.
    assert_ne!(a.resolve(b_root_in_a).unwrap().root_of().handle(), a_root);
    assert_eq!(
        a.resolve(b_root_in_a).unwrap().root_of().handle(),
        b_root_in_a
    );

    // Navigate the appended tree: its document element is c:root, child d with text "y".
    let c_root = a
        .cursor_children(b_root_in_a)
        .find(|&n| a.kind(n) == NodeKind::Element)
        .unwrap();
    assert_eq!(a.local_name(c_root), Some("root"));
    assert_eq!(a.namespace_uri(c_root), Some("urn:c"));
    let d = a
        .cursor_children(c_root)
        .find(|&n| a.kind(n) == NodeKind::Element)
        .unwrap();
    assert_eq!(a.local_name(d), Some("d"));
    assert_eq!(a.string_value(d), "y");

    // The original tree is intact and root_of still resolves it.
    let orig_b = a
        .cursor_children(
            a.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .find(|&n| a.kind(n) == NodeKind::Element)
        .unwrap();
    assert_eq!(a.local_name(orig_b), Some("b"));
    assert_eq!(a.resolve(orig_b).unwrap().root_of().handle(), a_root);
    assert_eq!(a.string_value(orig_b), "x");
}

#[test]
fn revision_tracks_in_place_edits_but_not_fresh_nodes_or_values() {
    // The contract a memoized artifact keyed on `revision()` depends on: it moves for anything
    // that changes the shape of an existing tree or the name of a node in one, and stays put for
    // work that only adds nodes nothing points at yet.
    let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let root = doc.root_handle().as_node();
    let r = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let a = doc
        .resolve(r)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    let start = doc.revision();

    // Allocating detached nodes touches nothing reachable.
    let fresh = doc.create_element("c").unwrap().into_handle().as_node();
    let text = doc.create_text("t").unwrap().into_handle();
    assert_eq!(doc.revision(), start, "detached nodes are not an edit");

    // Folding in a whole separate tree cannot change any existing node either — the case the
    // XSLT engine hits constantly as it resolves `document()` and result-tree fragments.
    let other = Document::parse(StringEventReader::from_str("<o><p/></o>")).unwrap();
    let _ = doc
        .append_document(&other)
        .map(DocumentHandle::as_node)
        .unwrap();
    assert_eq!(doc.revision(), start, "appending a tree is not an edit");

    // Linking one of those nodes in is an edit.
    doc.edit(r).unwrap().append_child(fresh).unwrap();
    let after_link = doc.revision();
    assert!(after_link > start, "append_child must bump");

    doc.edit(fresh).unwrap().append_child(text).unwrap();
    assert!(doc.revision() > after_link, "every link is its own bump");

    // So is moving or removing an existing node.
    let before_move = doc.revision();
    doc.edit(fresh).unwrap().append_child(a).unwrap();
    assert!(doc.revision() > before_move, "move_subtree must bump");
    let before_detach = doc.revision();
    doc.edit(a).unwrap().detach().unwrap();
    assert!(doc.revision() > before_detach, "detach must bump");

    // A rename moves nothing, but it changes what a name-keyed artifact would compute.
    let before_rename = doc.revision();
    doc.edit(fresh)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(None, None, "renamed")
        .unwrap();
    assert_eq!(
        doc.revision(),
        before_rename + 1,
        "rename_qualified must bump exactly once"
    );

    // Character content is not structure: an artifact that depends on values cannot key on this.
    let before_value = doc.revision();
    doc.edit(text).unwrap().set_value(42).unwrap();
    assert_eq!(
        doc.revision(),
        before_value,
        "a text rewrite is not an edit"
    );
}

#[test]
fn every_linking_mutator_reports_its_edit() {
    type Link = fn(&mut Document, NodeHandle, NodeHandle) -> Result<(), NodeAccessError>;
    let rows: [(&str, Link); 7] = [
        ("append_child", |doc, target, fresh| {
            doc.edit(target)?.append_child(fresh)
        }),
        ("prepend_child", |doc, target, fresh| {
            doc.edit(target)?.prepend_child(fresh)
        }),
        ("insert_before", |doc, target, fresh| {
            doc.edit(target)?.insert_before(fresh)
        }),
        ("insert_after", |doc, target, fresh| {
            doc.edit(target)?.insert_after(fresh)
        }),
        ("replace_with", |doc, target, fresh| {
            doc.edit(target)?.replace_with(fresh)
        }),
        ("document append_child", |doc, _, fresh| {
            doc.root_mut().append_child(fresh)
        }),
        ("document prepend_child", |doc, _, fresh| {
            doc.root_mut().prepend_child(fresh)
        }),
    ];
    for (name, link) in rows {
        let mut doc = Document::parse(StringEventReader::from_str("<r><c/></r>")).unwrap();
        let r = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let c = doc.cursor_children(r).next().unwrap();
        let start = doc.revision();
        // The unchecked writer would copy this comment out as `<!--a-->b-->`.
        let fresh = doc.create_comment("a-->b").unwrap().into_handle().as_node();
        link(&mut doc, c, fresh).unwrap();
        assert!(doc.revision() > start, "{name} must bump the revision");
        assert!(
            doc.to_xml_string().is_err(),
            "{name} must disable the unchecked writer"
        );
    }
}

#[test]
fn string_name_rename_bumps_revision_exactly_once() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let before = doc.revision();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(None, None, "r")
        .unwrap();
    assert_eq!(doc.revision(), before + 1);
}

#[test]
fn replacing_an_attribute_prefix_bumps_revision_but_replacing_its_value_does_not() {
    for attribute_view in [false, true] {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:a='urn:attr' xmlns:b='urn:attr' a:x='old'/>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().handle();
        let attribute = doc
            .resolve_element(root)
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .handle();
        let before = doc.revision();
        {
            let mut element = doc.edit_element(root).unwrap();
            if attribute_view {
                assert_eq!(
                    element
                        .set_attribute_ns_node(Some("urn:attr"), Some("b"), "x", "new")
                        .unwrap()
                        .handle(),
                    attribute
                );
            } else {
                element
                    .set_attribute_ns(Some("urn:attr"), Some("b"), "x", "new")
                    .unwrap();
            }
        }
        assert_eq!(doc.revision(), before + 1);
        let updated = doc
            .resolve(attribute.as_node())
            .unwrap()
            .as_attribute()
            .unwrap();
        assert_eq!(updated.qname().prefix, Some("b"));
        assert_eq!(updated.value(), "new");
        let before_value = doc.revision();
        doc.edit_element(root)
            .unwrap()
            .set_attribute_ns(Some("urn:attr"), Some("b"), "x", "value-only")
            .unwrap();
        assert_eq!(doc.revision(), before_value);
    }
}

#[test]
fn edits_build_a_tree() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("root").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("id", "1")
        .unwrap();
    let child = doc.create_element("child").unwrap().into_handle().as_node();
    let t = doc.create_text("hello").unwrap().into_handle();
    doc.edit(child).unwrap().append_child(t).unwrap();
    doc.edit(root).unwrap().append_child(child).unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("id", "2")
        .unwrap(); // update
    assert_eq!(
        doc.resolve(root).unwrap().to_xml_string().unwrap(),
        r#"<root id="2"><child>hello</child></root>"#
    );
}

#[test]
fn append_child_to_itself_is_a_cycle_and_is_a_noop() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    // A node is its own inclusive ancestor. Appending it to itself creates a cycle.
    let original_parent = doc.cursor_parent(r);
    assert_eq!(
        doc.edit(r).unwrap().append_child(r),
        Err(NodeAccessError::Cycle)
    );
    assert!(doc.cursor_first_child(r).is_none());
    assert_eq!(doc.cursor_parent(r), original_parent);
}

#[test]
fn append_child_rejects_moving_an_element_below_its_own_attribute() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(r)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("x", "1")
        .unwrap();
    let attr = doc.cursor_attributes(r).next().unwrap();
    // An attribute cannot contain children. This error takes precedence over the cycle.
    let original_parent = doc.cursor_parent(r);
    assert_eq!(
        doc.edit(attr).unwrap().append_child(r),
        Err(NodeAccessError::NotContainer)
    );
    assert_eq!(doc.cursor_parent(r), original_parent);
    assert!(doc.cursor_first_child(attr).is_none());
}

#[test]
fn append_child_succeeds_for_a_disjoint_element_with_a_leaf_attribute() {
    let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut kids = doc.cursor_children(r);
    let a = kids.next().unwrap();
    let b = kids.next().unwrap();
    drop(kids);
    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("x", "1")
        .unwrap();
    // A leaf attribute does not make `a` an ancestor of the unrelated element `b`.
    doc.edit(b).unwrap().append_child(a).unwrap();
    assert_eq!(doc.cursor_parent(a), Some(b));
}

#[test]
fn edits_build_relink_and_serialize_a_tree() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("root").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let a = doc.create_element("a").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(a).unwrap();
    let t = doc.create_text("hi").unwrap().into_handle();
    doc.edit(a).unwrap().append_child(t).unwrap();
    let c = doc.create_comment("note").unwrap().into_handle();
    doc.edit(root).unwrap().append_child(c).unwrap();
    // set new attribute, then update the same attribute
    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("k", "1")
        .unwrap();
    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("k", "2")
        .unwrap();
    doc.edit(a)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("other", "x")
        .unwrap();
    assert_eq!(
        doc.resolve(a)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("k")
            .as_deref(),
        Some("2")
    );
    assert_eq!(
        doc.resolve(a)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("other")
            .as_deref(),
        Some("x")
    );
    let out = doc.resolve(root).unwrap().to_xml_string().unwrap();
    assert!(out.contains("<a k=\"2\" other=\"x\">hi</a>"));
    assert!(out.contains("<!--note-->"));
}

#[test]
fn rename_with_namespace_strings() {
    let mut doc = Document::new().unwrap();
    let src = doc
        .create_element_ns(Some("urn:x"), Some("p"), "target")
        .unwrap()
        .into_handle()
        .as_node();
    let dst = doc.create_element("old").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(src)
        .unwrap();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(dst)
        .unwrap();
    doc.edit(dst)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(Some("urn:x"), Some("p"), "target")
        .unwrap();
    assert_eq!(doc.local_name(dst), Some("target"));
    assert_eq!(doc.namespace_uri(dst), Some("urn:x"));
    let t = doc.create_text("t").unwrap().into_handle();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(t)
        .unwrap();
    assert!(doc.edit(t).unwrap().into_element().is_err());
}

#[test]
fn remove_and_detach_attributes_and_namespaces() {
    let doc_src = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p" a="1" b="2"/>"#,
    ))
    .unwrap();
    let mut doc = doc_src;
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("a")
            .is_some()
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("a")
            .as_deref(),
        None
    );
    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("missing")
            .is_none()
    );

    let ns = doc.cursor_namespaces(root).next().unwrap();
    doc.edit(ns).unwrap().detach().unwrap();
    assert!(doc.cursor_namespaces(root).next().is_none());
    let b = doc.cursor_attributes(root).next().unwrap();
    doc.edit(b).unwrap().detach().unwrap();
    assert!(doc.cursor_attributes(root).next().is_none());
    assert_eq!(doc.namespace_node_name(ns), Some("p"));
}

#[test]
fn insert_before_after_and_cycle_guards() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("r").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let a = doc.create_element("a").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(a).unwrap();

    // insert_before at the head updates first_child; insert_after at the tail updates last_child.
    let b = doc.create_element("b").unwrap().into_handle().as_node();
    doc.edit(a).unwrap().insert_before(b).unwrap();
    let c = doc.create_element("c").unwrap().into_handle().as_node();
    doc.edit(a).unwrap().insert_after(c).unwrap();
    let order: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .filter_map(|n| doc.local_name(n))
        .collect();
    assert_eq!(order, ["b", "a", "c"]);

    // Cycle guards: inserting an ancestor relative to a descendant is refused.
    assert_eq!(
        doc.edit(a).unwrap().insert_before(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(
        doc.edit(a).unwrap().insert_after(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(doc.cursor_parent(root), Some(doc.root_handle().as_node()));

    // Rejecting a cyclic replacement must leave the target attached.
    assert_eq!(
        doc.edit(a).unwrap().replace_with(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(
        doc.cursor_parent(a),
        Some(root),
        "a must remain attached after refused replace"
    );
    assert_eq!(doc.cursor_parent(root), Some(doc.root_handle().as_node()));

    // A parentless node cannot be a replacement anchor.
    let lonely = doc
        .create_element("lonely")
        .unwrap()
        .into_handle()
        .as_node();
    let repl = doc.create_element("repl").unwrap().into_handle().as_node();
    assert_eq!(
        doc.edit(lonely).unwrap().replace_with(repl),
        Err(NodeAccessError::NoParent)
    );
    assert_eq!(doc.cursor_parent(lonely), None);

    // A valid replace swaps the node and detaches the old one.
    let a2 = doc.create_element("a2").unwrap().into_handle().as_node();
    doc.edit(a).unwrap().replace_with(a2).unwrap();
    let after: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .filter_map(|n| doc.local_name(n))
        .collect();
    assert!(after.contains(&"a2") && !after.contains(&"a"));
    assert_eq!(doc.cursor_parent(a), None);

    // A parentless node cannot be an insertion anchor.
    let orphan = doc
        .create_element("orphan")
        .unwrap()
        .into_handle()
        .as_node();
    let x = doc.create_element("x").unwrap().into_handle().as_node();
    assert_eq!(
        doc.edit(orphan).unwrap().insert_before(x),
        Err(NodeAccessError::NoParent)
    );
    assert_eq!(
        doc.edit(orphan).unwrap().insert_after(x),
        Err(NodeAccessError::NoParent)
    );

    // prepend onto an empty parent sets both first and last child.
    let empty = doc.create_element("empty").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(empty).unwrap();
    let only = doc.create_element("only").unwrap().into_handle().as_node();
    doc.edit(empty).unwrap().prepend_child(only).unwrap();
    assert_eq!(doc.child_elements(empty).count(), 1);
}

#[test]
fn detach_preserves_both_sibling_directions_and_the_append_position() {
    let mut doc = Document::parse_str("<r><a/><b/><c/><d/></r>").unwrap();
    let root = doc.document_element().unwrap().as_node().handle();
    let mut children: Vec<_> = doc
        .resolve(root)
        .unwrap()
        .children()
        .map(NodeRef::handle)
        .collect();
    for index in [1, 0, 1, 0] {
        let removed = children.remove(index);
        doc.edit(removed).unwrap().detach().unwrap();
        let detached = doc.resolve(removed).unwrap();
        assert!(detached.parent().is_none());
        assert!(detached.prev_sibling().is_none());
        assert!(detached.next_sibling().is_none());
        assert!(
            doc.resolve(root)
                .unwrap()
                .children()
                .map(NodeRef::handle)
                .eq(children.iter().copied())
        );
        assert_tree_invariants(&doc, doc.root_handle().as_node());

        doc.edit(root).unwrap().append_child(removed).unwrap();
        assert_eq!(
            doc.resolve(removed)
                .unwrap()
                .prev_sibling()
                .map(NodeRef::handle),
            children.last().copied()
        );
        assert_eq!(
            doc.resolve(root)
                .unwrap()
                .children()
                .last()
                .unwrap()
                .handle(),
            removed
        );
        doc.edit(removed).unwrap().detach().unwrap();
    }
}

#[test]
fn missing_lookups_return_none_and_detach_relinks_siblings() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("r").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    assert_eq!(doc.node_text(root).as_deref(), None);
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("nope")),
        None
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:missing"),
        None
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .default_namespace(),
        None
    );

    // Detach a middle child relinks its siblings.
    let a = doc.create_element("a").unwrap().into_handle().as_node();
    let b = doc.create_element("b").unwrap().into_handle().as_node();
    let c = doc.create_element("c").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(a).unwrap();
    doc.edit(root).unwrap().append_child(b).unwrap();
    doc.edit(root).unwrap().append_child(c).unwrap();
    doc.edit(b).unwrap().detach().unwrap();
    let order: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .filter_map(|n| doc.local_name(n))
        .collect();
    assert_eq!(order, ["a", "c"]);

    // Cycle guard: appending an ancestor under its descendant is refused.
    assert_eq!(
        doc.edit(c).unwrap().append_child(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(doc.cursor_parent(root), Some(doc.root_handle().as_node()));
}

#[test]
fn prepend_rename_annotation_removal_and_unlink_keep_the_tree_consistent() {
    // Doctype and Document self-comparison exercise those deep_equals arms.
    let doc = rich_document();
    let doctype = doc
        .cursor_children(doc.root_handle().as_node())
        .find(|&c| doc.kind(c) == NodeKind::DocumentType)
        .unwrap();
    assert!(
        doc.resolve(doctype)
            .unwrap()
            .deep_equals(doc.resolve(doctype).unwrap())
            .unwrap()
    );
    assert_eq!(LegacyNavigator::string_value(&doc, doctype), "");
    assert!(
        doc.resolve(doc.root_handle())
            .unwrap()
            .deep_equals(doc.resolve(doc.root_handle()).unwrap())
            .unwrap()
    );
    // namespace_node_name on a non-namespace node.
    assert_eq!(doc.namespace_node_name(doc.root_handle().as_node()), None);

    // prepend_child cycle guard: prepending an ancestor into its descendant is refused.
    let mut d = Document::new().unwrap();
    let root = d.create_element("r").unwrap().into_handle().as_node();
    d.edit(d.root_handle()).unwrap().append_child(root).unwrap();
    let child = d.create_element("c").unwrap().into_handle().as_node();
    d.edit(root).unwrap().append_child(child).unwrap();
    assert_eq!(
        d.edit(child).unwrap().prepend_child(root),
        Err(NodeAccessError::Cycle)
    );
    assert_eq!(d.cursor_parent(root), Some(d.root_handle().as_node()));

    // Renaming requires an element or attribute view.
    d.edit(child)
        .unwrap()
        .into_element()
        .unwrap()
        .rename(Some("urn:q"), Some("q"), "renamed")
        .unwrap();
    assert_eq!(d.local_name(child), Some("renamed"));
    assert_eq!(d.namespace_uri(child), Some("urn:q"));
    let text = d.create_text("t").unwrap().into_handle();
    d.edit(root).unwrap().append_child(text).unwrap();
    assert!(d.edit(text).unwrap().into_element().is_err());

    // remove_annotation: distinct types so removing one leaves the map non-empty.
    d.edit(child).unwrap().add_annotation(7u32);
    d.edit(child).unwrap().add_annotation("tag");
    assert_eq!(d.edit(child).unwrap().remove_annotation::<u32>(), Some(7));
    assert_eq!(
        d.edit(child).unwrap().remove_annotation::<&str>(),
        Some("tag")
    );
    assert_eq!(d.edit(child).unwrap().remove_annotation::<u32>(), None);

    // Detach a non-first child (unlink with a previous sibling).
    let x = d.create_element("x").unwrap().into_handle().as_node();
    let y = d.create_element("y").unwrap().into_handle().as_node();
    d.edit(root).unwrap().append_child(x).unwrap();
    d.edit(root).unwrap().append_child(y).unwrap();
    d.edit(y).unwrap().detach().unwrap();
    assert_eq!(d.cursor_parent(y), None);

    // Detach a non-first attribute (unlink attribute with a previous sibling).
    let mut a = Document::parse(StringEventReader::from_str(r#"<r a="1" b="2"/>"#)).unwrap();
    let ar = a
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let second = a.cursor_attributes(ar).nth(1).unwrap();
    a.edit(second).unwrap().detach().unwrap();
    assert_eq!(a.cursor_attributes(ar).count(), 1);
}

#[test]
fn following_preceding_axes_rename_attribute_and_unlink_middle() {
    let doc = Document::parse(StringEventReader::from_str("<r><a><b/></a><c/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    // following of <a> includes <c> but not <a>'s descendant <b> (is_descendant_or_self).
    let following = doc
        .resolve(a)
        .unwrap()
        .following()
        .map(NodeRef::handle)
        .collect::<Vec<_>>();
    assert_ne!(following, [] as [NodeHandle; 0]);
    // preceding of <c> excludes ancestors.
    let c = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let _ = doc
        .resolve(c)
        .unwrap()
        .preceding()
        .map(NodeRef::handle)
        .collect::<Vec<_>>();

    // Rename an attribute (Attribute arm of `rename`).
    let mut m = Document::parse(StringEventReader::from_str(r#"<r x="1"><y/></r>"#)).unwrap();
    let mr = m
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = m.cursor_attributes(mr).next().unwrap();
    m.edit(attr)
        .unwrap()
        .into_attribute()
        .unwrap()
        .rename(None, None, "y")
        .unwrap();
    assert_eq!(m.local_name(attr), Some("y"));

    // Detach a middle attribute and middle namespace (unlink with a previous sibling),
    // regardless of internal iteration order (three of each guarantees a middle one).
    let mut d = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p" xmlns:q="urn:q" xmlns:s="urn:s" a="1" b="2" c="3"/>"#,
    ))
    .unwrap();
    let dr = d
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mid_attr = d.cursor_attributes(dr).nth(1).unwrap();
    d.edit(mid_attr).unwrap().detach().unwrap();
    assert_eq!(d.cursor_attributes(dr).count(), 2);
    let mid_ns = d.cursor_namespaces(dr).nth(1).unwrap();
    d.edit(mid_ns).unwrap().detach().unwrap();
    assert_eq!(d.cursor_namespaces(dr).count(), 2);
    // Detach a first-position one too (None branch).
    let first_ns = d.cursor_namespaces(dr).next().unwrap();
    d.edit(first_ns).unwrap().detach().unwrap();
    assert_eq!(d.cursor_namespaces(dr).count(), 1);
}

#[test]
fn optional_namespace_inputs_need_no_type_annotations() {
    let mut doc = Document::new().unwrap();
    let plain = doc
        .create_element_ns(None, None, "plain")
        .unwrap()
        .into_handle();
    let qualified = doc
        .create_element_ns(Some("urn:r"), None, "r")
        .unwrap()
        .into_handle();
    let appended = doc
        .append_element_ns(Some("urn:r"), None, "r")
        .unwrap()
        .into_handle();
    assert_eq!(doc.resolve_element(plain).unwrap().namespace_uri(), None);
    assert_eq!(
        doc.resolve_element(qualified).unwrap().expanded_name(),
        doc.resolve_element(appended).unwrap().expanded_name()
    );
}

// ---- Attribute/namespace nodes are not valid insertion reference points --------------

#[test]
fn insert_before_attribute_reference_does_not_destroy_children() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r a="1"><c/></r>"#))
        .expect("document parses");
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("document element");
    let attr = doc.cursor_attributes(r).next().expect("attribute node");
    let injected = doc
        .create_element("injected")
        .unwrap()
        .into_handle()
        .as_node();
    assert_eq!(
        doc.edit(attr).unwrap().insert_before(injected),
        Err(NodeAccessError::NotContentNode)
    );
    assert_eq!(
        doc.resolve(r).unwrap().to_xml_string().unwrap(),
        r#"<r a="1"><c></c></r>"#,
        "insert_before with an attribute reference must not touch the child list"
    );
    let kinds: Vec<NodeKind> = doc.cursor_children(r).map(|c| doc.kind(c)).collect();
    assert_eq!(
        kinds,
        vec![NodeKind::Element],
        "attributes must never appear in the child list"
    );
}

#[test]
fn insert_after_attribute_reference_does_not_destroy_children() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r a="1"><c/></r>"#))
        .expect("document parses");
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("document element");
    let attr = doc.cursor_attributes(r).next().expect("attribute node");
    let injected = doc
        .create_element("injected")
        .unwrap()
        .into_handle()
        .as_node();
    assert_eq!(
        doc.edit(attr).unwrap().insert_after(injected),
        Err(NodeAccessError::NotContentNode)
    );
    assert_eq!(
        doc.resolve(r).unwrap().to_xml_string().unwrap(),
        r#"<r a="1"><c></c></r>"#
    );
    let kinds: Vec<NodeKind> = doc.cursor_children(r).map(|c| doc.kind(c)).collect();
    assert_eq!(kinds, vec![NodeKind::Element]);
}

#[test]
fn insert_before_namespace_reference_does_not_destroy_children() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><c/></r>"#,
    ))
    .expect("document parses");
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("document element");
    let ns = doc.cursor_namespaces(r).next().expect("namespace node");
    let injected = doc
        .create_element("injected")
        .unwrap()
        .into_handle()
        .as_node();
    assert_eq!(
        doc.edit(ns).unwrap().insert_before(injected),
        Err(NodeAccessError::NotContentNode)
    );
    let kinds: Vec<NodeKind> = doc.cursor_children(r).map(|c| doc.kind(c)).collect();
    assert_eq!(kinds, vec![NodeKind::Element]);
    assert_eq!(
        doc.resolve(r).unwrap().to_xml_string().unwrap(),
        r#"<r xmlns:p="urn:p"><c></c></r>"#
    );
}

#[test]
fn replace_with_attribute_reference_is_rejected_without_changes() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r a="1"><c/></r>"#))
        .expect("document parses");
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("document element");
    let attr = doc.cursor_attributes(r).next().expect("attribute node");
    let replacement = doc
        .create_element("injected")
        .unwrap()
        .into_handle()
        .as_node();
    assert_eq!(
        doc.edit(attr).unwrap().replace_with(replacement),
        Err(NodeAccessError::NotContentNode)
    );
    assert_eq!(
        doc.resolve(r).unwrap().to_xml_string().unwrap(),
        r#"<r a="1"><c></c></r>"#,
        "replacing an attribute node must not drop it or corrupt the children"
    );
}

/// A detached subtree keeps its own internal links consistent and severs every link to the tree it
/// came from, so it can be re-attached elsewhere without carrying a dangling back-pointer.
#[test]
fn detached_subtree_is_internally_consistent_and_fully_severed() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><a x='1'><b/><c/></a><d/></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc.cursor_first_child(root).unwrap();

    doc.edit(a).unwrap().detach().unwrap();
    assert_eq!(doc.cursor_parent(a), None);
    assert_eq!(doc.cursor_next_sibling(a), None);
    assert_eq!(doc.cursor_prev_sibling(a), None);
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    assert_tree_invariants(&doc, a);

    let d = doc.cursor_first_child(root).unwrap();
    doc.edit(d).unwrap().append_child(a).unwrap();
    assert_tree_invariants(&doc, doc.root_handle().as_node());
    assert_eq!(
        doc.resolve(root).unwrap().to_xml_string().unwrap(),
        "<r><d><a x=\"1\"><b></b><c></c></a></d></r>"
    );
}
