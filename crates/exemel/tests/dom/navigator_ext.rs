//! Derived axes and name helpers of `NavigatorExt`, and fused axis iterators.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};

use crate::raw_provider;
use core::cmp::Ordering;
use core::fmt;
use core::iter::FusedIterator;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::NodeAccessError;
use exemel::dom::NodeRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, Navigator, NavigatorExt, NodeHandle, NodeProvider, SourceDocument};
use exemel::model::{ExpandedName, NodeKind, QName};
use exemel::stream::adapters::StringEventReader;
use raw_provider::{checked_raw_links, checked_raw_provider, checked_raw_values};
use std::borrow::Cow;
use std::ptr;

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one fixture exercises all derived navigation methods together"
)]
fn derived_axes_and_name_helpers_answer_on_both_stores() {
    let doc = Document::parse(StringEventReader::from_str(r#"<?top data?><r xmlns="urn:d" xmlns:p="urn:p" plain="7" p:a="8"><empty/><p:child>t<!--com--><![CDATA[c]]><?go pi-data?></p:child><shadow xmlns:p="urn:shadow"><leaf/></shadow></r>"#))
    .unwrap();
    let doc_node = LegacyNavigator::root_handle(&doc);
    assert_eq!(LegacyNavigator::kind(&doc, doc_node), NodeKind::Document);
    let root = LegacyNavigator::document_element_handle(&doc).unwrap();
    assert_eq!(LegacyNavigator::local_name(&doc, root), Some("r"));
    assert_eq!(LegacyNavigator::namespace_uri(&doc, root), Some("urn:d"));
    assert_eq!(
        LegacyNavigator::display_name(&doc, root).as_deref(),
        Some("r")
    );
    assert_eq!(
        LegacyNavigator::expanded_name_of_kind(&doc, root, NodeKind::Element),
        doc.expanded_name(root)
    );
    assert!(LegacyNavigator::expanded_name_of_kind(&doc, root, NodeKind::Attribute).is_none());

    let attrs: Vec<_> = LegacyNavigatorExt::cursor_attributes(&doc, root).collect();
    let plain = attrs
        .iter()
        .copied()
        .find(|&a| LegacyNavigator::local_name(&doc, a) == Some("plain"))
        .unwrap();
    let prefixed = attrs
        .iter()
        .copied()
        .find(|&a| LegacyNavigator::local_name(&doc, a) == Some("a"))
        .unwrap();
    assert_eq!(
        LegacyNavigator::attribute(&doc, root, "plain").as_deref(),
        Some("7")
    );
    assert_eq!(LegacyNavigator::attribute(&doc, root, "missing"), None);
    assert_eq!(
        LegacyNavigator::node_text(&doc, plain).as_deref(),
        Some("7")
    );
    assert_eq!(
        LegacyNavigator::expanded_name_of_kind(&doc, prefixed, NodeKind::Attribute),
        doc.expanded_name(prefixed)
    );
    assert!(LegacyNavigator::expanded_name_of_kind(&doc, prefixed, NodeKind::Element).is_none());
    assert_eq!(
        LegacyNavigator::namespace_uri(&doc, prefixed),
        Some("urn:p")
    );

    let children: Vec<_> = LegacyNavigatorExt::cursor_children(&doc, root).collect();
    let elems: Vec<_> = LegacyNavigatorExt::cursor_child_elements(&doc, root).collect();
    assert_eq!(children, elems);
    assert_eq!(elems.len(), 3);
    let empty = elems[0];
    let child = elems[1];
    let shadow = elems[2];
    assert_eq!(
        LegacyNavigatorExt::cursor_descendants(&doc, empty).count(),
        0
    );
    let mut visited = Vec::new();
    LegacyNavigator::cursor_for_each_descendant(&doc, empty, &mut |n| visited.push(n));
    assert_eq!(visited, [] as [NodeHandle; 0]);

    // `descendants` must agree with the `for_each_descendant` visitor it shares a walk with;
    // they are separate implementations, so this is a real cross-check rather than a tautology.
    let descendants: Vec<_> = LegacyNavigatorExt::cursor_descendants(&doc, root).collect();
    let mut visited_all = Vec::new();
    LegacyNavigator::cursor_for_each_descendant(&doc, root, &mut |n| visited_all.push(n));
    assert_eq!(descendants, visited_all);
    assert!(descendants.contains(&child));
    assert_eq!(
        LegacyNavigatorExt::cursor_ancestors(&doc, child).collect::<Vec<_>>(),
        vec![root, doc_node]
    );

    let mut child_kids = LegacyNavigatorExt::cursor_children(&doc, child);
    let text = child_kids.next().unwrap();
    let comment = child_kids.next().unwrap();
    let cdata = child_kids.next().unwrap();
    let pi = child_kids.next().unwrap();
    assert_eq!(LegacyNavigator::node_text(&doc, text).as_deref(), Some("t"));
    assert_eq!(
        LegacyNavigator::node_text(&doc, cdata).as_deref(),
        Some("c")
    );
    assert_eq!(
        LegacyNavigator::node_text(&doc, comment).as_deref(),
        Some("com")
    );
    assert_eq!(
        LegacyNavigator::node_text(&doc, pi).as_deref(),
        Some("pi-data")
    );
    assert!(LegacyNavigator::node_text(&doc, root).is_none());

    assert_eq!(LegacyNavigatorExt::cursor_namespaces(&doc, root).count(), 2);
    // Two declared bindings in scope plus the implicit `xml` one (XPath 1.0 §5.4), reported last.
    let in_scope_shadow = LegacyNavigator::cursor_namespaces_in_scope(&doc, shadow);
    assert_eq!(in_scope_shadow.len(), 3);
    assert_eq!(doc.namespace_node_name(in_scope_shadow[2]), Some("xml"));
    assert_eq!(
        LegacyNavigator::resolve_prefix(&doc, shadow, Some("p")),
        Some("urn:shadow")
    );
    assert_eq!(
        LegacyNavigator::resolve_prefix(&doc, shadow, None),
        Some("urn:d")
    );
    assert_eq!(
        LegacyNavigator::resolve_prefix(&doc, shadow, Some("xml")),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(
        LegacyNavigator::resolve_prefix(&doc, shadow, Some("unknown")),
        None
    );

    assert_eq!(
        LegacyNavigator::document_order(&doc, empty, child),
        Ordering::Less
    );
    assert_eq!(
        LegacyNavigatorExt::cursor_in_document_order(&doc, [shadow, empty, child, empty]),
        vec![empty, child, shadow]
    );

    let mut exhausted = LegacyNavigatorExt::cursor_descendants(&doc, empty);
    assert_eq!(exhausted.next(), None);
    assert_eq!(exhausted.next(), None);
    assert!(format!("{:?}", LegacyNavigatorExt::cursor_children(&doc, root)).contains("Children"));
    assert!(
        format!("{:?}", LegacyNavigatorExt::cursor_ancestors(&doc, child)).contains("Ancestors")
    );
    assert!(
        format!("{:?}", LegacyNavigatorExt::cursor_attributes(&doc, root)).contains("Attributes")
    );
    assert!(
        format!("{:?}", LegacyNavigatorExt::cursor_namespaces(&doc, root)).contains("Namespaces")
    );
    assert!(
        format!("{:?}", LegacyNavigatorExt::cursor_descendants(&doc, root)).contains("Descendants")
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn derived_navigation_works_through_trait_objects_on_both_stores() {
    fn check(nav: &dyn Navigator) {
        let root = nav.document_element_handle().unwrap();
        assert_eq!(nav.kind(root), NodeKind::Element);
        assert_eq!(nav.local_name(root), Some("root"));
        assert_eq!(nav.namespace_uri(root), Some("urn:root"));
        assert_eq!(nav.display_name(root).as_deref(), Some("root"));
        assert_eq!(
            nav.expanded_name_of_kind(root, NodeKind::Element),
            nav.expanded_name(root)
        );
        assert_eq!(nav.attribute(root, "id").as_deref(), Some("value"));
        assert_eq!(nav.resolve_prefix(root, None), Some("urn:root"));
        assert_eq!(
            nav.resolve_prefix(root, Some("xml")),
            Some("http://www.w3.org/XML/1998/namespace")
        );
        assert!(nav.cursor_implicit_xml_namespace_node().is_some());
        assert_eq!(nav.cursor_namespaces_in_scope(root).len(), 2);
        let mut namespaces = Vec::new();
        nav.cursor_for_each_namespace_in_scope(root, &mut |ns| namespaces.push(ns));
        assert_eq!(namespaces, nav.cursor_namespaces_in_scope(root));

        let child = nav.cursor_first_child(root).unwrap();
        assert_eq!(nav.document_order(root, child), Ordering::Less);
        assert_eq!(nav.node_text(child).as_deref(), Some("text"));
        let mut descendants = Vec::new();
        nav.cursor_for_each_descendant(root, &mut |n| descendants.push(n));
        assert_eq!(descendants, vec![child]);
        assert_eq!(
            LegacyNavigatorExt::cursor_children(nav, root).collect::<Vec<_>>(),
            vec![child]
        );
    }

    let doc = Document::parse(StringEventReader::from_str(
        r#"<root xmlns="urn:root" id="value">text</root>"#,
    ))
    .unwrap();
    check(&doc);
    check(&ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage"));
}

#[test]
fn descendant_traversal_stays_within_the_subtree_root() {
    let doc = Document::parse(StringEventReader::from_str("<r><a><b/></a><c/></r>")).unwrap();
    let r = LegacyNavigator::document_element_handle(&doc).unwrap();
    let a = LegacyNavigator::cursor_first_child(&doc, r).unwrap();
    let b = LegacyNavigator::cursor_first_child(&doc, a).unwrap();

    // for_each_descendant of `a` must visit only `b`, never the following sibling `c`.
    let mut visited = Vec::new();
    LegacyNavigator::cursor_for_each_descendant(&doc, a, &mut |n| visited.push(n));
    assert_eq!(visited, vec![b]);

    // The lazy iterator and the allocating helper agree and likewise stay within the subtree.
    assert_eq!(doc.cursor_descendants(a).collect::<Vec<_>>(), vec![b]);
    assert_eq!(
        LegacyNavigatorExt::cursor_descendants(&doc, a).collect::<Vec<_>>(),
        vec![b]
    );
}

/// A tiny [`Navigator`] wrapping a real [`Document`] purely to borrow its interner, but overriding
/// the namespace chain of the document root with an arbitrary, fully controlled sequence — used to
/// drive `LegacyNavigator::cursor_implicit_xml_namespace_node`'s search loop. The production `Document`/
/// `ReadOnlyDocument` backends always park a single `xml`-named node there, so they can never
/// exercise a chain that has to skip a non-matching entry or exhaust without finding one.
///
/// `elem` (the sole element, declaring no namespaces of its own) is the only cursor
/// `namespaces_in_scope` is ever called with; `ns_chain`/`ns_names` describe the namespace nodes
/// chained off the document root, in order.
struct ChainNav<'a> {
    doc: &'a Document,
    root: NodeHandle,
    elem: NodeHandle,
    ns_chain: Vec<NodeHandle>,
    ns_names: Vec<&'static str>,
}

impl<'a> ChainNav<'a> {
    fn new(
        doc: &'a Document,
        root: NodeHandle,
        elem: NodeHandle,
        ns_chain: Vec<NodeHandle>,
        ns_names: Vec<&'static str>,
    ) -> Self {
        assert_eq!(ns_chain.len(), ns_names.len());
        Self {
            doc,
            root,
            elem,
            ns_chain,
            ns_names,
        }
    }

    fn position(&self, c: NodeHandle) -> Option<usize> {
        self.ns_chain.iter().position(|&n| n == c)
    }
}

impl NodeProvider for ChainNav<'_> {
    checked_raw_provider!();
}

#[expect(
    clippy::unused_self,
    reason = "fixture primitives retain uniform checked forwarding receivers"
)]
impl ChainNav<'_> {
    fn storage_len(&self) -> usize {
        2 + self.ns_chain.len()
    }
    fn storage_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
        if handle == self.root {
            return Ok(0);
        }
        if handle == self.elem {
            return Ok(1);
        }
        self.position(handle)
            .map(|position| position + 2)
            .ok_or(NodeAccessError::InvalidHandle)
    }
    fn storage_handle(&self, position: usize) -> NodeHandle {
        match position {
            0 => self.root,
            1 => self.elem,
            _ => self.ns_chain[position - 2],
        }
    }
    fn storage_root(&self) -> usize {
        0
    }
    fn storage_kind(&self, c: usize) -> NodeKind {
        if c == 0 {
            NodeKind::Document
        } else if c == 1 {
            NodeKind::Element
        } else {
            NodeKind::Namespace
        }
    }
    fn storage_parent(&self, c: usize) -> Option<usize> {
        (c == 1).then_some(0)
    }
    fn storage_first_child(&self, c: usize) -> Option<usize> {
        (c == 0).then_some(1)
    }
    fn storage_next_sibling(&self, _c: usize) -> Option<usize> {
        None
    }
    fn storage_prev_sibling(&self, _c: usize) -> Option<usize> {
        None
    }
    fn storage_first_attribute(&self, _c: usize) -> Option<usize> {
        None
    }
    fn storage_next_attribute(&self, _c: usize) -> Option<usize> {
        None
    }
    fn storage_first_namespace(&self, c: usize) -> Option<usize> {
        // Only the document node carries the configured namespace chain; the element declares
        // none of its own, forcing `namespaces_in_scope` to fall back to
        // `implicit_xml_namespace_node`.
        (c == 0 && !self.ns_chain.is_empty()).then_some(2)
    }
    fn storage_next_namespace(&self, c: usize) -> Option<usize> {
        (c >= 2 && c + 1 < self.storage_len()).then_some(c + 1)
    }
    fn storage_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    fn storage_document_order(&self, a: usize, b: usize) -> Ordering {
        self.doc
            .resolve(self.storage_handle(a))
            .unwrap()
            .document_order(self.doc.resolve(self.storage_handle(b)).unwrap())
            .unwrap()
    }
    fn storage_expanded_name(&self, c: usize) -> Option<ExpandedName<'_>> {
        (c == 1)
            .then(|| self.doc.resolve(self.elem).unwrap().expanded_name())
            .flatten()
    }
    fn storage_qname(&self, c: usize) -> Option<QName<'_>> {
        (c == 1)
            .then(|| self.doc.resolve(self.elem).unwrap().qname())
            .flatten()
    }
    fn storage_string_value(&self, _c: usize) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
    fn storage_pi_target(&self, _c: usize) -> Option<&str> {
        None
    }
    fn storage_namespace_node_name(&self, c: usize) -> Option<&str> {
        let index = self.position(self.storage_handle(c))?;
        self.ns_names.get(index).copied()
    }
    fn storage_namespace_binding(&self, c: usize) -> Option<(Option<&str>, &str)> {
        (self.storage_namespace_node_name(c) == Some("xml"))
            .then_some((Some("xml"), "http://www.w3.org/XML/1998/namespace"))
    }
}

