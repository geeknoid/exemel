//! Namespace resolution, in-scope bindings, and materialized namespace nodes.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::rich_document;
use core::cmp::Ordering;
use core::fmt::Write as _;
#[cfg(feature = "c14n")]
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::NodeRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, NamespaceRef, Navigator, NodeHandle};
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xpath")]
use exemel::xpath::Value;
use std::collections::BTreeMap;
#[cfg(feature = "c14n")]
use std::iter;

#[test]
fn dec10_late_wide_namespace_axis_preserves_the_inherited_default_binding() {
    let mut xml = String::from("<root xmlns='urn:default'><leaf");
    for index in 0..20 {
        write!(&mut xml, " xmlns:p{index}='urn:{index}'").unwrap();
    }
    xml.push_str("/></root>");
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let leaf = document
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let bindings: BTreeMap<_, _> = leaf
        .namespaces_in_scope()
        .map(|namespace| (namespace.prefix(), namespace.uri()))
        .collect();
    assert_eq!(bindings.len(), 22);
    assert_eq!(bindings.get(&None), Some(&"urn:default"));
    assert_eq!(
        bindings.get(&Some("xml")),
        Some(&"http://www.w3.org/XML/1998/namespace")
    );
    for index in 0..20 {
        assert_eq!(
            bindings.get(&Some(format!("p{index}").as_str())).copied(),
            Some(format!("urn:{index}").as_str())
        );
    }
}

#[test]
fn deep_namespace_resolution_uses_scope_stack() {
    // A namespace declared at the root must resolve on a deeply-nested descendant, and a
    // mid-tree redefinition must win over it, exercising the builder's O(1) namespace
    // scope stack.
    let mut xml = String::from(r#"<p:root xmlns:p="urn:outer">"#);
    for _ in 0..500 {
        xml.push_str("<p:a>");
    }
    xml.push_str(r#"<p:mid xmlns:p="urn:inner"><p:leaf/></p:mid>"#);
    for _ in 0..500 {
        xml.push_str("</p:a>");
    }
    xml.push_str("</p:root>");

    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    // Walk down to the deepest <p:a> and confirm it still resolves to the outer namespace.
    let mut node = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    for _ in 0..500 {
        node = doc
            .child_elements(node)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        assert_eq!(doc.namespace_uri(node), Some("urn:outer"));
    }
    // <p:mid> redefines p; its <p:leaf> child resolves to the inner namespace.
    let mid = doc
        .child_elements(node)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(mid), Some("urn:inner"));
    let leaf = doc
        .child_elements(mid)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(leaf), Some("urn:inner"));
}

