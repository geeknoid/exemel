//! A differential over the whole [`Navigator`] surface between the two document stores.
//!
//! `Document` and `ReadOnlyDocument` both implement `Navigator`, and every read-only consumer —
//! `XPath`, XSLT, canonicalization, structural comparison — is generic over it. Each store is
//! separately covered to the workspace's 100% line gate, which says nothing whatsoever about the
//! two *agreeing*: coverage of two implementations is not coverage of their equivalence. Two
//! divergences have already shipped and been found by reading rather than by a failing test (the
//! attribute-sibling answer, and `unparsed_entity_uri` served from the trait default). This test
//! exists to foreclose the class.
//!
//! Two design points carry the whole thing:
//!
//! * Every method is applied to **every cursor**, including attribute and namespace cursors,
//!   rather than to the cursors a natural tree walk happens to land on. The pre-existing
//!   differential walks children with `next_sibling` and attributes with `next_attribute`, so it
//!   never once calls `next_sibling` on an attribute — which is exactly the call that diverged.
//! * Cursors are compared through a **positional index** derived from each store's own walk, never
//!   by raw equality. Both stores happen to use `NodeHandle` as their cursor type, so raw comparison
//!   would silently pass while comparing two unrelated arenas.
//!
//! The same agreement is also checked over every document of the general XML corpus (together
//! with serialization round-trips and reader/DOM element counts) and for character-data
//! coalescing.
#![expect(
    clippy::items_after_statements,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::DocumentHandle;
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator, NodeHandle};
use exemel::model::EventKind;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::general_documents;
use std::borrow::Cow;

/// Every node of a store, in the order its own cursors produce.
///
/// Namespace and attribute cursors are included, which is what makes this an enumeration of the
/// `Navigator` surface rather than of the child axis.
fn collect<N: Navigator>(nav: &N, node: NodeHandle, out: &mut Vec<NodeHandle>) {
    out.push(node);
    let mut ns = nav.cursor_first_namespace(node);
    while let Some(n) = ns {
        out.push(n);
        ns = nav.cursor_next_namespace(n);
    }
    let mut attr = nav.cursor_first_attribute(node);
    while let Some(a) = attr {
        out.push(a);
        attr = nav.cursor_next_attribute(a);
    }
    let mut child = nav.cursor_first_child(node);
    while let Some(c) = child {
        collect(nav, c, out);
        child = nav.cursor_next_sibling(c);
    }
}

/// One store's enumerated cursors plus the cursor-to-position mapping the comparison runs through.
struct Store<'a, N: Navigator> {
    nav: &'a N,
    nodes: Vec<NodeHandle>,
}

impl<'a, N: Navigator> Store<'a, N> {
    fn new(nav: &'a N) -> Self {
        let mut nodes = Vec::new();
        collect(nav, nav.root_handle(), &mut nodes);
        Self { nav, nodes }
    }

    /// The position of a cursor in the enumeration.
    ///
    /// A cursor that is not in the enumeration is a finding in itself — it means one store can
    /// reach a node the other's walk cannot — so this panics rather than returning `None` and
    /// letting an unreachable node compare equal to another unreachable node.
    fn index(&self, cursor: NodeHandle) -> usize {
        self.nodes
            .iter()
            .position(|c| *c == cursor)
            .expect("a cursor returned by the store is outside its own enumeration")
    }

    fn index_of(&self, cursor: Option<NodeHandle>) -> Option<usize> {
        cursor.map(|c| self.index(c))
    }

    fn positions(&self, cursors: impl IntoIterator<Item = NodeHandle>) -> Vec<usize> {
        cursors
            .into_iter()
            .map(|cursor| self.index(cursor))
            .collect()
    }

    /// Compare name text across stores.
    fn name(&self, cursor: NodeHandle) -> Option<(Option<String>, String, Option<String>, String)> {
        let q = self.nav.qname(cursor)?;
        let e = self.nav.expanded_name(cursor)?;
        Some((
            q.prefix.map(str::to_owned),
            q.local.to_owned(),
            e.namespace.map(str::to_owned),
            e.local.to_owned(),
        ))
    }

