#![expect(clippy::unwrap_used, reason = "test code")]
//! Inheritance of `xml:*` attributes onto canonicalization apices, and the Canonical XML 1.1
//! `xml:base` fix-up, which preserves RFC 3986-significant differences (such as empty path
//! segments) so that distinct documents never canonicalize to the same bytes.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::legacy_dom::LegacyNavigatorExt;
use crate::support::collect;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeSet;
use std::iter;

fn c14n11_apex(xml: &str) -> String {
    let doc = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::default()));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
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
    CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"))
}

/// Canonicalize the grandchild rather than the direct child, so the `xml:base` chain has three
/// links: the outermost ancestor, a middle ancestor, and the apex's own value.
fn c14n11_grandchild(xml: &str) -> String {
    let doc = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::default()));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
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
    CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, apex).expect("retained source node"))
}

#[test]
fn c14n11_base_fixup_preserves_terminal_dot_segment_slashes() {
    for (parent, child, expected) in [
        ("a/", "b/.", "a/b/"),
        ("a/", "b/..", "a/"),
        ("../", "b/..", "../"),
        ("a/", "b//..", "a/b/"),
        ("a/", "b/.?q#f", "a/b/?q#f"),
        ("a/", "b/../", "a/"),
    ] {
        let xml = format!("<r xml:base='{parent}'><c xml:base='{child}'/></r>");
        assert_eq!(
            c14n11_apex(&xml),
            format!("<c xml:base=\"{expected}\"></c>"),
        );
    }
    assert_ne!(
        c14n11_apex("<r xml:base='a/'><c xml:base='b'/></r>"),
        c14n11_apex("<r xml:base='a/'><c xml:base='b/.'/></r>"),
    );
}

#[test]
fn inclusive_inherits_xml_attributes_to_apex() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en"><child><g/></child></r>"#,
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
    // Canonicalizing the child subtree inherits xml:lang from the ancestor.
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(out.contains(r#"xml:lang="en""#), "out: {out}");
    // Exclusive mode does NOT inherit xml:lang.
    let excl = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(!excl.contains("xml:lang"), "excl: {excl}");
}

#[test]
fn inclusive_inherits_distinct_xml_attr_despite_own_xml_attr() {
    // The apex owns `xml:space`; it must still inherit the ancestor's *different* `xml:lang`.
    // (The dedup predicate must match on BOTH namespace and local name, not either alone.)
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en"><child xml:space="preserve"><g/></child></r>"#,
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
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(
        out.contains(r#"xml:lang="en""#),
        "xml:lang not inherited: {out}"
    );
    assert!(
        out.contains(r#"xml:space="preserve""#),
        "own xml:space lost: {out}"
    );
}

#[test]
fn inclusive_dedups_ancestor_xml_attr_shadowed_by_own() {
    // The apex owns `xml:lang="fr"`, shadowing the ancestor `xml:lang="en"`, which must NOT be
    // inherited (the dedup must recognize the same-namespace, same-local attribute).
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en"><child xml:lang="fr"><g/></child></r>"#,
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
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(out.contains(r#"xml:lang="fr""#), "own xml:lang lost: {out}");
    assert!(
        !out.contains(r#""en""#),
        "shadowed ancestor xml:lang wrongly inherited: {out}"
    );
}

#[test]
fn xml_attribute_inheritance_scans_past_plain_and_shadowed_attributes() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r plain="x" xml:lang="en" xml:space="preserve"><m xml:lang="fr"><child/></m></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let middle = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child = doc
        .child_elements(middle)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node")),
        r#"<child xml:lang="fr" xml:space="preserve"></child>"#
    );
}

#[test]
fn xml_id_inheritance_depends_on_the_canonicalization_version() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:id="x1" xml:lang="en"><child><g/></child></r>"#,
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
    for (mode, expected) in [
        (
            CanonicalizationMode::InclusiveXml10,
            r#"<child xml:id="x1" xml:lang="en"><g></g></child>"#,
        ),
        (
            CanonicalizationMode::InclusiveXml11,
            r#"<child xml:lang="en"><g></g></child>"#,
        ),
        (CanonicalizationMode::Exclusive, "<child><g></g></child>"),
    ] {
        let out = CanonicalizationEngine::builder()
            .mode(mode)
            .build()
            .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
        assert_eq!(out, expected);
    }
}

#[test]
fn selected_parent_prevents_reinheriting_xml_attributes() {
    let doc = Document::parse(StringEventReader::from_str(r#"<a xml:lang="en"><b/></a>"#)).unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let set: BTreeSet<_> = [a, b].into_iter().collect();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &set),
        "<a><b></b></a>"
    );
}

#[test]
fn inclusive_10_leaves_apex_xml_base_unfixed() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.org/a/b/"><child xml:base="../c/"><g/></child></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml10)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(out.contains(r#"xml:base="../c/""#), "out: {out}");
    assert!(!out.contains("http://example.org/a/c/"), "out: {out}");
}

#[test]
fn inclusive_xml10_subset_inherits_xml_base() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<a xml:base="dir/"><b/></a>"#,
    ))
    .unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let set: BTreeSet<_> = iter::once(b).collect();
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml10)
            .build()
            .collect_subset(&doc, &set),
        r#"<b xml:base="dir/"></b>"#
    );
}

