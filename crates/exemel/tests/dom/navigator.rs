//! Navigation primitives and the `Navigator` trait surface of the mutable document.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::rich_document;
use core::cmp::Ordering;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::Navigator;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn parse_and_navigate() {
    let doc = Document::parse(StringEventReader::from_str("<r><a>1</a><b>2</b></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(doc.local_name(root), Some("r"));
    let kids: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .map(|c| doc.local_name(c).unwrap().to_string())
        .collect();
    assert_eq!(kids, ["a", "b"]);
    assert_eq!(doc.string_value(root), "12");
}

#[test]
fn attributes_and_namespaces() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:x" a="1"><p:c p:k="v"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("a")
            .as_deref(),
        Some("1")
    );
    let c = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(c), Some("urn:x"));
    let attr = doc.cursor_attributes(c).next().unwrap();
    assert_eq!(doc.namespace_uri(attr), Some("urn:x"));
    assert_eq!(doc.node_text(attr).as_deref(), Some("v"));
}

#[test]
fn ancestors_axis() {
    let doc = Document::parse(StringEventReader::from_str("<r><a><b/></a></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let names: Vec<_> = doc
        .cursor_ancestors(b)
        .filter_map(|n| doc.local_name(n).map(str::to_string))
        .collect();
    assert_eq!(names, ["a", "r"]);
}

#[test]
fn expanded_name_of_kind_respects_the_want_attr_flag() {
    let doc = Document::parse(StringEventReader::from_str(r#"<r a="1"/>"#)).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = doc.cursor_attributes(r).next().unwrap();
    assert!(doc.expanded_name_of_kind(r, NodeKind::Element).is_some());
    assert!(doc.expanded_name_of_kind(r, NodeKind::Attribute).is_none());
    assert!(
        doc.expanded_name_of_kind(attr, NodeKind::Attribute)
            .is_some()
    );
    assert!(doc.expanded_name_of_kind(attr, NodeKind::Element).is_none());
}

#[test]
fn descendant_elements_named_honours_include_self() {
    let doc = Document::parse(StringEventReader::from_str("<a><a/></a>")).unwrap();
    let outer = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let atom = "a";
    assert_eq!(
        doc.descendant_elements_named(outer, atom, false)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        doc.descendant_elements_named(outer, atom, true)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn trait_methods_delegate_to_the_inherent_implementations() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:id="foo"><a/><b/></r>"#,
    ))
    .unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let kids: Vec<_> = doc.cursor_children(r).collect();
    assert!(LegacyNavigator::same_node(&doc, r, r));
    assert!(!LegacyNavigator::same_node(&doc, kids[0], kids[1]));
    assert_eq!(LegacyNavigator::cursor_element_by_id(&doc, "foo"), Some(r));
    assert_eq!(LegacyNavigator::cursor_element_by_id(&doc, "missing"), None);
    assert!(Navigator::has_element_name_index(&doc));
    let atom = "a";
    assert_eq!(
        LegacyNavigator::cursor_descendant_elements_named(&doc, r, atom, false)
            .unwrap()
            .len(),
        1
    );
}

/// The mutable store shares one `next` link among child, attribute, and namespace chains, but
/// wrong-chain `LegacyNavigator` queries must still return `None`.
#[test]
fn attribute_and_namespace_chains_do_not_leak_into_each_other() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="u" xmlns:q="v" a="1" b="2"/>"#,
    ))
    .unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ns: Vec<_> = doc.cursor_namespaces(r).collect();
    let attrs: Vec<_> = doc.cursor_attributes(r).collect();
    assert!(ns.len() >= 2 && attrs.len() == 2);

    assert_eq!(
        LegacyNavigator::cursor_next_namespace(&doc, ns[0]),
        Some(ns[1])
    );
    assert_eq!(
        LegacyNavigator::cursor_next_attribute(&doc, attrs[0]),
        Some(attrs[1])
    );

    assert_eq!(LegacyNavigator::cursor_next_attribute(&doc, ns[0]), None);
    assert_eq!(LegacyNavigator::cursor_next_namespace(&doc, attrs[0]), None);
    assert_eq!(LegacyNavigator::cursor_next_attribute(&doc, r), None);
    assert_eq!(LegacyNavigator::cursor_next_namespace(&doc, r), None);
    assert_eq!(
        LegacyNavigator::cursor_next_attribute(&doc, doc.root_handle().as_node()),
        None
    );
    assert_eq!(
        LegacyNavigator::cursor_next_namespace(&doc, doc.root_handle().as_node()),
        None
    );
}