    fn binding(&self, cursor: NodeHandle) -> Option<(Option<String>, String)> {
        let (prefix, uri) = self.nav.namespace_binding(cursor)?;
        Some((prefix.map(str::to_owned), uri.to_owned()))
    }
}

/// Assert that the two stores answer every `Navigator` method identically for `xml`.
fn assert_stores_agree(xml: &str, doc: &Document) {
    let ro = ReadOnlyDocument::from_document(doc).expect("document fits read-only storage");
    assert_store_pair_agrees(xml, doc, &ro);
}

/// Assert that `doc` and `ro` answer every `Navigator` method identically for `xml`.
fn assert_store_pair_agrees(xml: &str, doc: &Document, ro: &ReadOnlyDocument) {
    let a = Store::new(doc);
    let b = Store::new(ro);

    assert_eq!(
        a.nodes.len(),
        b.nodes.len(),
        "the two stores enumerate different numbers of nodes for\n{xml}"
    );
    assert_eq!(
        a.index(a.nav.root_handle().as_node()),
        b.index(b.nav.root_handle().as_node()),
        "root position"
    );
    assert_eq!(
        a.index_of(a.nav.document_element_handle().map(ElementHandle::as_node)),
        b.index_of(b.nav.document_element_handle().map(ElementHandle::as_node)),
        "document element"
    );

    // Collect the names the whole-document queries need, taken from the document rather than
    // hardcoded so the generated corpus drives them too.
    let mut ids: Vec<String> = vec!["absent-id".to_owned(), String::new()];
    for &node in &a.nodes {
        if a.nav.kind(node) == NodeKind::Attribute
            && let Some((_, local, _, _)) = a.name(node)
            && local == "id"
        {
            ids.push(a.nav.string_value(node).into_owned());
        }
    }

    for (i, (&x, &y)) in a.nodes.iter().zip(&b.nodes).enumerate() {
        let ctx = |m: &str| format!("{m} at node {i} of\n{xml}");

        assert_eq!(
            a.positions(a.nav.cursor_children(x)),
            b.positions(b.nav.cursor_children(y)),
            "{}",
            ctx("children")
        );
        assert_eq!(
            a.positions(
                a.nav
                    .resolve(x)
                    .unwrap()
                    .child_elements()
                    .map(|element| element.as_node().handle())
            ),
            b.positions(
                b.nav
                    .resolve(y)
                    .unwrap()
                    .child_elements()
                    .map(|element| element.as_node().handle())
            ),
            "{}",
            ctx("child_elements")
        );
        assert_eq!(
            a.positions(a.nav.cursor_attributes(x)),
            b.positions(b.nav.cursor_attributes(y)),
            "{}",
            ctx("attributes")
        );
        assert_eq!(
            a.positions(a.nav.cursor_namespaces(x)),
            b.positions(b.nav.cursor_namespaces(y)),
            "{}",
            ctx("namespaces")
        );
        assert_eq!(
            a.positions(a.nav.cursor_ancestors(x)),
            b.positions(b.nav.cursor_ancestors(y)),
            "{}",
            ctx("ancestors")
        );
        assert_eq!(
            a.positions(a.nav.cursor_descendants(x)),
            b.positions(b.nav.cursor_descendants(y)),
            "{}",
            ctx("descendants")
        );

        assert_eq!(a.nav.kind(x), b.nav.kind(y), "{}", ctx("node_kind"));
        assert_eq!(
            a.index_of(a.nav.cursor_parent(x)),
            b.index_of(b.nav.cursor_parent(y)),
            "{}",
            ctx("parent")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_first_child(x)),
            b.index_of(b.nav.cursor_first_child(y)),
            "{}",
            ctx("first_child")
        );
        // The two calls the pre-existing differential never makes on an attribute or namespace
        // cursor, and the pair that diverged.
        assert_eq!(
            a.index_of(a.nav.cursor_next_sibling(x)),
            b.index_of(b.nav.cursor_next_sibling(y)),
            "{}",
            ctx("next_sibling")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_prev_sibling(x)),
            b.index_of(b.nav.cursor_prev_sibling(y)),
            "{}",
            ctx("prev_sibling")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_first_attribute(x)),
            b.index_of(b.nav.cursor_first_attribute(y)),
            "{}",
            ctx("first_attribute")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_next_attribute(x)),
            b.index_of(b.nav.cursor_next_attribute(y)),
            "{}",
            ctx("next_attribute")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_first_namespace(x)),
            b.index_of(b.nav.cursor_first_namespace(y)),
            "{}",
            ctx("first_namespace")
        );
        assert_eq!(
            a.index_of(a.nav.cursor_next_namespace(x)),
            b.index_of(b.nav.cursor_next_namespace(y)),
            "{}",
            ctx("next_namespace")
        );
        assert_eq!(
            a.nav
                .cursor_namespace_axis_nodes(x)
                .map(|s| s.iter().map(|c| a.index(*c)).collect::<Vec<_>>()),
            b.nav
                .cursor_namespace_axis_nodes(y)
                .map(|s| s.iter().map(|c| b.index(*c)).collect::<Vec<_>>()),
            "{}",
            ctx("namespace_axis_nodes")
        );
        assert_eq!(a.name(x), b.name(y), "{}", ctx("qname/expanded_name"));
        assert_eq!(
            a.nav.string_value(x),
            b.nav.string_value(y),
            "{}",
            ctx("string_value")
        );
        assert_eq!(
            a.nav.pi_target(x),
            b.nav.pi_target(y),
            "{}",
            ctx("pi_target")
        );
        assert_eq!(
            a.nav.namespace_node_name(x),
            b.nav.namespace_node_name(y),
            "{}",
            ctx("namespace_node_name")
        );
        assert_eq!(a.binding(x), b.binding(y), "{}", ctx("namespace_binding"));

        // `element_by_id_in` is scoped to the tree containing its context node, so it has to be
        // asked from every cursor rather than once per document.
        for id in &ids {
            assert_eq!(
                a.index_of(
                    a.nav
                        .resolve(x)
                        .unwrap()
                        .element_by_id(id)
                        .map(|element| element.as_node().handle())
                ),
                b.index_of(
                    b.nav
                        .resolve(y)
                        .unwrap()
                        .element_by_id(id)
                        .map(|element| element.as_node().handle())
                ),
                "{}",
                ctx(&format!("element_by_id_in({id:?})"))
            );
        }

        for (j, (&x2, &y2)) in a.nodes.iter().zip(&b.nodes).enumerate() {
            assert_eq!(
                a.nav.same_node(x, x2),
                b.nav.same_node(y, y2),
                "same_node({i}, {j}) for\n{xml}"
            );
            assert_eq!(
                a.nav.document_order(x, x2),
                b.nav.document_order(y, y2),
                "document_order({i}, {j}) for\n{xml}"
            );
        }
    }

    for id in &ids {
        assert_eq!(
            a.index_of(
                a.nav
                    .element_by_id(id)
                    .map(|element| element.as_node().handle())
            ),
            b.index_of(
                b.nav
                    .element_by_id(id)
                    .map(|element| element.as_node().handle())
            ),
            "element_by_id({id:?}) for\n{xml}"
        );
    }

    for name in ["e", "img", "absent-entity", ""] {
        assert_eq!(
            a.nav.is_unparsed_entity(name),
            b.nav.is_unparsed_entity(name),
            "is_unparsed_entity({name:?}) for\n{xml}"
        );
        assert_eq!(
            a.nav.unparsed_entity_uri(name),
            b.nav.unparsed_entity_uri(name),
            "unparsed_entity_uri({name:?}) for\n{xml}"
        );
    }

    assert_name_index_agrees(xml, &a, &b);
}