#[test]
fn wide_builder_scope_preserves_shadowing_undeclaration_and_xml() {
    let mut xml = String::from(r#"<root xmlns="urn:outer""#);
    for prefix in 0..32 {
        write!(&mut xml, r#" xmlns:p{prefix}="urn:p{prefix}""#).unwrap();
    }
    xml.push_str(
        r#"><p0:first p0:a="outer" xml:lang="en"><reset xmlns="" xmlns:p0="urn:inner"><p0:inner p0:a="inner"/></reset><p0:after p0:a="outer"/></p0:first></root>"#,
    );

    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let first = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let mut children = doc
        .child_elements(first)
        .map(|element| element.as_node().handle());
    let reset = children.next().unwrap();
    let after = children.next().unwrap();
    let inner = doc
        .child_elements(reset)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attr_namespace =
        |element| doc.namespace_uri(doc.cursor_attributes(element).next().unwrap());

    assert_eq!(doc.namespace_uri(first), Some("urn:p0"));
    assert_eq!(attr_namespace(first), Some("urn:p0"));
    assert_eq!(
        doc.resolve(first)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        Some("en")
    );
    assert_eq!(doc.namespace_uri(reset), None);
    assert_eq!(doc.namespace_uri(inner), Some("urn:inner"));
    assert_eq!(attr_namespace(inner), Some("urn:inner"));
    assert_eq!(doc.namespace_uri(after), Some("urn:p0"));
    assert_eq!(attr_namespace(after), Some("urn:p0"));
}

#[test]
fn materialized_namespace_nodes_include_a_real_default_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:foo"><c/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let uris: Vec<String> = doc
        .cursor_namespaces_in_scope(r)
        .iter()
        .map(|&n| doc.string_value(n).into_owned())
        .collect();
    // A default-namespace *declaration* (xmlns="urn:foo") is a namespace node; only an
    // *undeclaration* (xmlns="") is not. The `prefix.is_none() && uri.is_empty()` skip guard
    // must stay a conjunction — as a disjunction it would drop every default-namespace node.
    assert!(
        uris.iter().any(|u| u == "urn:foo"),
        "default namespace node missing: {uris:?}"
    );
}

#[test]
fn structural_edits_drop_stale_namespace_scopes_and_allow_rematerialization() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><p xmlns:a='urn:one'><x/></p><q xmlns:a='urn:two'/></r>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap();
    let p = root.as_node().child_elements_named("p").next().unwrap();
    let x = p.as_node().child_elements().next().unwrap().handle();
    let q = root
        .as_node()
        .child_elements_named("q")
        .next()
        .unwrap()
        .handle();
    doc.materialize_namespace_nodes().unwrap();
    let old_namespace = doc
        .resolve_element(x)
        .unwrap()
        .namespaces_in_scope()
        .find(|namespace| namespace.prefix() == Some("a"))
        .unwrap()
        .handle();

    doc.edit_element(q).unwrap().append_child(x).unwrap();
    let element = doc.resolve_element(x).unwrap();
    assert_eq!(element.namespace_for_prefix(Some("a")), Some("urn:two"));
    assert_eq!(element.prefix_for_namespace("urn:one"), None);
    assert_eq!(element.prefix_for_namespace("urn:two"), Some("a"));
    let mut bindings = Vec::new();
    element.for_each_namespace_in_scope(|namespace| {
        bindings.push((namespace.prefix(), namespace.uri()));
    });
    assert!(bindings.contains(&(Some("a"), "urn:two")));
    assert!(!bindings.contains(&(Some("a"), "urn:one")));
    assert!(doc.resolve(old_namespace).unwrap().parent().is_none());
    let before = doc.to_xml_string().unwrap();
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(doc.to_xml_string().unwrap(), before);
    let namespaces: Vec<_> = doc
        .resolve_element(x)
        .unwrap()
        .namespaces_in_scope()
        .map(|namespace| {
            assert_eq!(namespace.as_node().parent().unwrap().handle(), x.as_node());
            namespace.handle()
        })
        .collect();
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(
        doc.resolve_element(x)
            .unwrap()
            .namespaces_in_scope()
            .map(NamespaceRef::handle)
            .collect::<Vec<_>>(),
        namespaces
    );

    doc.edit_element(x)
        .unwrap()
        .rename(Some("urn:renamed"), Some("n"), "renamed")
        .unwrap();
    for namespace in namespaces {
        assert!(doc.resolve(namespace).unwrap().parent().is_none());
    }
    doc.materialize_namespace_nodes().unwrap();
    assert!(
        doc.resolve_element(x)
            .unwrap()
            .namespaces_in_scope()
            .all(|namespace| namespace.as_node().parent().unwrap().handle() == x.as_node())
    );
}