#[test]
fn namespaces_in_scope_skips_a_non_matching_root_namespace_before_finding_xml() {
    // The document's namespace chain has one non-`xml`-named node before the real `xml` one:
    // `implicit_xml_namespace_node`'s search loop must skip the mismatch (continuing the walk)
    // before returning the second node.
    let doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let root = LegacyNavigator::root_handle(&doc);
    let elem = LegacyNavigator::document_element_handle(&doc).unwrap();
    let mut kids = LegacyNavigatorExt::cursor_child_elements(&doc, elem);
    let other_ns = kids.next().unwrap();
    let xml_ns = kids.next().unwrap();
    let nav = ChainNav::new(
        &doc,
        root,
        elem,
        vec![other_ns, xml_ns],
        vec!["other", "xml"],
    );
    let nav = SourceDocument::new(nav).unwrap();
    let scope = LegacyNavigator::cursor_namespaces_in_scope(&nav, elem);
    assert_eq!(scope.len(), 1);
    assert_eq!(nav.namespace_node_name(scope[0]), Some("xml"));
}

#[test]
fn namespaces_in_scope_reports_no_implicit_xml_node_when_the_chain_lacks_one() {
    // No node in the document's namespace chain is named `xml`: the search loop must exhaust the
    // chain and report no implicit binding, rather than looping forever or panicking.
    let doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let root = LegacyNavigator::root_handle(&doc);
    let elem = LegacyNavigator::document_element_handle(&doc).unwrap();
    let mut kids = LegacyNavigatorExt::cursor_child_elements(&doc, elem);
    let one = kids.next().unwrap();
    let two = kids.next().unwrap();
    let nav = ChainNav::new(&doc, root, elem, vec![one, two], vec!["one", "two"]);
    let nav = SourceDocument::new(nav).unwrap();
    let scope = LegacyNavigator::cursor_namespaces_in_scope(&nav, elem);
    assert_eq!(scope, [] as [NodeHandle; 0]);
}

