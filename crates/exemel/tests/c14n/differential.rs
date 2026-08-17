#![expect(clippy::unwrap_used, reason = "test code")]
//! Canonicalization is generic over `Navigator`, so it produces identical bytes for a `Document`
//! and its `ReadOnlyDocument` copy.

use crate::legacy_dom::LegacyNavigator;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::NavigatorExt;
use exemel::dom::{Document, Navigator, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath;
use std::collections::BTreeSet;

const DOCS: &[&str] = &[
    r#"<?xml version="1.0"?><doc xmlns="urn:d" xmlns:a="urn:a"><a:x id="1" b="2">t<!--c--><?pi d?></a:x><y/></doc>"#,
    r#"<r><child xml:lang="en" xml:space="preserve">  spaced  </child><e a="&amp;&lt;&gt;"/></r>"#,
    r#"<n:root xmlns:n="urn:n" xmlns:m="urn:m"><n:a><m:b n:attr="v"/></n:a></n:root>"#,
];

fn both(mode: CanonicalizationMode, with_comments: bool) {
    for xml in DOCS {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let opts = CanonicalizationEngine::builder()
            .mode(mode)
            .comments(with_comments)
            .build();
        let from_doc = opts.collect_document(&doc);
        let from_ro = opts.collect_document(&ro);
        assert_eq!(from_doc, from_ro, "c14n diverged for {xml:?} mode={mode:?}");
    }
}

#[test]
fn inclusive_10_matches_on_both_sources() {
    both(CanonicalizationMode::InclusiveXml10, false);
    both(CanonicalizationMode::InclusiveXml10, true);
}

#[test]
fn inclusive_11_matches_on_both_sources() {
    both(CanonicalizationMode::InclusiveXml11, false);
}

#[test]
fn exclusive_matches_on_both_sources() {
    both(CanonicalizationMode::Exclusive, false);
    both(CanonicalizationMode::Exclusive, true);
}

#[test]
fn navigable_apis_accept_trait_objects() {
    fn check(source: &dyn Navigator) {
        let options = CanonicalizationEngine::builder().build();
        let root = source.document_element_handle().unwrap();
        assert_eq!(
            options.collect_document(source),
            "<r><child>text</child></r>"
        );
        assert_eq!(
            options
                .collect_subtree(NavigatorExt::node(source, root).expect("retained source node")),
            "<r><child>text</child></r>"
        );
        let child = source.cursor_first_child(root).unwrap();
        let text = source.cursor_first_child(child).unwrap();
        let selected = BTreeSet::from([root, child, text]);
        assert_eq!(
            options.collect_subset(source, &selected),
            "<r><child>text</child></r>"
        );
        assert_eq!(
            Document::from_document(source)
                .unwrap()
                .to_xml_string()
                .unwrap(),
            "<r><child>text</child></r>"
        );
        #[cfg(feature = "xpath")]
        assert_eq!(
            xpath::string_range(
                source.resolve(root).expect("source root"),
                "text",
                None,
                None
            )
            .len(),
            1
        );
    }

    let doc = Document::parse(StringEventReader::from_str("<r><child>text</child></r>")).unwrap();
    check(&doc);
    check(&ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage"));
}

use crate::c14n_collected::CollectCanonicalization as _;