#[cfg(feature = "c14n")]
#[test]
fn moved_element_subset_canonicalization_does_not_depend_on_namespace_materialization() {
    let mut outputs = Vec::new();
    for materialized in [false, true] {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r><p xmlns:a='urn:one'><x/></p><q xmlns:a='urn:two'/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap();
        let x = root
            .as_node()
            .child_elements_named("p")
            .next()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .handle();
        let q = root
            .as_node()
            .child_elements_named("q")
            .next()
            .unwrap()
            .handle();
        if materialized {
            doc.materialize_namespace_nodes().unwrap();
        }
        doc.edit_element(q).unwrap().append_child(x).unwrap();
        // Select x-owned namespace nodes, not orphan declarations on its excluded ancestors.
        doc.materialize_namespace_nodes().unwrap();
        let selected = iter::once(x.as_node())
            .chain(
                doc.resolve_element(x)
                    .unwrap()
                    .namespaces_in_scope()
                    .map(|namespace| {
                        assert_eq!(namespace.as_node().parent().unwrap().handle(), x.as_node());
                        namespace.as_node().handle()
                    }),
            )
            .collect::<Vec<_>>();
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = Vec::new();
        for chunk in CanonicalizationEngine::builder()
            .build()
            .canonicalize_subset(&doc, selected, &memory)
        {
            chunk
                .unwrap()
                .consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        outputs.push(output);
    }
    assert_eq!(outputs[0], br#"<x xmlns:a="urn:two"></x>"#);
    assert_eq!(outputs[1], outputs[0]);
}

#[test]
fn appending_materialized_trees_preserves_namespace_owners_and_revision() {
    let mut host = Document::parse_str("<a xmlns:p='urn:p'><b/></a>").unwrap();
    let mut other = Document::parse_str("<other/>").unwrap();
    host.materialize_namespace_nodes().unwrap();
    other.materialize_namespace_nodes().unwrap();

    let b = host
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let p = b
        .namespaces_in_scope()
        .find(|ns| ns.prefix() == Some("p"))
        .unwrap()
        .handle();
    let b = b.as_node().handle();
    let revision = host.revision();
    let imported = host.append_document(&other).unwrap();
    assert_eq!(host.revision(), revision);
    assert_eq!(host.resolve(p).unwrap().parent().unwrap().handle(), b);
    let root = host.resolve(imported).unwrap().first_child().unwrap();
    let xml = {
        let mut bindings = root.as_element().unwrap().namespaces_in_scope();
        let xml = bindings.next().unwrap();
        assert_eq!(xml.prefix(), Some("xml"));
        assert_eq!(xml.uri(), XML_NS);
        assert_eq!(xml.as_node().parent(), Some(root));
        assert!(bindings.next().is_none());
        xml.handle()
    };
    let root = root.handle();

    host.materialize_namespace_nodes().unwrap();
    assert_eq!(host.revision(), revision);
    assert_eq!(host.resolve(p).unwrap().parent().unwrap().handle(), b);
    assert_eq!(host.resolve(xml).unwrap().parent().unwrap().handle(), root);
}

#[test]
fn namespace_materialization_covers_new_subtrees_and_all_arena_trees() {
    for materialized_source in [false, true] {
        let mut doc = Document::parse(StringEventReader::from_str(
            "<r xmlns:a='urn:main'><existing/></r>",
        ))
        .unwrap();
        let root = doc.document_element().unwrap().handle();
        doc.materialize_namespace_nodes().unwrap();
        doc.edit_element(root)
            .unwrap()
            .append_events(StringEventReader::from_str("<added><nested/></added>"))
            .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let mut other = Document::parse(StringEventReader::from_str(
            "<other xmlns:b='urn:other'><child/></other>",
        ))
        .unwrap();
        if materialized_source {
            other.materialize_namespace_nodes().unwrap();
        }
        let appended = doc.append_document(&other).unwrap();
        let detached = doc.create_element("detached").unwrap().into_handle();
        doc.materialize_namespace_nodes().unwrap();
        for tree in [
            doc.root_handle().as_node(),
            appended.as_node(),
            detached.as_node(),
        ] {
            for element in doc
                .resolve(tree)
                .unwrap()
                .descendants_and_self()
                .filter_map(NodeRef::as_element)
            {
                let expected_uri = if element.as_node().root_of().handle() == appended.as_node() {
                    "urn:other"
                } else {
                    "urn:main"
                };
                if element.handle() != detached {
                    assert!(
                        element
                            .namespaces_in_scope()
                            .any(|namespace| namespace.uri() == expected_uri)
                    );
                }
                assert!(
                    element.namespaces_in_scope().all(|namespace| namespace
                        .as_node()
                        .parent()
                        .unwrap()
                        == element.as_node())
                );
            }
        }
    }
}

#[test]
fn namespace_for_prefix_resolution() {
    let doc = rich_document();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = doc
        .cursor_children(root)
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .unwrap();
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(None),
        Some("urn:default")
    );
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("a")),
        Some("urn:a")
    );
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("c")),
        Some("urn:c")
    );
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("xml")),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(
        doc.resolve(elem)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("nope")),
        None
    );

    // xmlns="" resets the default namespace on <reset>; the binding resolves to the
    // empty URI string.
    let reset = doc
        .cursor_children(root)
        .filter(|&c| doc.kind(c) == NodeKind::Element)
        .find(|&c| doc.local_name(c) == Some("reset"))
        .unwrap();
    assert_eq!(
        doc.resolve(reset)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(None),
        Some("")
    );
    // the child of <reset> is in no namespace
    let plain2 = doc
        .child_elements(reset)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(plain2), None);
}