#[test]
fn descendant_callbacks_visit_the_same_nodes_on_indexed_and_linked_trees() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r a='1'><a x='1'><b/></a><c y='1'/></r>",
    ))
    .unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut children = doc
        .child_elements(r)
        .map(|element| element.as_node().handle());
    let a = children.next().unwrap();
    let c = children.next().unwrap();
    drop(children);
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attr = doc.cursor_first_attribute(r).unwrap();

    let mut indexed = Vec::new();
    doc.cursor_for_each_descendant(r, &mut |node| indexed.push(node));
    assert_eq!(indexed, [a, b, c]);
    assert_eq!(doc.attribute_count(r), 1);

    let mut counted = Vec::new();
    doc.cursor_for_each_descendant_with_attribute_count(
        doc.root_handle().as_node(),
        &mut |node, count| {
            counted.push((node, count));
        },
    );
    assert_eq!(counted, [(r, 1), (a, 1), (b, 0), (c, 1)]);
    let mut subtree = Vec::new();
    doc.cursor_for_each_descendant_with_attribute_count(a, &mut |node, count| {
        subtree.push((node, count));
    });
    assert_eq!(subtree, [(b, 0)]);
    doc.cursor_for_each_descendant_with_attribute_count(attr, &mut |_, _| {
        panic!("an attribute has no child-axis descendants");
    });
    doc.cursor_for_each_descendant(attr, &mut |_| {
        panic!("an attribute has no child-axis descendants");
    });

    doc.edit(r)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("z", "2")
        .unwrap();
    let mut linked = Vec::new();
    doc.cursor_for_each_descendant(r, &mut |node| linked.push(node));
    assert_eq!(linked, indexed);
    let mut linked_counts = Vec::new();
    doc.cursor_for_each_descendant_with_attribute_count(r, &mut |node, count| {
        linked_counts.push((node, count));
    });
    assert_eq!(linked_counts, [(a, 1), (b, 0), (c, 1)]);
    doc.cursor_for_each_descendant(attr, &mut |_| {
        panic!("an attribute has no child-axis descendants");
    });
}

#[test]
fn navigation_primitives_and_attribute_lookup() {
    let doc = rich_document();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc.cursor_first_child(root).unwrap();
    // first_child may be whitespace text; walk to the element
    let elem = doc
        .cursor_children(root)
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .unwrap();
    assert_eq!(doc.cursor_parent(elem), Some(root));
    assert!(doc.cursor_next_sibling(child).is_some());
    let second = doc
        .cursor_children(root)
        .filter(|&c| doc.kind(c) == NodeKind::Element)
        .nth(1)
        .unwrap();
    assert!(doc.cursor_prev_sibling(second).is_some());
    assert!(doc.cursor_first_attribute(elem).is_some());
    assert!(doc.cursor_first_namespace(elem).is_some());
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("plain")
            .as_deref(),
        Some("pv")
    );
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("missing")
            .as_deref(),
        None
    );
    // ancestors / descendants / child_elements
    assert!(doc.cursor_ancestors(elem).count() >= 1);
    assert!(doc.cursor_descendants(root).next().is_some());
    assert!(doc.child_elements(root).count() >= 2);
}

