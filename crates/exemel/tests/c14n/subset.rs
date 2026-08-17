#![expect(clippy::unwrap_used, reason = "test code")]
//! Document-subset (node-set) canonicalization in every mode: node selection, document order,
//! document-level markup, orphan namespace nodes, and namespace scope restoration between
//! siblings.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::collect;
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::Navigator;
#[cfg(feature = "xpath")]
use exemel::dom::NavigatorExt;
use exemel::dom::NodeHandle;
use exemel::dom::SourceDocument;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xpath")]
use exemel::xpath::XPath;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::iter;

#[test]
fn document_kind_fragment_views_keep_their_child_apex_inherited_namespace_context() {
    let mut provider = crate::tiny_document::TinyDocument::parse_provider(
        "<outer xmlns:p='urn:p' xml:lang='en'><holder><p:leaf/></holder></outer>",
    );
    let holder = provider
        .rows
        .iter_mut()
        .find(|row| row.name.as_ref().is_some_and(|name| name.local == "holder"))
        .unwrap();
    holder.kind = NodeKind::Document;
    holder.name = None;
    holder.expanded = None;
    let source = SourceDocument::new(provider).unwrap();
    let root = Navigator::root(&source);
    let fragment = root
        .descendants()
        .find(|node| node.kind() == NodeKind::Document)
        .unwrap();
    let options = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml10)
        .build();
    assert_eq!(
        options.collect_subtree(fragment),
        "<p:leaf xmlns:p=\"urn:p\" xml:lang=\"en\"></p:leaf>"
    );
}

#[cfg(feature = "xpath")]
#[test]
fn wide_subset_namespace_sets_match_whole_document_scope_restoration() {
    let mut declarations = String::new();
    for index in 0..48 {
        write!(declarations, " xmlns:p{index}='urn:{index}'").unwrap();
    }
    let xml = format!(
        "<r xmlns='urn:root'{declarations}><mid xmlns='' xmlns:p0='urn:inner'><p0:x/></mid><p0:y/></r>",
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let view = doc.namespace_axis_view().unwrap();
    let selected: BTreeSet<_> = XPath::compile("(//. | //@* | //namespace::*)")
        .unwrap()
        .select_nodes(NavigatorExt::node(&view, doc.root_handle().as_node()).unwrap())
        .unwrap()
        .into_iter()
        .collect();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::Exclusive,
    ] {
        let options = CanonicalizationEngine::builder()
            .mode(mode)
            .inclusive_prefixes(
                (0..48)
                    .map(|index| format!("p{index}"))
                    .chain(["#default".into()]),
            )
            .build();
        assert_eq!(
            options.collect_subset(&view, &selected),
            options.collect_document(&doc)
        );
    }
}

#[cfg(feature = "xpath")]
#[test]
fn namespace_axis_view_matches_materialized_subset_canonicalization() {
    let document = Document::parse(StringEventReader::from_str(r#"<root xmlns="urn:root" xmlns:p="urn:outer" xml:lang="en"><p:item id="a"><inner xmlns:p="urn:inner" p:x="1"/></p:item></root>"#))
    .unwrap();
    let expression = XPath::compile("(//. | //@* | //namespace::*)").unwrap();
    let view = document.namespace_axis_view().unwrap();
    let view_set = expression
        .select_nodes(
            NavigatorExt::node(&view, document.root_handle().as_node())
                .expect("retained source node"),
        )
        .unwrap()
        .into_iter()
        .collect::<BTreeSet<_>>();
    let actual = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&view, &view_set);

    let mut materialized = document.clone_deep().unwrap();
    materialized.materialize_namespace_nodes().unwrap();
    let expected_set = expression
        .select_nodes(
            NavigatorExt::node(&materialized, materialized.root_handle().as_node())
                .expect("retained source node"),
        )
        .unwrap()
        .into_iter()
        .collect::<BTreeSet<_>>();
    let expected = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&materialized, &expected_set);

    assert_eq!(actual, expected);
}