#[test]
fn materialized_namespace_axis_is_cached_and_ordered() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:r" xmlns:p="urn:p"><a xmlns="" xmlns:p="urn:shadow" q="1"><b/></a></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    let before: Vec<_> = doc
        .cursor_namespaces_in_scope(a)
        .into_iter()
        .map(|n| doc.namespace_binding(n).unwrap())
        .collect();
    assert!(
        before
            .iter()
            .any(|(prefix, uri)| prefix.is_some() && *uri == "urn:shadow")
    );
    // XPath 1.0 §5.4 requires the `xml` binding. Exemel lists it last in both forms of the axis.
    assert_eq!(before.last().and_then(|(prefix, _)| *prefix), Some("xml"));

    doc.materialize_namespace_nodes().unwrap();
    let first = doc.cursor_namespaces_in_scope(a);
    let names: Vec<_> = first
        .iter()
        .map(|&n| {
            let (prefix, uri) = doc.namespace_binding(n).unwrap();
            (prefix.map(ToOwned::to_owned), uri.to_owned())
        })
        .collect();
    assert_eq!(
        names,
        vec![
            (Some(String::from("p")), String::from("urn:shadow")),
            (
                Some(String::from("xml")),
                String::from("http://www.w3.org/XML/1998/namespace")
            ),
        ]
    );
    assert_eq!(doc.cursor_parent(*first.last().unwrap()), Some(a));
    assert_eq!(
        LegacyNavigator::cursor_namespace_axis_nodes(&doc, a).unwrap(),
        first,
        "LegacyNavigator sees the materialized in-scope namespace list"
    );
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(doc.cursor_namespaces_in_scope(a), first);
    let attr = doc.cursor_attributes(a).next().unwrap();
    assert_eq!(
        doc.document_order(*first.last().unwrap(), attr),
        Ordering::Less
    );
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.document_order(a, b), Ordering::Less);
}

// ---- The implicit `xml` namespace node is in scope on every element --------------------

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

/// The in-scope bindings of `elem` as sorted `(prefix, uri)` pairs, through the inherent
/// `Document` method.
fn inherent_bindings(doc: &Document, elem: NodeHandle) -> Vec<(Option<String>, String)> {
    let mut out: Vec<(Option<String>, String)> = doc
        .cursor_namespaces_in_scope(elem)
        .into_iter()
        .filter_map(|ns| doc.namespace_binding(ns))
        .map(|(p, u)| (p.map(ToString::to_string), u.to_string()))
        .collect();
    out.sort();
    out
}

/// The same, through the generic `Navigator` path every engine (`XPath`, c14n, XSLT) uses.
fn nav_bindings<N: Navigator + ?Sized>(nav: &N, elem: NodeHandle) -> Vec<(Option<String>, String)> {
    let mut out: Vec<(Option<String>, String)> =
        LegacyNavigator::cursor_namespaces_in_scope(nav, elem)
            .into_iter()
            .filter_map(|ns| nav.namespace_binding(ns))
            .map(|(p, u)| (p.map(ToString::to_string), u.to_string()))
            .collect();
    out.sort();
    out
}

fn element_named(doc: &Document, name: &str) -> NodeHandle {
    doc.cursor_descendants(doc.root_handle().as_node())
        .into_iter()
        .find(|&n| doc.kind(n) == NodeKind::Element && doc.local_name(n) == Some(name))
        .expect("element present")
}