/// `has_element_name_index` is a capability rather than an observation, so the two stores are
/// allowed to differ on it — but whatever a store that claims the index returns must equal the
/// answer a plain walk gives, and when both claim it they must agree with each other.
fn assert_name_index_agrees(xml: &str, a: &Store<'_, Document>, b: &Store<'_, ReadOnlyDocument>) {
    let mut locals: Vec<String> = vec!["absent-name".to_owned()];
    for &node in &a.nodes {
        if a.nav.kind(node) == NodeKind::Element
            && let Some((_, local, _, _)) = a.name(node)
            && !locals.contains(&local)
        {
            locals.push(local);
        }
    }

    for (i, (&x, &y)) in a.nodes.iter().zip(&b.nodes).enumerate() {
        for local in &locals {
            for include_self in [false, true] {
                let expected: Vec<usize> =
                    walk_elements_named(a, x, local, include_self).collect::<Vec<_>>();

                let from_a = a
                    .nav
                    .descendant_elements_named(x, local, include_self)
                    .map(|s| s.map(|c| a.index(c.as_node().handle())).collect::<Vec<_>>());
                let from_b = b
                    .nav
                    .cursor_descendant_elements_named(y, local, include_self)
                    .map(|s| s.iter().map(|c| b.index(*c)).collect::<Vec<_>>());

                for (label, actual) in [("Document", &from_a), ("ReadOnlyDocument", &from_b)] {
                    if let Some(actual) = actual {
                        assert_eq!(
                            *actual, expected,
                            "{label}::descendant_elements_named({local:?}, {include_self}) at node {i} disagrees with a walk for\n{xml}"
                        );
                    }
                }
                if from_a.is_some() && from_b.is_some() {
                    assert_eq!(
                        from_a, from_b,
                        "descendant_elements_named({local:?}, {include_self}) at node {i} for\n{xml}"
                    );
                }
            }
        }
    }
}