#[test]
fn inclusive_11_fixes_up_relative_xml_base_chain() {
    // The apex (<child>) has a relative xml:base; the ancestor has an absolute one. C14N 1.1
    // resolves them into a single absolute base on the apex.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.org/a/b/"><child xml:base="../c/"><g/></child></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(
        out.contains(r#"xml:base="http://example.org/a/c/""#),
        "out: {out}"
    );
}

#[test]
fn inclusive_11_inherits_absolute_xml_base_to_apex() {
    // Apex has no own xml:base; it inherits the ancestor's absolute base.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.org/here/"><child><g/></child></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert!(
        out.contains(r#"xml:base="http://example.org/here/""#),
        "out: {out}"
    );
}

#[test]
fn xml11_xml_base_is_resolved_chain_not_raw_inherit() {
    // C14N 1.1: the apex `xml:base` is the RFC 3986 resolution of the ancestor chain, applied once.
    // A raw per-ancestor inheritance (or double application) yields a different value.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.com/a/"><m xml:base="b/"><child/></m></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let m = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child = doc
        .child_elements(m)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert_eq!(out, r#"<child xml:base="http://example.com/a/b/"></child>"#);
}

#[test]
fn xml11_non_base_xml_attr_does_not_become_base() {
    // Only `xml:base` participates in the base fix-up; `xml:lang` must not be mistaken for it.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en"><child/></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert_eq!(out, r#"<child xml:lang="en"></child>"#);
    assert!(
        !out.contains("xml:base"),
        "xml:lang wrongly treated as base: {out}"
    );
}

#[test]
fn xml11_apex_own_base_combined_with_ancestor() {
    // The apex's own xml:base must be resolved against the ancestor chain (own base found by
    // the `local == "base"` position lookup), not left raw or duplicated.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.com/a/"><child xml:base="c/d"/></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert_eq!(
        out,
        r#"<child xml:base="http://example.com/a/c/d"></child>"#
    );
}

#[test]
fn xml11_base_fixup_ignores_non_base_xml_attr() {
    // The apex owns `xml:lang` (an xml-namespaced but non-base attribute). The base fix-up must
    // locate the (absent) own `xml:base` by full name and NOT overwrite `xml:lang`.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.com/a/"><child xml:lang="en"/></r>"#,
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
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"));
    assert_eq!(
        out,
        r#"<child xml:base="http://example.com/a/" xml:lang="en"></child>"#
    );
}

#[test]
fn xml11_base_resolution_handles_rooted_and_relative_dot_paths() {
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();

    let rooted = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="/a/file"><e xml:base="child"/></r>"#,
    ))
    .unwrap();
    let root = rooted
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = rooted
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        opts.collect_subtree(NavigatorExt::node(&rooted, elem).expect("retained source node")),
        r#"<e xml:base="/a/child"></e>"#
    );

    let relative = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="a"><m xml:base="b"><e xml:base="../c"/></m></r>"#,
    ))
    .unwrap();
    let root = relative
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let middle = relative
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let elem = relative
        .child_elements(middle)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        opts.collect_subtree(NavigatorExt::node(&relative, elem).expect("retained source node")),
        r#"<e xml:base="a/c"></e>"#
    );

    let dotted = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="left/."><e xml:base="right"/></r>"#,
    ))
    .unwrap();
    let root = dotted
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = dotted
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        opts.collect_subtree(NavigatorExt::node(&dotted, elem).expect("retained source node")),
        r#"<e xml:base="left/right"></e>"#
    );
}