#[test]
fn namespaces_in_scope_yields_the_implicit_xml_binding() {
    const SRC: &str = r#"<r xmlns:a="urn:a"><c xmlns:b="urn:b" xml:lang="en"/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let c = element_named(&doc, "c");
    let xml_binding = (Some(String::from("xml")), String::from(XML_NS));

    // XPath 1.0 §5.4: every element has a namespace node binding `xml`, undeclared.
    assert!(
        inherent_bindings(&doc, c).contains(&xml_binding),
        "Document::namespaces_in_scope must yield the implicit xml binding, got {:?}",
        inherent_bindings(&doc, c)
    );
    assert!(
        nav_bindings(&doc, c).contains(&xml_binding),
        "LegacyNavigator::cursor_namespaces_in_scope must yield the implicit xml binding, got {:?}",
        nav_bindings(&doc, c)
    );
}

/// `XPath` 1.0 §5.4: the nearest `xmlns=""` leaves an element without a default namespace node,
/// whatever the document's namespace cache state.
#[cfg(feature = "xpath")]
#[test]
fn namespace_axis_omits_a_default_undeclaration_in_every_store_state() {
    const SRC: &str = "<r xmlns='u'><e xmlns=''/></r>";
    const EXPR: &str = "count(/*/*/namespace::*)";
    let only_xml = Value::Num(1.0);
    let mut doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    assert_eq!(exemel::xpath::evaluate(&doc, EXPR).unwrap(), only_xml);
    assert_eq!(
        exemel::xpath::evaluate(&doc.namespace_axis_view().unwrap(), EXPR).unwrap(),
        only_xml
    );
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(exemel::xpath::evaluate(&doc, EXPR).unwrap(), only_xml);
    #[cfg(feature = "readonly-dom")]
    {
        let ro =
            ReadOnlyDocument::parse(StringEventReader::from_str(SRC)).expect("document parses");
        assert_eq!(exemel::xpath::evaluate(&ro, EXPR).unwrap(), only_xml);
    }
}

/// An XML 1.1 `xmlns:p=""` undeclares `p`: the element has no `p` binding and no `p` namespace
/// node, whatever the document's namespace cache state.
#[cfg(feature = "xpath")]
#[test]
fn xml11_prefix_undeclaration_is_neither_a_binding_nor_a_namespace_node() {
    const SRC: &str = "<?xml version='1.1'?><r xmlns:p='urn:p'><e xmlns:p=''/></r>";
    const EXPR: &str = "count(/*/*/namespace::*)";
    let only_xml = Value::Num(1.0);
    let mut doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let e = doc
        .document_element()
        .and_then(|r| r.as_node().child_elements().next())
        .expect("e exists");
    assert_eq!(e.namespace_for_prefix(Some("p")), None);
    assert!(e.namespaces_in_scope().all(|ns| ns.prefix() != Some("p")));
    assert_eq!(exemel::xpath::evaluate(&doc, EXPR).unwrap(), only_xml);
    assert_eq!(
        exemel::xpath::evaluate(&doc.namespace_axis_view().unwrap(), EXPR).unwrap(),
        only_xml
    );
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(exemel::xpath::evaluate(&doc, EXPR).unwrap(), only_xml);
    #[cfg(feature = "readonly-dom")]
    {
        let ro =
            ReadOnlyDocument::parse(StringEventReader::from_str(SRC)).expect("document parses");
        assert_eq!(exemel::xpath::evaluate(&ro, EXPR).unwrap(), only_xml);
    }
}

