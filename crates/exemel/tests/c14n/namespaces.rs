#![expect(clippy::unwrap_used, reason = "test code")]
//! Namespace declaration rendering for whole documents and subtrees: superfluous declarations,
//! inherited apex bindings, default-namespace undeclarations, and the visibly utilized
//! prefixes and inclusive prefix lists of exclusive canonicalization.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::c14n;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeSet;
use std::fmt::Write as _;

#[test]
fn wide_indexed_scopes_restore_shadowed_and_default_bindings() {
    let mut declarations: Vec<_> = (0..64)
        .map(|index| (format!("p{index}"), format!("urn:{index}")))
        .collect();
    let mut xml = String::from("<r xmlns='urn:root'");
    for (prefix, uri) in declarations.iter().rev() {
        write!(xml, " xmlns:{prefix}='{uri}'").unwrap();
    }
    xml.push_str("><branch xmlns='' xmlns:p0='urn:inner'><p0:x/></branch><p0:y/></r>");
    declarations.sort();
    let mut expected = String::from("<r xmlns=\"urn:root\"");
    for (prefix, uri) in &declarations {
        write!(expected, " xmlns:{prefix}=\"{uri}\"").unwrap();
    }
    expected.push_str(
        "><branch xmlns=\"\" xmlns:p0=\"urn:inner\"><p0:x></p0:x></branch><p0:y></p0:y></r>",
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let listed = declarations
        .iter()
        .flat_map(|(prefix, _)| [prefix.as_str(), prefix.as_str()])
        .chain(["#default"]);
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::Exclusive,
    ] {
        let options = CanonicalizationEngine::builder()
            .mode(mode)
            .inclusive_prefixes(listed.clone())
            .build();
        assert_eq!(options.collect_document(&doc), expected);
        assert_eq!(
            options
                .collect_reader(&mut StringEventReader::from_str(&xml))
                .unwrap(),
            expected,
        );
    }
}

#[test]
fn redundant_namespace_redeclarations_are_dropped() {
    // Inner redundant redeclaration of the same prefix->uri is dropped.
    let s = c14n(r#"<a xmlns:p="urn:x"><p:b xmlns:p="urn:x"/></a>"#);
    assert_eq!(s, r#"<a xmlns:p="urn:x"><p:b></p:b></a>"#);
}

#[test]
fn namespace_declaration_sorted_default_first() {
    let s = c14n(r#"<a xmlns:z="urn:z" xmlns="urn:d" xmlns:a="urn:a"/>"#);
    assert_eq!(
        s,
        r#"<a xmlns="urn:d" xmlns:a="urn:a" xmlns:z="urn:z"></a>"#
    );
}

#[test]
fn inclusive_apex_renders_inherited_namespace() {
    // A prefixed subtree apex must render the in-scope namespace declared on an ancestor,
    // so the prefix is not left unbound.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><p:e p:a="v"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let inner = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(NavigatorExt::node(&doc, inner).expect("retained source node"));
    assert_eq!(out, r#"<p:e xmlns:p="urn:p" p:a="v"></p:e>"#);
}

#[test]
fn xml_namespace_declaration_is_not_rendered() {
    // An explicit xmlns:xml declaration is implicit in canonical XML and must be omitted,
    // while the xml:lang attribute is still emitted.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:xml="http://www.w3.org/XML/1998/namespace" xml:lang="en"/>"#,
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert_eq!(out, r#"<r xml:lang="en"></r>"#);
    assert!(!out.contains("xmlns:xml"), "out: {out}");
}

#[test]
fn empty_default_namespace_not_spuriously_rendered() {
    // No default namespace is in scope, so xmlns="" must not appear.
    let doc = Document::parse(StringEventReader::from_str("<r><e/></r>")).unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert!(!out.contains("xmlns"), "out: {out}");
}

#[test]
fn whole_document_descendants_are_not_treated_as_subtree_apices() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en" xmlns:p="urn:outer"><a xmlns:p="urn:inner"><p:x/></a><p:y/></r>"#,
    ))
    .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc),
        concat!(
            r#"<r xmlns:p="urn:outer" xml:lang="en">"#,
            r#"<a xmlns:p="urn:inner"><p:x></p:x></a><p:y></p:y></r>"#,
        )
    );
}

#[test]
fn exclusive_omits_unused_namespaces() {
    // `n1` is declared on the root but only `n2` is used on the inner element.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:n1="urn:1" xmlns:n2="urn:2"><n2:e n2:a="v"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let inner = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, inner).expect("retained source node"));
    // Exclusive c14n renders only the visibly-utilized n2 binding, not n1.
    assert!(out.contains("xmlns:n2=\"urn:2\""), "out: {out}");
    assert!(!out.contains("n1"), "out: {out}");
}