#[test]
fn xml11_absolute_and_rooted_last_base_remain_absolute() {
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    let absolute = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="relative"><e xml:base="http://example.test/a/./b"/></r>"#,
    ))
    .unwrap();
    let root = absolute
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = absolute
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        opts.collect_subtree(NavigatorExt::node(&absolute, elem).expect("retained source node")),
        r#"<e xml:base="http://example.test/a/./b"></e>"#
    );
}

#[test]
fn xml11_subset_base_fixup_stops_at_output_ancestor() {
    let doc = Document::parse(StringEventReader::from_str(r#"<r xml:base="http://example.test/root/" plain="x"><m xml:base="middle/" plain="y"><c/></m></r>"#))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let middle = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child = doc
        .child_elements(middle)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let root_base = doc
        .node(root)
        .unwrap()
        .as_element()
        .unwrap()
        .attributes()
        .find(|a| a.local_name() == "base")
        .unwrap()
        .as_node()
        .handle();
    let set: BTreeSet<_> = [root, root_base, child].into_iter().collect();

    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out,
        r#"<r xml:base="http://example.test/root/"><c xml:base="middle/"></c></r>"#
    );
}

#[test]
fn xml11_subset_base_fixup_ignores_bases_above_the_output_ancestor() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<top xml:base="http://example.test/top/"><r><m xml:base="middle/"><c/></m></r></top>"#,
    ))
    .unwrap();
    let top = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let root = doc
        .child_elements(top)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let middle = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child = doc
        .child_elements(middle)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    // `top` sits above the output ancestor `r`, which already carries its base.
    let set: BTreeSet<_> = [root, child].into_iter().collect();

    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out,
        r#"<r xml:base="http://example.test/top/"><c xml:base="middle/"></c></r>"#
    );
}

#[test]
fn xml11_subset_does_not_inherit_xml_base_from_an_output_ancestor() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.test/root/"><m><c/></m></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let middle = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child = doc
        .child_elements(middle)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let root_base = doc
        .node(root)
        .unwrap()
        .as_element()
        .unwrap()
        .attributes()
        .find(|a| a.local_name() == "base")
        .unwrap()
        .as_node()
        .handle();
    let set: BTreeSet<_> = [root, root_base, child].into_iter().collect();

    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out,
        r#"<r xml:base="http://example.test/root/"><c></c></r>"#
    );
}

#[test]
fn xml_base_chain_distinguishes_absolute_relative_and_empty_segments() {
    let options = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    let absolute = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="http://example.test/a//b/"><x xml:base="../c"/></r>"#,
    ))
    .unwrap();
    let absolute_root = absolute
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let absolute_apex = absolute
        .child_elements(absolute_root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        options.collect_subtree(
            NavigatorExt::node(&absolute, absolute_apex).expect("retained source node")
        ),
        r#"<x xml:base="http://example.test/a//c"></x>"#
    );
    let relative = Document::parse(StringEventReader::from_str(
        r#"<r xml:base="left"><x xml:base="right"/></r>"#,
    ))
    .unwrap();
    let relative_root = relative
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let relative_apex = relative
        .child_elements(relative_root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        options.collect_subtree(
            NavigatorExt::node(&relative, relative_apex).expect("retained source node")
        ),
        r#"<x xml:base="left/right"></x>"#
    );
}

#[test]
fn omitted_apex_xml_attributes_shadow_ancestor_attributes() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:id="outer" xml:lang="en"><child xml:id="inner" xml:lang="fr"/></r>"#,
    ))
    .expect("shadowing fixture must parse");
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("fixture root");
    let child = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .expect("fixture child");
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let engine = CanonicalizationEngine::builder().mode(mode).build();
        assert_eq!(
            collect(engine.canonicalize_subset(&doc, [child], crate::support::memory())),
            b"<child></child>"
        );
        assert_eq!(
            collect(engine.canonicalize_subtree(
                NavigatorExt::node(&doc, child).expect("retained canonical subtree"),
                crate::support::memory()
            )),
            br#"<child xml:id="inner" xml:lang="fr"></child>"#
        );
    }
}