#[test]
fn empty_subset_skips_an_entire_unselected_tree() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r><unused><deep>text</deep></unused></r>",
    ))
    .unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &BTreeSet::new());
    assert_eq!(out, "");
}

#[test]
fn top_level_and_nested_processing_instructions_are_serialized() {
    let doc = Document::parse(StringEventReader::from_str(
        "<?before?><!--c--><r><?inside data?></r><?after data?>",
    ))
    .unwrap();
    let nodes: Vec<_> = doc.cursor_children(doc.root_handle().as_node()).collect();
    let before = nodes[0];
    let comment = nodes[1];
    let after = nodes[3];
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let inside = doc
        .cursor_children(root)
        .find(|&n| doc.kind(n) == NodeKind::ProcessingInstruction)
        .unwrap();

    let set: BTreeSet<_> = [before, comment, inside, after].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .collect_subset(&doc, &set);
    assert!(out.starts_with("<?before?>\n<!--c-->"), "out: {out:?}");
    assert!(out.contains("<?inside data?>"), "out: {out:?}");
    assert!(out.ends_with("\n<?after data?>"), "out: {out:?}");

    let no_comments = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert!(!no_comments.contains("<!--c-->"), "out: {no_comments:?}");
    assert!(
        no_comments.contains("<?inside data?>"),
        "out: {no_comments:?}"
    );
}

#[test]
fn top_level_comments_get_exact_surrounding_newlines() {
    // A document-level comment before the root element is followed by a newline, and one after
    // it is preceded by a newline (the canonical document-subset framing). The exact-equality
    // assertion pins the surrounding `\n`, unlike a `contains`/`starts_with` check.
    let doc = Document::parse(StringEventReader::from_str("<!--a--><r/><!--b-->")).unwrap();
    let nodes: Vec<_> = doc.cursor_children(doc.root_handle().as_node()).collect();
    let before = nodes[0];
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let after = nodes[2];

    let set: BTreeSet<_> = [before, root, after].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<!--a-->\n<r></r>\n<!--b-->", "out: {out:?}");
}

#[test]
fn top_level_comment_without_comments_option_emits_no_framing() {
    // The comment is in the node-set but comments are disabled, so it must be emitted neither as
    // text nor as surrounding newline framing (guards the `&&` between set membership and the
    // with-comments option, which must not become an `||`).
    let doc = Document::parse(StringEventReader::from_str("<!--a--><r/>")).unwrap();
    let nodes: Vec<_> = doc.cursor_children(doc.root_handle().as_node()).collect();
    let before = nodes[0];
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    let set: BTreeSet<_> = [before, root].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<r></r>", "out: {out:?}");
}

#[test]
fn omits_text_node_outside_node_set() {
    // The element is in the node-set but its text child is not, so the text must be dropped
    // (the `set.contains(&node)` guard on the Text/CData arm must be honored).
    let doc = Document::parse(StringEventReader::from_str("<r>hello</r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    let set: BTreeSet<_> = iter::once(root).collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<r></r>", "out: {out:?}");
}

#[test]
fn emits_selected_text_node_with_canonical_escaping() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r>one &amp; two &lt; three</r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let text = doc
        .cursor_children(root)
        .find(|&n| doc.kind(n) == NodeKind::Text)
        .unwrap();

    let set: BTreeSet<_> = [root, text].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<r>one &amp; two &lt; three</r>");
}

#[test]
fn omits_processing_instruction_outside_node_set() {
    // The element is in the node-set but its processing-instruction child is not, so the PI must
    // be dropped (the `set.contains(&node)` guard on the ProcessingInstruction arm must hold).
    let doc = Document::parse(StringEventReader::from_str("<r><?pi data?></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    let set: BTreeSet<_> = iter::once(root).collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<r></r>", "out: {out:?}");
}

#[test]
fn excludes_unselected_text_cdata_and_comments() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r>text<![CDATA[cdata]]><!--comment--></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    assert_eq!(
        CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_subset(&doc, &BTreeSet::from([root])),
        "<r></r>"
    );
}