#[test]
fn exclusive_inclusive_prefix_list_forces_render() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:n1="urn:1"><e/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let inner = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["n1".to_string()])
        .build();
    let out = opts.collect_subtree(NavigatorExt::node(&doc, inner).expect("retained source node"));
    assert!(out.contains("xmlns:n1=\"urn:1\""), "out: {out}");
}

#[test]
fn exclusive_emits_default_namespace_undeclaration() {
    // Exclusive c14n must undeclare the default namespace with xmlns="" when the output
    // ancestor has a non-empty default but the element does not.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:x"><e xmlns=""/></r>"#,
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_document(&doc);
    assert_eq!(out, r#"<r xmlns="urn:x"><e xmlns=""></e></r>"#);
}

#[test]
fn exclusive_inclusive_default_prefix_and_document_node() {
    // Canonicalizing the whole document (a Document node) with surrounding PIs/comments.
    let doc = Document::parse(StringEventReader::from_str(
        "<?pi d?><!--c--><r xmlns=\"urn:d\"><a/></r>",
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc);
    assert!(out.contains("<?pi d?>"));
    assert!(out.contains("xmlns=\"urn:d\""));
    // Exclusive with an inclusive prefix list naming the default namespace.
    let doc = Document::parse(StringEventReader::from_str("<r xmlns=\"urn:d\"><e/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let inner = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["#default".to_string()])
        .build();
    let out = opts.collect_subtree(NavigatorExt::node(&doc, inner).expect("retained source node"));
    assert!(out.contains("xmlns=\"urn:d\""), "out: {out}");
}

#[test]
fn exclusive_default_prefix_list_preserves_default_namespace_undeclaration() {
    // With #default in InclusiveNamespaces, the default namespace is handled like
    // inclusive c14n. A prefixed element that locally undeclares the default
    // namespace must therefore emit xmlns="" to clear the output ancestor's default.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:e xmlns=""/></r>"#,
    ))
    .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["#default".to_string()])
        .build();
    let out = opts.collect_document(&doc);
    assert_eq!(
        out,
        r#"<r xmlns="urn:d"><p:e xmlns="" xmlns:p="urn:p"></p:e></r>"#
    );
}

#[test]
fn exclusive_default_prefix_list_forces_unused_default_ns() {
    // The default namespace is in scope but not visibly used by the prefixed element `p:e`.
    // Listing `#default` in InclusiveNamespaces forces it to be rendered.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:x"><p:e xmlns:p="urn:p" p:a="v"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let e = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["#default".to_string()])
        .build();
    let out = opts.collect_subtree(NavigatorExt::node(&doc, e).expect("retained source node"));
    assert!(
        out.contains(r#"xmlns="urn:x""#),
        "forced default not rendered: {out}"
    );
    // Without the list, the unused default is omitted.
    let out2 = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, e).expect("retained source node"));
    assert!(
        !out2.contains(r#"xmlns="urn:x""#),
        "default should be omitted: {out2}"
    );
}

#[test]
fn exclusive_default_inclusive_prefix_uses_any_matching_entry_and_never_renders_xml() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:outer" xmlns:p="urn:p"><p:e xmlns=""/></r>"#,
    ))
    .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["not-present".to_string(), "#default".to_string()])
        .build();
    assert_eq!(
        opts.collect_document(&doc),
        r#"<r xmlns="urn:outer"><p:e xmlns="" xmlns:p="urn:p"></p:e></r>"#
    );

    let mut namespaced = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    namespaced.materialize_namespace_nodes().unwrap();
    let root = namespaced
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let xml = namespaced
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| {
            namespaced
                .namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix == Some("xml"))
        })
        .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(vec!["xml".to_string()])
            .build()
            .collect_subset(&namespaced, &BTreeSet::from([root, xml])),
        "<r></r>"
    );
}

#[test]
fn exclusive_listed_prefixes_follow_shadowing_through_undeclaring_descendants() {
    let input = r#"<r xmlns:p="urn:p" xmlns="urn:d"><a><b xmlns:p="urn:q"><c/></b><d/></a></r>"#;
    let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(["p", "#default"])
        .build();
    let expected =
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><a><b xmlns:p="urn:q"><c></c></b><d></d></a></r>"#;
    assert_eq!(opts.collect_document(&doc), expected);
    assert_eq!(
        opts.collect_reader(&mut StringEventReader::from_str(input))
            .unwrap(),
        expected
    );
    let c = doc
        .root()
        .as_node()
        .descendants()
        .find(|node| node.local_name() == Some("c"))
        .unwrap();
    assert_eq!(
        opts.collect_subtree(c),
        r#"<c xmlns="urn:d" xmlns:p="urn:q"></c>"#
    );
}