#[test]
fn full_trait_surface_answers_consistently() {
    let doc = rich_document();
    let root = LegacyNavigator::root_handle(&doc);
    assert_eq!(doc.kind(root), NodeKind::Document);
    let elem = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(LegacyNavigator::kind(&doc, elem), NodeKind::Element);
    assert!(LegacyNavigator::cursor_parent(&doc, elem).is_some());
    assert!(LegacyNavigator::cursor_first_child(&doc, root).is_some());

    let child = doc
        .cursor_children(elem)
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .unwrap();
    let attr = LegacyNavigator::cursor_first_attribute(&doc, child).unwrap();
    assert!(LegacyNavigator::cursor_next_attribute(&doc, attr).is_some());
    let ns = LegacyNavigator::cursor_first_namespace(&doc, child).unwrap();
    let _ = LegacyNavigator::cursor_next_namespace(&doc, ns);
    let text = LegacyNavigator::cursor_first_child(&doc, child).unwrap();
    assert!(LegacyNavigator::cursor_next_sibling(&doc, text).is_some());
    let second = doc
        .cursor_children(elem)
        .filter(|&c| doc.kind(c) == NodeKind::Element)
        .nth(1)
        .unwrap();
    assert!(LegacyNavigator::cursor_prev_sibling(&doc, second).is_some());
    assert!(doc.same_node(root, root));
    assert_eq!(doc.document_order(elem, child), Ordering::Less);
    assert_eq!(
        LegacyNavigator::expanded_name(&doc, elem).unwrap().local,
        "root"
    );
    assert!(LegacyNavigator::qname(&doc, elem).is_some());
    assert!(!LegacyNavigator::string_value(&doc, elem).is_empty());
}

#[test]
fn direct_descendant_visitor_walks_nested_siblings_in_document_order() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r><a><b/><c/></a><d><e/></d></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let expected: Vec<_> = doc.cursor_descendants(root).collect();
    let mut visited = Vec::new();

    doc.cursor_for_each_descendant(root, &mut |node| visited.push(node));

    assert_eq!(visited, expected);
    assert_eq!(
        visited
            .iter()
            .filter_map(|&node| doc.local_name(node))
            .collect::<Vec<_>>(),
        ["a", "b", "c", "d", "e"]
    );
}

/// Both `Navigator` stores must report no siblings for attribute and namespace nodes, even though
/// the mutable store threads attributes onto the same `next` link it uses for children.
///
/// The probe is written once, against the trait, and run over both stores — node ids are not
/// comparable across the two, so it reports shapes rather than identities.
#[cfg(feature = "readonly-dom")]
#[test]
fn both_stores_agree_that_attribute_and_namespace_nodes_have_no_siblings() {
    use exemel::dom::Navigator;
    use exemel::dom::ReadOnlyDocument;

    fn probe<N: Navigator>(nav: &N) -> Vec<(&'static str, bool, bool)> {
        let mut root = nav.cursor_first_child(nav.root_handle()).unwrap();
        while nav.kind(root) != NodeKind::Element {
            root = nav.cursor_next_sibling(root).unwrap();
        }
        let mut out = Vec::new();

        let mut attr = nav.cursor_first_attribute(root);
        let mut attrs = 0_usize;
        while let Some(a) = attr {
            attrs += 1;
            out.push((
                "attribute",
                nav.cursor_next_sibling(a).is_some(),
                nav.cursor_prev_sibling(a).is_some(),
            ));
            attr = nav.cursor_next_attribute(a);
        }
        assert_eq!(attrs, 3, "the probe needs a real attribute chain to walk");

        let mut ns = nav.cursor_first_namespace(root);
        let mut namespaces = 0_usize;
        while let Some(n) = ns {
            namespaces += 1;
            out.push((
                "namespace",
                nav.cursor_next_sibling(n).is_some(),
                nav.cursor_prev_sibling(n).is_some(),
            ));
            ns = nav.cursor_next_namespace(n);
        }
        assert!(namespaces > 0, "the probe needs a namespace node");

        // Element children must still report each other, or the fix would have been a blanket
        // `None` rather than a kind-directed one.
        let mut child = nav.cursor_first_child(root);
        while let Some(c) = child {
            out.push((
                "child",
                nav.cursor_next_sibling(c).is_some(),
                nav.cursor_prev_sibling(c).is_some(),
            ));
            child = nav.cursor_next_sibling(c);
        }
        out
    }

    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p" a="1" b="2" c="3"><k/><m/></r>"#,
    ))
    .unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");

    let from_mutable = probe(&doc);
    assert_eq!(from_mutable, probe(&ro));

    // And pin the answer itself, so agreeing on the wrong value would not pass.
    assert_eq!(
        from_mutable,
        vec![
            ("attribute", false, false),
            ("attribute", false, false),
            ("attribute", false, false),
            ("namespace", false, false),
            ("child", true, false),
            ("child", false, true),
        ]
    );
}