#[test]
fn materialized_and_non_materialized_scopes_agree() {
    const SRC: &str =
        r#"<r xmlns:a="urn:a" xmlns="urn:d"><c xmlns:b="urn:b"><d xmlns:a="urn:a2"/></c></r>"#;
    let mut doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let names = ["r", "c", "d"];
    let before: Vec<Vec<(Option<String>, String)>> = names
        .iter()
        .map(|n| inherent_bindings(&doc, element_named(&doc, n)))
        .collect();
    let before_nav: Vec<Vec<(Option<String>, String)>> = names
        .iter()
        .map(|n| nav_bindings(&doc, element_named(&doc, n)))
        .collect();

    doc.materialize_namespace_nodes().unwrap();
    let after: Vec<Vec<(Option<String>, String)>> = names
        .iter()
        .map(|n| inherent_bindings(&doc, element_named(&doc, n)))
        .collect();
    let after_nav: Vec<Vec<(Option<String>, String)>> = names
        .iter()
        .map(|n| nav_bindings(&doc, element_named(&doc, n)))
        .collect();

    assert_eq!(
        before, after,
        "the materialized and non-materialized namespace axes must agree"
    );
    assert_eq!(before_nav, after_nav);
    assert_eq!(before, before_nav);
}

/// Canonicalization is downstream of the namespace axis: a superfluous `xmlns:xml` declaration
/// must never reach the serializer's declared-namespace chain, or every signature breaks.
#[test]
fn implicit_xml_binding_is_not_a_declared_namespace() {
    const SRC: &str = r#"<r xmlns:a="urn:a"><c xml:lang="en"/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let r = element_named(&doc, "r");
    let c = element_named(&doc, "c");
    assert_eq!(
        doc.cursor_namespaces(r).count(),
        1,
        "only `a` is declared on <r>"
    );
    assert_eq!(
        doc.cursor_namespaces(c).count(),
        0,
        "nothing is declared on <c>"
    );
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("xmlns:xml"), "serialized as {out}");
    assert_eq!(out, r#"<r xmlns:a="urn:a"><c xml:lang="en"></c></r>"#);
}