#[test]
fn ordinary_namespace_navigation_retains_the_view_source() {
    let document = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:outer'><p:item xmlns:p='urn:inner' xml:id='target'/></r>",
    ))
    .unwrap();
    let view = document.namespace_axis_view().unwrap();
    let source: &dyn Navigator = &view;
    let item = source.element_by_id("target").unwrap();
    assert!(ptr::eq(item.as_node().document(), source));
    assert_eq!(item.namespace_uri(), Some("urn:inner"));
    let bindings: Vec<_> = item
        .namespaces_in_scope()
        .map(|namespace| {
            assert!(ptr::eq(namespace.as_node().document(), source));
            assert_eq!(namespace.as_node().parent().unwrap(), item.as_node());
            (namespace.prefix(), namespace.uri())
        })
        .collect();
    assert!(bindings.contains(&(Some("p"), "urn:inner")));
    assert!(bindings.contains(&(Some("xml"), "http://www.w3.org/XML/1998/namespace")));
    assert!(!bindings.contains(&(Some("p"), "urn:outer")));
    let mut visited = 0;
    item.for_each_namespace_in_scope(|namespace| {
        assert!(ptr::eq(namespace.as_node().document(), source));
        visited += 1;
    });
    assert_eq!(visited, bindings.len());
}

#[test]
fn namespace_axis_view_delegates_ordinary_navigation_and_isolates_synthetic_nodes() {
    let document = Document::parse(StringEventReader::from_str(r#"<!DOCTYPE root [<!NOTATION gif SYSTEM "g"><!ENTITY logo SYSTEM "logo.gif" NDATA gif>]><root xmlns:xml="http://www.w3.org/XML/1998/namespace" xmlns:p="urn:p" xmlns:q="urn:q" a="1" b="2"><?probe data?><x xml:id="target"/><y/></root>"#))
    .unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut elements = document
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle());
    let x = elements.next().unwrap();
    let y = elements.next().unwrap();
    let pi = document
        .cursor_children(root)
        .find(|&node| document.kind(node) == NodeKind::ProcessingInstruction)
        .unwrap();
    let declared: Vec<_> = document.cursor_namespaces(root).collect();
    let p_decl = declared
        .iter()
        .copied()
        .find(|&node| document.namespace_node_name(node) == Some("p"))
        .unwrap();

    let view = document.namespace_axis_view().unwrap();
    let synthetic = view.cursor_namespace_axis_nodes(x).unwrap()[0];

    assert!(view.is_unparsed_entity("logo"));
    assert_eq!(view.unparsed_entity_uri("logo"), Some("logo.gif"));
    assert_eq!(view.cursor_prev_sibling(y), Some(x));
    assert_eq!(view.cursor_prev_sibling(synthetic), None);
    assert_eq!(view.cursor_first_namespace(root), declared.first().copied());
    assert_eq!(
        view.cursor_next_namespace(declared[0]),
        declared.get(1).copied()
    );
    assert_eq!(view.cursor_first_namespace(synthetic), None);
    assert_eq!(view.cursor_next_namespace(synthetic), None);
    assert!(view.same_node(x, x));
    assert!(!view.same_node(x, y));
    assert_eq!(view.pi_target(pi), Some("probe"));
    assert_eq!(view.pi_target(synthetic), None);
    assert_eq!(view.namespace_node_name(p_decl), Some("p"));
    assert_eq!(
        view.namespace_binding(p_decl),
        document.namespace_binding(p_decl)
    );
    assert_eq!(
        view.element_by_id("target")
            .map(|element| element.as_node().handle()),
        Some(x)
    );
    assert!(view.has_element_name_index());

    let x_name = "x";
    assert_eq!(
        view.cursor_descendant_elements_named(root, x_name, false),
        Some(vec![x])
    );
    assert_eq!(
        view.cursor_descendant_elements_named(synthetic, x_name, false),
        Some(vec![])
    );
}

#[test]
fn namespace_axis_view_structural_order_handles_every_base_node_category() {
    let mut document = Document::parse(StringEventReader::from_str(
        r#"<root xmlns:p="urn:p" xmlns:q="urn:q" a="1" b="2"><x/><y/></root>"#,
    ))
    .unwrap();
    let detached = document
        .create_element("detached")
        .unwrap()
        .into_handle()
        .as_node();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut children = document
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle());
    let x = children.next().unwrap();
    let y = children.next().unwrap();
    let declared: Vec<_> = document.cursor_namespaces(root).collect();
    let attributes: Vec<_> = document.cursor_attributes(root).collect();
    let implicit_xml = document
        .cursor_namespaces(document.root_handle().as_node())
        .find(|&node| document.namespace_node_name(node) == Some("xml"))
        .unwrap();

    let view = document.namespace_axis_view().unwrap();
    let root_synthetic = view.cursor_namespace_axis_nodes(root).unwrap()[0];
    let x_synthetic = view.cursor_namespace_axis_nodes(x).unwrap()[0];
    let y_synthetic = view.cursor_namespace_axis_nodes(y).unwrap()[0];

    assert_eq!(
        view.document_order(root_synthetic, root_synthetic),
        Ordering::Equal
    );
    assert_eq!(
        view.document_order(implicit_xml, root_synthetic),
        Ordering::Greater
    );
    assert_eq!(
        view.document_order(root_synthetic, implicit_xml),
        Ordering::Less
    );
    assert_ne!(
        view.document_order(detached, root_synthetic),
        Ordering::Equal
    );
    assert_ne!(
        view.document_order(declared[1], x_synthetic),
        Ordering::Equal
    );
    assert_ne!(
        view.document_order(attributes[1], x_synthetic),
        Ordering::Equal
    );
    assert_eq!(
        view.document_order(x_synthetic, y_synthetic),
        Ordering::Less
    );
}