#[test]
fn skips_doctype_and_renders_inclusive_orphan_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<!DOCTYPE r><r xmlns:p="urn:p"/>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p_ns = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix.is_some_and(|p| p == "p"))
        })
        .unwrap();

    let set: BTreeSet<_> = iter::once(p_ns).collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, r#" xmlns:p="urn:p""#);
}

#[test]
fn namespace_ancestor_is_nearest_selected_element() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns:p="urn:p"><b><c/></b></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let c = doc
        .child_elements(b)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let p_on = |elem| {
        doc.cursor_namespaces_in_scope(elem)
            .into_iter()
            .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
            .unwrap()
    };
    let set: BTreeSet<_> = [a, p_on(a), c, p_on(c)].into_iter().collect();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &set),
        r#"<a xmlns:p="urn:p"><c></c></a>"#
    );
}

#[test]
fn renders_orphan_namespaces_on_a_branch_holding_no_selected_node() {
    // The `p` namespace node is declared on the root and selected; nothing in the `other` branch
    // is. `other` and `inner` still have that node in scope, so each renders it as a bare
    // declaration even though neither holds a selected node. This is what stops the walk from
    // skipping a subtree merely because nothing inside it was selected — drop that guard and the
    // two trailing declarations disappear. (`r` and `keep` are out of the set too, so they render
    // the same declaration ahead of the text.)
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><keep>t</keep><other><inner/></other></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let keep = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    let mut set: BTreeSet<_> = doc
        .cursor_namespaces_in_scope(keep)
        .into_iter()
        .filter(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix.is_some_and(|p| p == "p"))
        })
        .collect();
    assert_eq!(set.len(), 1, "expected exactly the `p` namespace node");
    set.insert(doc.cursor_children(keep).next().unwrap());

    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out, r#" xmlns:p="urn:p" xmlns:p="urn:p"t xmlns:p="urn:p" xmlns:p="urn:p""#,
        "out: {out:?}"
    );
}

#[test]
fn visits_selected_children_in_document_order() {
    // Two selected leaves separated by a large unselected middle: the output must interleave them
    // in document order, and nothing from the middle may leak in.
    let mut body = String::new();
    for i in 0..50 {
        write!(body, "<m>{i}</m>").unwrap();
    }
    let xml = format!("<r><a>A</a>{body}<z>Z</z></r>");
    let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let a = children[0];
    let z = children[children.len() - 1];

    let set: BTreeSet<_> = [a, z]
        .into_iter()
        .flat_map(|e| iter::once(e).chain(doc.cursor_children(e)))
        .collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<a>A</a><z>Z</z>", "out: {out:?}");
}

/// The subset path has its own copy of the canonical attribute comparator, and the whole-document
/// ordering test cannot reach it. Pinned with the same construction: two prefixed attributes whose
/// namespace-URI order is the reverse of their local-name order.
#[test]
fn namespaced_attributes_sort_by_namespace_uri_before_local_name() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<e xmlns:p="http://z.example/" xmlns:q="http://a.example/" p:aaa="1" q:zzz="2" b="0"/>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    let mut set = BTreeSet::from([root]);
    set.extend(doc.cursor_attributes(root));
    set.extend(doc.cursor_namespaces_in_scope(root));

    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out,
        concat!(
            r#"<e xmlns:p="http://z.example/" xmlns:q="http://a.example/""#,
            r#" b="0" q:zzz="2" p:aaa="1"></e>"#
        )
    );
}