#[test]
fn xml_base_components_stay_distinct_in_subtrees_and_subsets() {
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    for (outer, inner, expected) in [
        ("a/", "c", "a/c"),
        ("a/", "b?x/../c", "a/b?x/../c"),
        ("a/?old/../q", "?new/../q", "a/?new/../q"),
        ("a/?old", "?", "a/?"),
        ("a/?old", "#fragment?x/../c", "a/?old#fragment?x/../c"),
        ("a/?old/../q", "#part/../f", "a/?old/../q#part/../f"),
        ("a/?old", "", "a/?old"),
        ("a/?old", "b#part/../f", "a/b#part/../f"),
        ("a/", "/b?x/../c", "/b?x/../c"),
        ("a/", "//host/b?x/../c", "//host/b?x/../c"),
        ("a/", "https://host/b?x/../c", "https://host/b?x/../c"),
        ("https://host/a/", "../b?x/../c", "https://host/b?x/../c"),
        (
            "https://host/a/?old",
            "?new/../q",
            "https://host/a/?new/../q",
        ),
        ("../a//", "b/../c?x/../q", "../a//c?x/../q"),
    ] {
        let doc = Document::parse(StringEventReader::from_str(
            &(format!(r#"<r xml:base="{outer}"><omit><c xml:base="{inner}"/></omit></r>"#)),
        ))
        .expect("xml:base fixture must parse");
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .expect("fixture must have a root");
        let omit = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .expect("fixture must have an omitted ancestor");
        let child = doc
            .child_elements(omit)
            .map(|element| element.as_node().handle())
            .next()
            .expect("fixture must have a selected child");
        let expected = format!(r#"<c xml:base="{expected}"></c>"#).into_bytes();
        assert_eq!(
            collect(engine.canonicalize_subtree(
                NavigatorExt::node(&doc, child).expect("retained canonical subtree"),
                crate::support::memory()
            )),
            expected,
            "subtree {outer:?} + {inner:?}",
        );
        let mut selected = BTreeSet::from([child]);
        selected.extend(
            doc.node(child)
                .expect("selected child node")
                .as_element()
                .expect("selected child element")
                .attributes()
                .map(|attr| attr.as_node().handle()),
        );
        assert_eq!(
            collect(engine.canonicalize_subset(
                &doc,
                selected.iter().copied(),
                crate::support::memory()
            )),
            expected,
            "subset {outer:?} + {inner:?}",
        );
    }
}

/// `a//c` is **not** equivalent to `a/c` under RFC 3986 (§3.3: an empty path segment is a real
/// segment; `remove_dot_segments` never collapses `//`), so two documents with *different*
/// `xml:base` values must not canonicalize to byte-identical output.
#[test]
fn empty_path_segments_in_xml_base_do_not_collide() {
    let double = c14n11_apex(r#"<r><child xml:base="a//c"/></r>"#);
    let single = c14n11_apex(r#"<r><child xml:base="a/c"/></r>"#);

    assert_ne!(
        double, single,
        "`a//c` and `a/c` are different URI references and must not canonicalize identically"
    );
    assert!(double.contains(r#"xml:base="a//c""#), "out: {double}");
    assert!(single.contains(r#"xml:base="a/c""#), "out: {single}");
}

/// The same collision, reached through an inherited (multi-element) chain rather than a lone
/// `xml:base` — the join must preserve empty segments too.
#[test]
fn empty_path_segments_survive_an_inherited_xml_base_chain() {
    let double = c14n11_apex(r#"<r xml:base="d/"><child xml:base="a//c"/></r>"#);
    let single = c14n11_apex(r#"<r xml:base="d/"><child xml:base="a/c"/></r>"#);

    assert_ne!(double, single);
    assert!(double.contains(r#"xml:base="d/a//c""#), "out: {double}");
    assert!(single.contains(r#"xml:base="d/a/c""#), "out: {single}");
}

/// An `xml:base` with nothing to inherit is not "fixed up" at all — there is no ancestor base to
/// absorb, so rewriting it can only lose information the signer intended to sign.
#[test]
fn xml_base_with_no_ancestor_chain_is_emitted_verbatim() {
    for value in ["./a/./c", "a/b/../c", "a//c", "../x/", "a/c"] {
        let out = c14n11_apex(&format!(r#"<r><child xml:base="{value}"/></r>"#));
        assert!(
            out.contains(&format!(r#"xml:base="{value}""#)),
            "{value} was rewritten: {out}"
        );
    }
}

/// Dot-segment removal is still applied where RFC 3986 *does* require it: when a relative
/// reference is actually resolved against an inherited base.
#[test]
fn dot_segments_are_resolved_against_an_inherited_base() {
    let out = c14n11_apex(r#"<r xml:base="http://example.org/a/b/"><child xml:base="../c/"/></r>"#);
    assert!(
        out.contains(r#"xml:base="http://example.org/a/c/""#),
        "out: {out}"
    );
}

/// An absolute `xml:base` partway up the chain replaces everything accumulated from outer,
/// relative ancestors — it does not get directory-joined onto them — and a further relative
/// value below it still resolves against that absolute replacement.
#[test]
fn absolute_xml_base_in_the_chain_replaces_the_outer_relative_accumulation() {
    let out = c14n11_grandchild(
        r#"<g xml:base="rel1"><r xml:base="http://example.org/base/"><child xml:base="tail"/></r></g>"#,
    );
    assert!(
        out.contains(r#"xml:base="http://example.org/base/tail""#),
        "out: {out}"
    );
}

/// Joining two relative `xml:base` values inserts the missing `/` between them (`d` + `e` is
/// `d/e`, not `de`), and neither value contains a URI scheme, so the scheme scan for both falls
/// through to the end of the string without ever hitting a delimiter.
#[test]
fn joining_relative_xml_base_values_inserts_a_missing_separator() {
    let out = c14n11_apex(r#"<r xml:base="d"><child xml:base="e"/></r>"#);
    assert!(out.contains(r#"xml:base="d/e""#), "out: {out}");
}

/// A `..` segment pops the immediately preceding real segment off the join, exactly as RFC 3986
/// §5.2.4 `remove_dot_segments` does for an absolute reference.
#[test]
fn dot_segment_removal_pops_the_preceding_relative_segment() {
    let out = c14n11_apex(r#"<r xml:base="a/b"><child xml:base="../c"/></r>"#);
    assert!(out.contains(r#"xml:base="a/c""#), "out: {out}");
}

/// Leading `..` segments with nothing left to pop accumulate instead of being dropped: joining
/// `..` and `../c` must keep both `..`s (`../../c`), whether the stack was empty or its top was
/// itself a `..`.
#[test]
fn dot_segment_removal_accumulates_unpoppable_leading_dotdot_segments() {
    let out = c14n11_apex(r#"<r xml:base=".."><child xml:base="../c"/></r>"#);
    assert!(out.contains(r#"xml:base="../../c""#), "out: {out}");
}

#[cfg(feature = "xpath")]
#[test]
fn subset_walk_restores_xml_attributes_between_siblings() {
    use exemel::xpath::XPath;

    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="fr"><a xml:lang="en"><x/></a><b xml:space="preserve"><y/></b><c><z/></c></r>"#,
    ))
    .unwrap();
    let select = |expression: &str| {
        XPath::compile(expression)
            .unwrap()
            .select_nodes(NavigatorExt::node(&doc, doc.root_handle().as_node()).unwrap())
            .unwrap()
            .into_iter()
            .collect::<BTreeSet<_>>()
    };
    let engine = CanonicalizationEngine::builder().build();
    assert_eq!(
        engine.collect_subset(&doc, &select("(//. | //@*)")),
        engine.collect_document(&doc)
    );
    let without_branches = select(
        "(/ | //node()[not(self::a or self::b or self::c)] | //@*[not(parent::a or parent::b or parent::c)])",
    );
    assert_eq!(
        engine.collect_subset(&doc, &without_branches),
        r#"<r xml:lang="fr"><x xml:lang="en"></x><y xml:lang="fr" xml:space="preserve"></y><z xml:lang="fr"></z></r>"#
    );
}

#[test]
fn xml11_subset_does_not_resurrect_excluded_apex_xml_base() {
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();

    // Case 1: apex's own @xml:base is excluded and no omitted ancestor carries xml:base.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root><child xml:base="child/"/></root>"#,
    ))
    .unwrap();
    let child = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .as_node()
        .handle();
    assert_eq!(
        engine.collect_subset(&doc, &BTreeSet::from([child])),
        "<child></child>"
    );

    // Case 2: omitted ancestor has xml:base="outer/", apex has xml:base="child/" excluded from subset.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root xml:base="outer/"><child xml:base="child/"/></root>"#,
    ))
    .unwrap();
    let child_el = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let child = child_el.as_node().handle();
    let child_base = child_el.attributes().next().unwrap().as_node().handle();
    assert_eq!(
        engine.collect_subset(&doc, &BTreeSet::from([child])),
        r#"<child xml:base="outer/"></child>"#
    );
    // When the apex's own @xml:base IS in the subset, it combines with the omitted ancestor's base.
    assert_eq!(
        engine.collect_subset(&doc, &BTreeSet::from([child, child_base])),
        r#"<child xml:base="outer/child/"></child>"#
    );
}

#[test]
fn xml11_deep_relative_xml_base_chain_and_many_sibling_apexes_stay_linear() {
    use core::fmt::Write as _;

    let depth = 300;
    let siblings = 120;
    let mut xml = String::new();
    for i in 0..depth {
        let _ = write!(xml, r#"<a xml:base="d{i}/">"#);
    }
    for j in 0..siblings {
        let _ = write!(xml, r#"<leaf xml:base="s{j}"/>"#);
    }
    for _ in 0..depth {
        xml.push_str("</a>");
    }
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut selected = BTreeSet::new();
    let mut cur = doc.document_element().unwrap();
    for _ in 1..depth {
        cur = cur.as_node().child_elements().next().unwrap();
    }
    for leaf in cur.as_node().child_elements() {
        selected.insert(leaf.as_node().handle());
        for attr in leaf.attributes() {
            selected.insert(attr.as_node().handle());
        }
    }
    let mut prefix = String::new();
    for i in 0..depth {
        let _ = write!(prefix, "d{i}/");
    }
    let mut expected = String::new();
    for j in 0..siblings {
        let _ = write!(expected, r#"<leaf xml:base="{prefix}s{j}"></leaf>"#);
    }
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    assert_eq!(engine.collect_subset(&doc, &selected), expected);
}

#[test]
fn xml11_base_resolution_covers_rfc3986_authority_dot_and_scheme_edge_cases() {
    use core::fmt::Write as _;

    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml11)
        .build();
    let cases: &[(&[&str], &str)] = &[
        (&["a/", "b/", "/c"], "/c"),
        (
            &["http://example.test/a/b", "//other.example/x/../y?q#f"],
            "http://other.example/y?q#f",
        ),
        (
            &["http://example.test", "rel/sub"],
            "http://example.test/rel/sub",
        ),
        (
            &["http://example.test/a/b/", "c/", "./d"],
            "http://example.test/a/b/c/d",
        ),
        (
            &["http://example.test/a/b/", "c/", "."],
            "http://example.test/a/b/c/",
        ),
        (
            &["http://example.test/a/b/", "c/", "../d"],
            "http://example.test/a/b/d",
        ),
        (
            &["http://example.test/a/b/", "c/", ".."],
            "http://example.test/a/b/",
        ),
        (&["urn:foo", "bar", "baz"], "urn:baz"),
        (
            &["http://example.test/a/", "1:foo"],
            "http://example.test/a/1:foo",
        ),
        (
            &["http://example.test/a/", "a_b:foo"],
            "http://example.test/a/a_b:foo",
        ),
        (&["urn:foo", "../bar"], "urn:bar"),
        (&["urn:foo", "./bar"], "urn:bar"),
        (&["http://example.test/a/", "/./b"], "http://example.test/b"),
        (&["http://example.test/a/", "/."], "http://example.test/"),
        (
            &["http://example.test/a/b/", "c/.."],
            "http://example.test/a/b/",
        ),
        (&["urn:foo", "."], "urn:"),
        (&["urn:foo", ".."], "urn:"),
    ];

    for &(chain, expected) in cases {
        let mut xml = String::new();
        for (idx, base) in chain.iter().enumerate() {
            let _ = write!(xml, r#"<e{idx} xml:base="{base}">"#);
        }
        xml.push_str("<leaf/>");
        for idx in (0..chain.len()).rev() {
            let _ = write!(xml, "</e{idx}>");
        }
        let doc = Document::parse_str(&xml).expect("fixture parses");
        let mut cur = doc.document_element().expect("root").as_node();
        for _ in 0..chain.len() {
            cur = cur.child_elements().next().expect("child").as_node();
        }
        assert_eq!(
            engine.collect_subtree(cur),
            format!(r#"<leaf xml:base="{expected}"></leaf>"#),
            "chain={chain:?}"
        );
    }
}