#[test]
fn exclusive_inherited_default_ns_not_spuriously_undeclared() {
    // `<e>` inherits a non-empty default namespace from `<r>`. Exclusive c14n must render
    // `xmlns="urn:x"` and must NOT additionally emit an `xmlns=""` undeclaration.
    let doc = Document::parse(StringEventReader::from_str(r#"<r xmlns="urn:x"><e/></r>"#)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let e = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, e).expect("retained source node"));
    assert_eq!(out, r#"<e xmlns="urn:x"></e>"#);
    assert!(
        !out.contains(r#"xmlns="""#),
        "spurious undeclaration: {out}"
    );
}

#[test]
fn exclusive_descendant_inherited_default_not_undeclared() {
    // Processing the *descendant* `e` (not the apex) with a non-empty default namespace already
    // rendered by the output-ancestor `a`: `default_namespace_absent` must be false so no spurious
    // `xmlns=""` undeclaration is emitted on `e`.
    let doc = Document::parse(StringEventReader::from_str(r#"<a xmlns="urn:x"><e/></a>"#)).unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, a).expect("retained source node"));
    assert_eq!(out, r#"<a xmlns="urn:x"><e></e></a>"#);
    assert!(
        !out.contains(r#"xmlns="""#),
        "spurious undeclaration: {out}"
    );
}

#[test]
fn exclusive_resolves_a_prefix_shadowed_at_several_depths() {
    // The in-scope set is maintained incrementally down the walk, so a prefix redeclared at
    // several depths must resolve to the nearest declaration at each use, and the scope must be
    // popped again for a following sibling rather than leaking outward.
    let doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:1"><a xmlns:p="urn:2"><b xmlns:p="urn:3"><p:deep/></b><p:mid/></a><p:top/></r>"#))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_document(&doc);
    assert_eq!(
        out,
        concat!(
            r#"<r><a><b><p:deep xmlns:p="urn:3"></p:deep></b>"#,
            r#"<p:mid xmlns:p="urn:2"></p:mid></a>"#,
            r#"<p:top xmlns:p="urn:1"></p:top></r>"#,
        )
    );
}

#[test]
fn exclusive_subtree_apex_inherits_bindings_from_outside_the_subtree() {
    // The apex's in-scope set seeds the stack, so a binding declared above the subtree is still
    // resolvable at the apex and at every depth beneath it.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:1"><mid><p:apex><p:leaf/></p:apex></mid></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mid = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let apex = doc
        .child_elements(mid)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, apex).expect("retained source node"));
    assert_eq!(out, r#"<p:apex xmlns:p="urn:1"><p:leaf></p:leaf></p:apex>"#);
}

#[test]
fn exclusive_undeclaration_scope_is_popped_for_a_following_sibling() {
    // An `xmlns=""` on one child must not survive into its sibling: `b` still inherits the root's
    // default namespace, which the root already rendered, so `b` renders nothing. A stack that
    // failed to pop `a`'s undeclaration would make `b` look like it had no default namespace and
    // re-render `xmlns="urn:x"` on it.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:x"><a xmlns=""/><b/></r>"#,
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_document(&doc);
    assert_eq!(out, r#"<r xmlns="urn:x"><a xmlns=""></a><b></b></r>"#);
}

#[test]
fn exclusive_siblings_render_only_their_own_utilized_prefixes() {
    // Two siblings each utilize a different prefix declared on their shared parent. Exclusive c14n
    // must render `xmlns:a` on the first and `xmlns:b` on the second, and neither on the other:
    // "visibly utilized" is a per-element property. This is the discriminating case for the
    // per-element working buffers the walk reuses — a buffer carried over from a preceding sibling
    // would make `b:y` render `a`'s binding as well, which the whole-document tests do not catch
    // because every other shape either shares one prefix or has no siblings using distinct ones.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:a="urn:a" xmlns:b="urn:b"><a:x/><b:y/></r>"#,
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_document(&doc);
    assert_eq!(
        out, r#"<r><a:x xmlns:a="urn:a"></a:x><b:y xmlns:b="urn:b"></b:y></r>"#,
        "out: {out}"
    );
}

#[test]
fn exclusive_candidate_scan_keeps_later_bound_prefixes_and_deduplicates_them() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><e p:a="1" p:b="2"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert_eq!(out, r#"<e xmlns:p="urn:p" p:a="1" p:b="2"></e>"#);
    assert_eq!(out.matches("xmlns:p=").count(), 1);
}

#[test]
fn exclusive_prefix_matching_accepts_any_listed_prefix_not_every_prefix() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:e xmlns=""/></r>"#,
    ))
    .unwrap();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec![
            "not-in-scope".to_string(),
            "#default".to_string(),
            "p".to_string(),
        ])
        .build();
    assert_eq!(
        opts.collect_document(&doc),
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:e xmlns=""></p:e></r>"#
    );
}

#[test]
fn exclusive_default_namespace_candidate_does_not_hide_a_later_prefix() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="" xmlns:p="urn:p"><e p:a="1"/></r>"#,
    ))
    .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_document(&doc),
        r#"<r><e xmlns:p="urn:p" p:a="1"></e></r>"#
    );
}