/// The positions of `node`'s descendant elements whose local name is `local`, in document order,
/// computed by walking rather than by consulting any index.
fn walk_elements_named<'s>(
    store: &'s Store<'s, Document>,
    node: NodeHandle,
    local: &'s str,
    include_self: bool,
) -> impl Iterator<Item = usize> + 's {
    let start = store.index(node);
    let mut subtree = Vec::new();
    collect_elements(store.nav, node, &mut subtree);
    subtree
        .into_iter()
        .filter(move |c| include_self || *c != node)
        .filter(move |c| {
            store
                .name(*c)
                .is_some_and(|(_, l, _, _)| l == local && store.index(*c) >= start)
        })
        .map(move |c| store.index(c))
}

fn collect_elements<N: Navigator>(nav: &N, node: NodeHandle, out: &mut Vec<NodeHandle>) {
    if nav.kind(node) == NodeKind::Element {
        out.push(node);
    }
    let mut child = nav.cursor_first_child(node);
    while let Some(c) = child {
        collect_elements(nav, c, out);
        child = nav.cursor_next_sibling(c);
    }
}

/// The corners the item names: every node kind, the empty and the crowded attribute list, default
/// and prefixed namespace declarations, a default-namespace reset, first and last positions, a
/// DOCTYPE with an unparsed entity, and repeated element names for the name index.
const CORNERS: &[&str] = &[
    "<r/>",
    r#"<r a="1"/>"#,
    r#"<r a="1" b="2" c="3"/>"#,
    r#"<r id="top"><a id="one"/><a id="two"><a id="three"/></a></r>"#,
    r#"<r xmlns="u"><x/></r>"#,
    r#"<r xmlns:p="u" xmlns:q="v"><p:x q:a="1" p:b="2"/></r>"#,
    r#"<r xmlns="u" xmlns:p="v"><p:x xmlns="w"><y/></p:x></r>"#,
    "<r>t<x/>u<!--c-->v<?pi d?>w<![CDATA[z]]></r>",
    "<r><!--only--></r>",
    "<r><?pi?></r>",
    "<r><![CDATA[]]></r>",
    "<!--before--><r/><?after?>",
    r#"<!DOCTYPE r [<!NOTATION n SYSTEM "n.dtd"><!ENTITY e SYSTEM "e.bin" NDATA n>]><r a="e"/>"#,
    r#"<r xml:lang="en" xml:space="preserve" xml:base="http://example.com/"><x/></r>"#,
    r"<r><a/><a/><a><a/></a><b/></r>",
    r#"<r xmlns="u"><a xmlns=""><b/></a></r>"#,
];