#[cfg(feature = "xpath")]
#[test]
fn frame_restoration_matches_whole_document_across_nested_namespace_scopes() {
    // This shape makes each close frame restore a different namespace state: `a` is shadowed
    // below `left`, the default namespace is undeclared below `middle`, and `right` must begin
    // with the root's state rather than either sibling's residual state.
    let mut doc = Document::parse(StringEventReader::from_str(r#"<root xmlns="urn:root" xmlns:a="urn:outer" xmlns:b="urn:b"><a:left xmlns:a="urn:left"><middle xmlns=""><a:leaf/></middle></a:left><b:right/></root>"#))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let all_nodes = XPath::compile("(//. | //@* | //namespace::*)")
        .unwrap()
        .select_nodes(
            NavigatorExt::node(&doc, doc.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap()
        .into_iter()
        .collect::<BTreeSet<_>>();

    let inclusive = CanonicalizationEngine::builder().build();
    assert_eq!(
        inclusive.collect_subset(&doc, &all_nodes),
        inclusive.collect_document(&doc)
    );

    let exclusive = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build();
    assert_eq!(
        exclusive.collect_subset(&doc, &all_nodes),
        exclusive.collect_document(&doc)
    );
}

#[test]
fn skips_unselected_branch_without_losing_the_later_selected_sibling() {
    // The first child is a complete unselected subtree. Its skip path must continue the
    // iterative work list rather than break, so the selected trailing sibling still renders.
    let doc = Document::parse(StringEventReader::from_str(
        "<r><drop><nested/></drop><keep/></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let keep = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &BTreeSet::from([keep]));
    assert_eq!(out, "<keep></keep>");
}

#[test]
fn selected_namespace_nodes_are_ordered_per_element_after_sibling_restore() {
    // Namespace declarations are gathered independently for each selected sibling. The second
    // sibling must not inherit stale declarations from the first frame, and each declaration list
    // remains canonically sorted by prefix.
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:z="urn:z" xmlns:a="urn:a"><z:first/><a:second/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let mut set = BTreeSet::from([children[0], children[1]]);
    for child in &children {
        set.extend(doc.cursor_namespaces_in_scope(*child));
    }

    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(
        out,
        concat!(
            r#"<z:first xmlns:z="urn:z"></z:first>"#,
            r#"<a:second xmlns:a="urn:a"></a:second>"#
        )
    );
}

#[test]
fn walk_does_not_emit_unselected_content_while_visiting_selected_namespace_scope() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p">text<!--comment--></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();

    assert_eq!(
        CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_subset(&doc, &BTreeSet::from([root, p])),
        r#"<r xmlns:p="urn:p"></r>"#
    );
}

#[test]
fn does_not_emit_unselected_processing_instruction_in_selected_namespace_scope() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><?unselected data?></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &BTreeSet::from([root, p])),
        r#"<r xmlns:p="urn:p"></r>"#
    );
}

#[test]
fn inclusive_and_exclusive_namespace_filters_are_exact_and_ordered() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:z="urn:z" xmlns:a="urn:a"><e/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let namespaces = doc.cursor_namespaces_in_scope(elem);
    let a = namespaces
        .iter()
        .copied()
        .find(|&ns| doc.namespace_node_name(ns) == Some("a"))
        .unwrap();
    let z = namespaces
        .iter()
        .copied()
        .find(|&ns| doc.namespace_node_name(ns) == Some("z"))
        .unwrap();

    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &BTreeSet::from([elem, a])),
        r#"<e xmlns:a="urn:a"></e>"#
    );
    let exclusive = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["a".to_string(), "z".to_string()])
        .build();
    assert_eq!(
        exclusive.collect_subset(&doc, &BTreeSet::from([a, z])),
        r#" xmlns:a="urn:a" xmlns:z="urn:z""#
    );
}

#[test]
fn inclusive_subset_ignores_selected_implicit_xml_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r xml:lang="en"/>"#)).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let xml_ns = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix == Some("xml"))
        })
        .unwrap();

    let set: BTreeSet<_> = [root, xml_ns].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "<r></r>");
    assert!(!out.contains("xmlns:xml"));
}

#[test]
fn exclusive_orphan_subset_ignores_selected_implicit_xml_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let xml_ns = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix == Some("xml"))
        })
        .unwrap();

    let set: BTreeSet<_> = iter::once(xml_ns).collect();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["xml".to_string()])
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, "");
}