/// The implicit `xml` namespace node is a single shared arena slot near the front of the arena, so
/// naive id ordering would rank it ahead of the document element. `XPath` 1.0 §5 puts an element's
/// namespace nodes *after* the element, and materialization appends the `xml` binding last, so the
/// shared node must report as document-order-last for the two paths to agree.
#[test]
fn implicit_xml_binding_sorts_document_order_last() {
    const SRC: &str = r#"<r xmlns:a="urn:a"><c/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let r = element_named(&doc, "r");
    let scope = doc.cursor_namespaces_in_scope(r);
    let implicit = *scope.last().expect("at least one binding in scope");
    assert_eq!(doc.namespace_node_name(implicit), Some("xml"));

    for other in doc
        .cursor_descendants(doc.root_handle().as_node())
        .chain(scope.iter().copied())
    {
        if other == implicit {
            continue;
        }
        assert_eq!(
            doc.document_order(implicit, other),
            Ordering::Greater,
            "the implicit xml namespace node must follow every other node"
        );
        assert_eq!(doc.document_order(other, implicit), Ordering::Less);
    }
    assert_eq!(
        doc.cursor_in_document_order(scope).last().copied(),
        Some(implicit)
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_backend_agrees_on_the_implicit_xml_binding() {
    const SRC: &str = r#"<r xmlns:a="urn:a"><c xmlns:b="urn:b"/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(SRC)).expect("document parses");
    let from_doc = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");

    let c_doc = element_named(&doc, "c");
    let find_c = |nav: &ReadOnlyDocument| {
        LegacyNavigatorExt::cursor_descendants(nav, LegacyNavigator::root_handle(nav))
            .into_iter()
            .find(|&n| {
                LegacyNavigator::kind(nav, n) == NodeKind::Element
                    && LegacyNavigator::local_name(nav, n) == Some("c")
            })
            .expect("element present")
    };
    let expected = nav_bindings(&doc, c_doc);
    assert!(expected.contains(&(Some(String::from("xml")), String::from(XML_NS))));
    assert_eq!(expected, nav_bindings(&ro, find_c(&ro)));
    assert_eq!(expected, nav_bindings(&from_doc, find_c(&from_doc)));
}

#[test]
fn namespace_repair_preserves_expanded_names_for_local_default_and_xml_prefix_conflicts() {
    use bytesbuf::mem::GlobalPool;
    use exemel::stream::WriterOptions;
    use exemel::stream::adapters::StringEventReader;

    let memory = GlobalPool::new();
    let round_trip_all = |doc: &Document| -> Vec<Document> {
        let via_string = doc.to_xml_string().unwrap();
        let mut via_chunks = Vec::new();
        for chunk in doc.to_chunks_with_options(
            WriterOptions::default().with_write_declaration(false),
            &memory,
        ) {
            chunk
                .unwrap()
                .consume_all_slices(|slice| via_chunks.extend_from_slice(slice));
        }
        let via_chunks_str = String::from_utf8(via_chunks).unwrap();
        assert_eq!(via_string, via_chunks_str);

        let from_str = Document::parse(StringEventReader::from_str(&via_string)).unwrap();
        let from_events = Document::parse(doc.events()).unwrap();
        vec![from_str, from_events]
    };

    // 1. Renaming root with a local default declaration to no namespace.
    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<r xmlns="urn:a"><c/></r>"#)).unwrap();
    let root_handle = doc.document_element_handle().unwrap();
    doc.edit_element(root_handle)
        .unwrap()
        .rename(None, None, "plain")
        .unwrap();
    for rt in round_trip_all(&doc) {
        let root = rt.document_element().unwrap();
        assert_eq!(root.local_name(), "plain");
        assert_eq!(root.namespace_uri(), None);
        let child = root.as_node().child_elements().next().unwrap();
        assert_eq!(child.local_name(), "c");
        assert_eq!(child.namespace_uri(), Some("urn:a"));
    }

    // 2. Renaming a child with a conflicting local default declaration inside an inherited default namespace.
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<outer xmlns="urn:outer"><inner xmlns="urn:inner"/></outer>"#,
    ))
    .unwrap();
    let inner = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    doc.edit_element(inner)
        .unwrap()
        .rename(None, None, "plain")
        .unwrap();
    for rt in round_trip_all(&doc) {
        let outer = rt.document_element().unwrap();
        assert_eq!(outer.namespace_uri(), Some("urn:outer"));
        let plain = outer.as_node().child_elements().next().unwrap();
        assert_eq!(plain.local_name(), "plain");
        assert_eq!(plain.namespace_uri(), None);
    }

    // 3. Pairing reserved prefix `xml` with a non-XML namespace on an element and an attribute.
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let root_handle = doc.document_element_handle().unwrap();
    let mut root = doc.edit_element(root_handle).unwrap();
    root.rename(Some("urn:custom"), Some("xml"), "elem")
        .unwrap();
    root.set_attribute_ns(Some("urn:attr"), Some("xml"), "flag", "1")
        .unwrap();
    root.set_attribute_ns(Some(XML_NS), Some("xml"), "lang", "en")
        .unwrap();
    let xml = doc.to_xml_string().unwrap();
    assert!(!xml.contains("xmlns:xml="), "must not rebind xml: {xml}");
    for rt in round_trip_all(&doc) {
        let root = rt.document_element().unwrap();
        assert_eq!(root.local_name(), "elem");
        assert_eq!(root.namespace_uri(), Some("urn:custom"));
        assert_ne!(root.qname().prefix, Some("xml"));
        assert_eq!(
            root.attribute_ns(Some("urn:attr"), "flag").as_deref(),
            Some("1")
        );
        assert_eq!(
            root.attribute_ns(Some(XML_NS), "lang").as_deref(),
            Some("en")
        );
    }
}

#[test]
fn unedited_document_honors_omit_duplicate_namespaces() {
    use exemel::stream::WriterOptions;
    use exemel::stream::adapters::StringEventReader;

    let src = r#"<root xmlns="urn:a" xmlns:p="urn:p"><child xmlns="urn:a" xmlns:p="urn:p"><p:leaf xmlns:p="urn:p"/></child></root>"#;
    let doc = Document::parse(StringEventReader::from_str(src)).unwrap();
    let options = WriterOptions::default()
        .with_write_declaration(false)
        .with_omit_duplicate_namespaces(true);
    let out = String::from_utf8(doc.to_bytes_with_options(&options).unwrap()).unwrap();
    assert_eq!(
        out,
        r#"<root xmlns="urn:a" xmlns:p="urn:p"><child><p:leaf></p:leaf></child></root>"#
    );
}