mod inherent_axes {
    use exemel::dom::Document;
    use exemel::dom::ElementHandle;
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;

    #[test]
    fn both_stores_navigate_without_trait_imports() {
        let xml = r#"<root xmlns:p="urn:p" id="1"><p:a/><b>text</b></root>"#;
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let ro = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(
            doc.root().as_node().children().count(),
            ro.root().as_node().children().count()
        );

        let left = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let right = ro
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            doc.resolve(left).unwrap().children().count(),
            ro.resolve(right).unwrap().children().count()
        );
        assert_eq!(
            doc.resolve(left).unwrap().child_elements().count(),
            ro.resolve(right).unwrap().child_elements().count()
        );
        let left = doc.resolve(left).unwrap().as_element().unwrap();
        let right = ro.resolve(right).unwrap().as_element().unwrap();
        assert_eq!(left.attributes().count(), right.attributes().count());
        assert_eq!(left.namespaces().count(), right.namespaces().count());
        assert_eq!(
            left.as_node().first_child().unwrap().ancestors().count(),
            right.as_node().first_child().unwrap().ancestors().count()
        );
        assert_eq!(
            left.as_node().descendants().count(),
            right.as_node().descendants().count()
        );
    }
}

#[test]
fn two_stores_answer_every_navigator_method_identically() {
    for xml in CORNERS {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_stores_agree(xml, &doc);
        // The direct parse runs the read-only builder, which `from_document` bypasses.
        let parsed = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_store_pair_agrees(xml, &doc, &parsed);
    }
}

#[test]
fn two_stores_agree_over_generated_documents() {
    for seed in 0u32..192 {
        let xml = exemel_test_corpus::generate::xml_document(&seed.to_le_bytes());
        let Ok(doc) = Document::parse(StringEventReader::from_str(&xml)) else {
            continue;
        };
        assert_stores_agree(&xml, &doc);
    }
}

/// A multi-root arena, where `element_by_id_in` must search the *context's* tree rather than the
/// primary root — the case a single-document corpus cannot reach at all.
#[test]
fn two_stores_agree_over_a_multi_root_arena() {
    let mut host = Document::parse(StringEventReader::from_str(
        r#"<r id="host"><a id="shared"/></r>"#,
    ))
    .unwrap();
    let guest = Document::parse(StringEventReader::from_str(
        r#"<g id="guest"><a id="shared"/><b id="only-guest"/></g>"#,
    ))
    .unwrap();
    let _ = host
        .append_document(&guest)
        .map(DocumentHandle::as_node)
        .unwrap();
    assert_stores_agree("<multi-root arena>", &host);
}

fn collect_recursively<N: Navigator>(nav: &N, node: NodeHandle, out: &mut Vec<NodeHandle>) {
    out.push(node);
    let mut ns = nav.cursor_first_namespace(node);
    while let Some(n) = ns {
        collect_recursively(nav, n, out);
        ns = nav.cursor_next_namespace(n);
    }
    let mut attr = nav.cursor_first_attribute(node);
    while let Some(n) = attr {
        collect_recursively(nav, n, out);
        attr = nav.cursor_next_attribute(n);
    }
    let mut child = nav.cursor_first_child(node);
    while let Some(n) = child {
        collect_recursively(nav, n, out);
        child = nav.cursor_next_sibling(n);
    }
}