#[test]
fn inclusive_subset_undeclares_default_namespace_on_selected_child() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns="urn:a"><b xmlns=""/></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let default_ns = doc
        .cursor_namespaces_in_scope(a)
        .into_iter()
        .find(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix.is_none())
        })
        .unwrap();

    let set: BTreeSet<_> = [a, default_ns, b].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, r#"<a xmlns="urn:a"><b xmlns=""></b></a>"#);
}

#[test]
fn inclusive_subset_orphan_element_does_not_undeclare_the_default_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns="urn:a"><o><c/></o></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let o = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let c = doc
        .child_elements(o)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    // Everything except `o` and its namespace nodes: `o` is an orphan with no in-set default
    // below an output ancestor that rendered one, and it has no start tag to undeclare it in.
    let set: BTreeSet<_> = [a, c]
        .into_iter()
        .flat_map(|element| iter::once(element).chain(doc.cursor_namespaces_in_scope(element)))
        .collect();
    let out = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, r#"<a xmlns="urn:a"><c></c></a>"#);
}

#[test]
fn inclusive_subset_does_not_infer_default_from_prefixed_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns:p="urn:p"><b/></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(a)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    let set: BTreeSet<_> = [a, p, b].into_iter().collect();
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &set),
        r#"<a xmlns:p="urn:p"><b></b></a>"#
    );
}

#[test]
fn inclusive_subset_restores_only_the_nearest_output_ancestor_namespace_block() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:outer"><p:first xmlns:p="urn:inner"/><p:second xmlns:p="urn:inner"/></r>"#))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let mut set = BTreeSet::from([root, children[0], children[1]]);
    for node in [root, children[0], children[1]] {
        set.extend(
            doc.cursor_namespaces_in_scope(node)
                .into_iter()
                .filter(|&ns| doc.namespace_node_name(ns) == Some("p")),
        );
    }

    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_subset(&doc, &set),
        concat!(
            r#"<r xmlns:p="urn:outer">"#,
            r#"<p:first xmlns:p="urn:inner"></p:first>"#,
            r#"<p:second xmlns:p="urn:inner"></p:second></r>"#,
        )
    );
}

#[test]
fn exclusive_subset_renders_selected_and_inclusive_namespaces() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:r" xmlns:p="urn:p" xmlns:q="urn:q" q:a="v"/>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let q_attr = doc
        .cursor_attributes(root)
        .find(|&a| doc.local_name(a) == Some("a"))
        .unwrap();
    let namespaces = doc.cursor_namespaces_in_scope(root);

    let mut set: BTreeSet<_> = [root, q_attr].into_iter().collect();
    set.extend(namespaces);
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, r#"<r xmlns="urn:r" xmlns:q="urn:q" q:a="v"></r>"#);

    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["p".to_string()])
        .build();
    let orphan_set: BTreeSet<_> = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .filter(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix.is_some_and(|p| p == "p"))
        })
        .collect();
    let orphan_out = opts.collect_subset(&doc, &orphan_set);
    assert_eq!(orphan_out, r#" xmlns:p="urn:p""#);
}

#[test]
fn exclusive_subset_undeclares_missing_selected_default_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns="urn:a"><b xmlns=""/></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let default_ns = doc
        .cursor_namespaces_in_scope(a)
        .into_iter()
        .find(|&ns| {
            doc.namespace_binding(ns)
                .is_some_and(|(prefix, _)| prefix.is_none())
        })
        .unwrap();

    let set: BTreeSet<_> = [a, default_ns, b].into_iter().collect();
    let out = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build()
        .collect_subset(&doc, &set);
    assert_eq!(out, r#"<a xmlns="urn:a"><b xmlns=""></b></a>"#);
}