#[test]
fn wide_in_scope_namespaces_report_each_prefix_once_with_the_nearest_binding() {
    use std::fmt::Write as _;

    let mut xml = String::from("<root xmlns='urn:outer'");
    for p in 0..20 {
        write!(xml, " xmlns:p{p}='urn:outer{p}'").unwrap();
    }
    xml.push_str("><child xmlns='urn:inner' xmlns:p3='urn:inner3'/></root>");
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let root = doc.document_element().unwrap();
    let child = root.as_node().child_elements().next().unwrap();

    let bindings = |element: ElementRef<'_, Document>| {
        let mut bindings: Vec<(String, String)> = element
            .namespaces_in_scope()
            .map(|ns| (ns.prefix().unwrap_or("").to_owned(), ns.uri().to_owned()))
            .collect();
        bindings.sort();
        bindings
    };
    let expected = |default: &str, p3: &str| {
        let mut expected = vec![
            (String::new(), default.to_owned()),
            (
                "xml".to_owned(),
                "http://www.w3.org/XML/1998/namespace".to_owned(),
            ),
        ];
        expected.extend((0..20).map(|p| {
            let uri = if p == 3 {
                p3.to_owned()
            } else {
                format!("urn:outer{p}")
            };
            (format!("p{p}"), uri)
        }));
        expected.sort();
        expected
    };
    assert_eq!(bindings(root), expected("urn:outer", "urn:outer3"));
    assert_eq!(bindings(child), expected("urn:inner", "urn:inner3"));
}

fn assert_fused<I: FusedIterator + fmt::Debug>(mut iter: I) {
    while iter.next().is_some() {}
    assert!(iter.next().is_none());
    assert!(iter.next().is_none());
}

#[test]
fn axis_iterators_are_fused() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:p' a='1'><a/><b/></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let last = doc.cursor_children(root).last().unwrap();
    assert_fused(doc.cursor_ancestors(last));
    assert_fused(doc.cursor_children(root));
    assert_fused(doc.cursor_attributes(root));
    assert_fused(doc.cursor_namespaces(root));
    assert_fused(doc.cursor_descendants(root));
    assert_fused(
        doc.resolve(last)
            .unwrap()
            .preceding_siblings()
            .map(NodeRef::handle),
    );
    assert_fused(LegacyNavigatorExt::cursor_ancestors(&doc, last));
    assert_fused(LegacyNavigatorExt::cursor_attributes(&doc, root));
    assert_fused(LegacyNavigatorExt::cursor_children(&doc, root));
    assert_fused(LegacyNavigatorExt::cursor_descendants(&doc, root));
    assert_fused(LegacyNavigatorExt::cursor_namespaces(&doc, root));
}