#[test]
fn corpus_round_trips_and_stores_agree() {
    let files = general_documents().expect("general XML corpus");
    assert!(files.len() >= 5, "expected a corpus, found {}", files.len());

    for (name, xml) in &files {
        let doc = Document::parse(StringEventReader::from_str(xml))
            .unwrap_or_else(|e| panic!("parse {name}: {e:?}"));

        // Round-trip stability: serialize -> reparse -> serialize is idempotent.
        let s1 = doc.to_xml_string().unwrap();
        let doc2 = Document::parse(StringEventReader::from_str(&s1))
            .unwrap_or_else(|e| panic!("reparse {name}: {e:?}"));
        let s2 = doc2.to_xml_string().unwrap();
        assert_eq!(s1, s2, "round-trip not stable for {name}");

        // Mutable DOM vs. read-only store: same nodes, kinds, and string values.
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let mut dom_nodes = Vec::new();
        collect_recursively(&doc, LegacyNavigator::root_handle(&doc), &mut dom_nodes);
        let mut ro_nodes = Vec::new();
        collect_recursively(&ro, LegacyNavigator::root_handle(&ro), &mut ro_nodes);
        assert_eq!(
            dom_nodes.len(),
            ro_nodes.len(),
            "node count differs for {name}"
        );
        for (d, r) in dom_nodes.iter().zip(&ro_nodes) {
            assert_eq!(
                LegacyNavigator::kind(&doc, *d),
                LegacyNavigator::kind(&ro, *r),
                "kind differs for {name}"
            );
            let dv = LegacyNavigator::string_value(&doc, *d);
            let rv = LegacyNavigator::string_value(&ro, *r);
            assert_eq!(dv, rv, "string value differs for {name}");
            // The two backends must also agree on *whether* the value was borrowed. They compute
            // it over different storage, so a shape one borrows and the other copies is a latent
            // divergence in the seam even while the values still compare equal.
            assert_eq!(
                matches!(dv, Cow::Borrowed(_)),
                matches!(rv, Cow::Borrowed(_)),
                "string value borrowed by one backend and owned by the other for {name}"
            );
        }

        // StringEventReader vs. DOM: identical element counts.
        let dom_elements = dom_nodes
            .iter()
            .filter(|n| LegacyNavigator::kind(&doc, **n) == NodeKind::Element)
            .count();
        let mut reader = StringEventReader::from_str(xml);
        let mut reader_elements = 0;
        while let Some(ev) = reader.next_event() {
            if matches!(ev.unwrap().kind(), EventKind::StartElement { .. }) {
                reader_elements += 1;
            }
        }
        assert_eq!(
            reader_elements, dom_elements,
            "element count differs for {name}"
        );
    }
}