#[test]
fn exclusive_subset_default_inclusion_is_exact() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<a xmlns="urn:d"><p:b xmlns:p="urn:p"/></a>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let a = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let b = doc
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let default = doc
        .cursor_namespaces_in_scope(a)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some(""))
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(b)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    let set: BTreeSet<_> = [a, default, b, p].into_iter().collect();

    let default_opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["#default".to_string()])
        .build();
    assert_eq!(
        default_opts.collect_subset(&doc, &set),
        r#"<a xmlns="urn:d"><p:b xmlns="" xmlns:p="urn:p"></p:b></a>"#
    );

    let p_opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["p".to_string()])
        .build();
    assert_eq!(
        p_opts.collect_subset(&doc, &set),
        r#"<a xmlns="urn:d"><p:b xmlns:p="urn:p"></p:b></a>"#
    );
}

#[test]
fn exclusive_subset_default_inclusion_uses_any_list_entry() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:outer" xmlns:p="urn:p"><p:e xmlns=""/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let default_on = |node| {
        doc.cursor_namespaces_in_scope(node)
            .into_iter()
            .find(|&ns| doc.namespace_node_name(ns) == Some(""))
            .unwrap()
    };
    let p = doc
        .cursor_namespaces_in_scope(elem)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    let set = BTreeSet::from([root, default_on(root), p, elem]);
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["not-present".to_string(), "#default".to_string()])
        .build();
    assert_eq!(
        opts.collect_subset(&doc, &set),
        r#"<r xmlns="urn:outer"><p:e xmlns="" xmlns:p="urn:p"></p:e></r>"#
    );
}

#[test]
fn exclusive_prefixed_root_does_not_emit_empty_default_namespace() {
    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<p:r xmlns:p="urn:p"/>"#)).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    let set: BTreeSet<_> = [root, p].into_iter().collect();
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(&doc, &set),
        r#"<p:r xmlns:p="urn:p"></p:r>"#
    );
}

#[test]
fn exclusive_subset_restores_a_shadowed_prefix_before_the_next_sibling() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:outer"><p:first xmlns:p="urn:inner"/><p:second/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let mut set = BTreeSet::from([children[0], children[1]]);
    for child in &children {
        set.extend(
            doc.cursor_namespaces_in_scope(*child)
                .into_iter()
                .filter(|&ns| doc.namespace_node_name(ns) == Some("p")),
        );
    }

    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(&doc, &set),
        concat!(
            r#"<p:first xmlns:p="urn:inner"></p:first>"#,
            r#"<p:second xmlns:p="urn:outer"></p:second>"#,
        )
    );
}

#[test]
fn exclusive_subset_repeats_a_sibling_namespace_after_close() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><p:first/><p:second/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let mut set = BTreeSet::from([children[0], children[1]]);
    for child in &children {
        set.extend(
            doc.cursor_namespaces_in_scope(*child)
                .into_iter()
                .filter(|&ns| doc.namespace_node_name(ns) == Some("p")),
        );
    }

    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(&doc, &set),
        concat!(
            r#"<p:first xmlns:p="urn:p"></p:first>"#,
            r#"<p:second xmlns:p="urn:p"></p:second>"#,
        )
    );
}

#[test]
fn exclusive_subset_keeps_parent_namespace_after_each_nested_close() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<p:r xmlns:p="urn:p"><p:a/><p:b/></p:r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let mut set = BTreeSet::from([root, children[0], children[1]]);
    for node in [root, children[0], children[1]] {
        set.extend(
            doc.cursor_namespaces_in_scope(node)
                .into_iter()
                .filter(|&ns| doc.namespace_node_name(ns) == Some("p")),
        );
    }
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(&doc, &set),
        r#"<p:r xmlns:p="urn:p"><p:a></p:a><p:b></p:b></p:r>"#
    );
}

#[test]
fn exclusive_orphan_namespace_selection_does_not_use_inclusive_rules() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><e/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = doc
        .cursor_namespaces_in_scope(root)
        .into_iter()
        .find(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .unwrap();
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(&doc, &BTreeSet::from([p])),
        ""
    );
}

#[test]
fn exclusive_orphan_buffers_are_cleared_between_nodes() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r><a xmlns:p="urn:p"/><b xmlns:p="urn:p"/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let children: Vec<_> = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .collect();
    let namespaces = children
        .iter()
        .flat_map(|&node| doc.cursor_namespaces_in_scope(node))
        .filter(|&ns| doc.namespace_node_name(ns) == Some("p"))
        .collect::<BTreeSet<_>>();
    let opts = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(vec!["p".to_string()])
        .build();
    assert_eq!(
        opts.collect_subset(&doc, &namespaces),
        concat!(r#" xmlns:p="urn:p""#, r#" xmlns:p="urn:p""#,)
    );
}

#[test]
fn exclusive_default_node_is_not_undeclared_when_it_is_selected() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:outer"><e xmlns="urn:inner"/></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let default_on = |node| {
        doc.cursor_namespaces_in_scope(node)
            .into_iter()
            .find(|&ns| doc.namespace_node_name(ns) == Some(""))
            .unwrap()
    };
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build()
            .collect_subset(
                &doc,
                &BTreeSet::from([root, default_on(root), elem, default_on(elem)])
            ),
        r#"<r xmlns="urn:outer"><e xmlns="urn:inner"></e></r>"#
    );
}

#[test]
fn mutated_document_order_matches_pruned_and_full_subset_walks() {
    for mutation in ["sibling", "insert", "reparent", "append"] {
        let mut doc = Document::parse(StringEventReader::from_str("<r><a><x/></a><b><y/></b></r>"))
            .expect("mutation fixture must parse");
        let root = doc
            .document_element_handle()
            .map(ElementHandle::as_node)
            .expect("fixture must have a root");
        let siblings: Vec<_> = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .collect();
        let [a, b] = siblings[..] else { unreachable!() };
        let x = doc
            .child_elements(a)
            .map(|element| element.as_node().handle())
            .next()
            .expect("fixture must have the child to reparent");
        let expected = match mutation {
            "sibling" => {
                doc.edit(a)
                    .expect("fixture node")
                    .insert_before(b)
                    .expect("valid sibling move");
                "<r><b><y></y></b><a><x></x></a></r>"
            }
            "insert" => {
                let new = doc
                    .create_element("new")
                    .expect("node capacity")
                    .into_handle()
                    .as_node();
                doc.edit(a)
                    .expect("fixture node")
                    .insert_before(new)
                    .expect("valid insertion");
                "<r><new></new><a><x></x></a><b><y></y></b></r>"
            }
            "reparent" => {
                doc.edit(b)
                    .expect("fixture node")
                    .append_child(x)
                    .expect("valid reparenting");
                "<r><a></a><b><y></y><x></x></b></r>"
            }
            "append" => {
                doc.edit(root)
                    .expect("fixture node")
                    .append_child(a)
                    .expect("valid append");
                "<r><b><y></y></b><a><x></x></a></r>"
            }
            _ => unreachable!(),
        };
        doc.materialize_namespace_nodes()
            .expect("namespace capacity");
        let selected: BTreeSet<NodeHandle> = doc
            .cursor_descendants(doc.root_handle().as_node())
            .collect();
        let xml = doc
            .cursor_namespaces_in_scope(root)
            .into_iter()
            .find(|&n| doc.namespace_node_name(n) == Some("xml"))
            .expect("materialized root must have the implicit xml namespace");
        let mut full_walk = selected.clone();
        // Selecting the implicit xml binding forces full traversal but never emits a declaration.
        full_walk.insert(xml);
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            let engine = CanonicalizationEngine::builder().mode(mode).build();
            for set in [&selected, &full_walk] {
                assert_eq!(
                    collect(engine.canonicalize_subset(
                        &doc,
                        set.iter().copied(),
                        crate::support::memory()
                    )),
                    expected.as_bytes(),
                    "{mutation}, {mode:?}, full={}",
                    set.contains(&xml),
                );
            }
            assert_eq!(
                collect(engine.canonicalize(&doc, crate::support::memory())),
                expected.as_bytes()
            );
        }
    }
}