/// `LegacyNavigator::string_value` borrows rather than allocates whenever the value is a single stored
/// run of character data. The evaluator asks for string values inside nested loops and drops them
/// immediately, so this is the difference between one allocation per node pair and none — but it
/// is invisible at the call sites, which is why it needs pinning here.
#[test]
fn string_value_borrows_a_single_stored_run() {
    let borrows = |xml: &str, pick: fn(&Document) -> NodeHandle| -> (bool, String) {
        let doc = Document::parse(StringEventReader::from_str(xml)).expect("valid XML parses");
        let node = pick(&doc);
        let dom = LegacyNavigator::string_value(&doc, node);
        let owned = dom.to_string();
        let dom_borrowed = matches!(dom, Cow::Borrowed(_));

        // The read-only store must reach the same verdict over its own storage.
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let mut dom_nodes = Vec::new();
        collect_recursively(&doc, LegacyNavigator::root_handle(&doc), &mut dom_nodes);
        let mut ro_nodes = Vec::new();
        collect_recursively(&ro, LegacyNavigator::root_handle(&ro), &mut ro_nodes);
        let idx = dom_nodes
            .iter()
            .position(|n| *n == node)
            .expect("the picked node is reachable");
        let rv = LegacyNavigator::string_value(&ro, ro_nodes[idx]);
        assert_eq!(rv, owned, "backends disagree on the value of {xml}");
        assert_eq!(
            matches!(rv, Cow::Borrowed(_)),
            dom_borrowed,
            "backends disagree on borrowing for {xml}"
        );
        (dom_borrowed, owned)
    };

    let elem = |d: &Document| {
        d.document_element_handle()
            .map(ElementHandle::as_node)
            .expect("a document element")
    };
    let first_child = |d: &Document| {
        LegacyNavigator::cursor_first_child(
            d,
            d.document_element_handle()
                .map(ElementHandle::as_node)
                .expect("a document element"),
        )
        .expect("a first child")
    };

    // One text child — the dominant shape in data-oriented XML — borrows.
    assert_eq!(
        borrows("<r>Widget</r>", elem),
        (true, String::from("Widget"))
    );
    // So does an empty element, and one whose only content is markup with no character data.
    assert_eq!(borrows("<r/>", elem), (true, String::new()));
    assert_eq!(
        borrows("<r><!--c--><?p d?></r>", elem),
        (true, String::new())
    );
    // A single run reached through nesting still borrows: there is only one run to return.
    assert_eq!(
        borrows("<r><a><b>x</b></a></r>", elem),
        (true, String::from("x"))
    );
    // Two non-empty runs genuinely must be concatenated, so this one owns.
    assert_eq!(borrows("<r>a<b/>c</r>", elem), (false, String::from("ac")));
    assert_eq!(
        borrows("<r><a>x</a><b>y</b></r>", elem),
        (false, String::from("xy"))
    );

    // Empty runs are skipped rather than counted, so they do not force an allocation. The parser
    // never emits an empty character-data node — it coalesces them away — so this shape only
    // arises in a DOM built by mutation, which is exactly why it needs its own case.
    {
        let mut doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid XML");
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .expect("a document element");
        let empty_before = doc.create_text("").unwrap().into_handle();
        let content = doc.create_text("text").unwrap().into_handle();
        let empty_after = doc.create_text("").unwrap().into_handle();
        doc.edit(root).unwrap().append_child(empty_before).unwrap();
        doc.edit(root).unwrap().append_child(content).unwrap();
        doc.edit(root).unwrap().append_child(empty_after).unwrap();
        let v = LegacyNavigator::string_value(&doc, root);
        assert_eq!(v, "text");
        assert!(
            matches!(v, Cow::Borrowed(_)),
            "empty runs must not force an allocation"
        );

        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let ro_root = LegacyNavigator::cursor_first_child(&ro, LegacyNavigator::root_handle(&ro))
            .expect("a document element");
        let rv = LegacyNavigator::string_value(&ro, ro_root);
        assert_eq!(rv, "text");
        assert!(
            matches!(rv, Cow::Borrowed(_)),
            "the read-only store must reach the same verdict"
        );
    };

    // Every non-element kind is a single stored run, so each borrows unconditionally.
    assert_eq!(
        borrows("<r>text</r>", first_child),
        (true, String::from("text"))
    );
    assert_eq!(
        borrows("<r><![CDATA[cd]]></r>", first_child),
        (true, String::from("cd"))
    );
    assert_eq!(
        borrows("<r><!--comment--></r>", first_child),
        (true, String::from("comment"))
    );
    assert_eq!(
        borrows("<r><?target data?></r>", first_child),
        (true, String::from("data"))
    );
}

// ---- Both Navigator backends must agree on the text() node-set -------------------------

#[test]
fn backends_agree_on_character_data_coalescing() {
    const XML: &str =
        r#"<!DOCTYPE d [<!ENTITY a "a">]><d><e>x&a;y<![CDATA[z]]>w</e><f>p<!--c-->q</f></d>"#;
    let doc = Document::parse(StringEventReader::from_str(XML)).expect("document parses");
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(XML)).expect("document parses");

    fn char_data<N: Navigator>(nav: &N) -> Vec<(NodeKind, String)> {
        let mut out = Vec::new();
        let mut stack = vec![nav.root_handle()];
        while let Some(n) = stack.pop() {
            let kind = nav.kind(n);
            if matches!(kind, NodeKind::Text | NodeKind::CData) {
                out.push((kind, nav.string_value(n).into_owned()));
            }
            let mut kids: Vec<NodeHandle> = Vec::new();
            let mut c = nav.cursor_first_child(n);
            while let Some(k) = c {
                kids.push(k);
                c = nav.cursor_next_sibling(k);
            }
            for k in kids.into_iter().rev() {
                stack.push(k);
            }
        }
        out
    }

    assert_eq!(
        char_data(&doc),
        char_data(&ro),
        "the mutable and read-only backends must produce the same text() node-set"
    );
    // Also check the packed store built from an already-coalesced Document agrees.
    let from_doc = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    assert_eq!(char_data(&doc), char_data(&from_doc));
}
