#![expect(clippy::unwrap_used, reason = "test code")]
//! Robustness tests for `exemel::c14n`: `canonicalize` and `canonicalize_subset` walk the tree
//! iteratively, so deeply nested documents and subsets do not exhaust the native stack.

use crate::c14n_collected::CollectCanonicalization as _;
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::{Document, NodeHandle};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeSet;
use std::thread;

/// Build a chain of `depth` elements named `a` with no text in the innermost element.
fn deep_document(depth: usize) -> Document {
    let mut doc = Document::parse(StringEventReader::from_str("<a/>")).unwrap();
    let mut parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    for _ in 1..depth {
        let child = doc.create_element("a").unwrap().into_handle().as_node();
        doc.edit(parent).unwrap().append_child(child).unwrap();
        parent = child;
    }
    doc
}

/// All descendants of the document node, plus attributes and in-scope namespace nodes.
fn whole_document_node_set(doc: &Document) -> BTreeSet<NodeHandle> {
    let mut set: BTreeSet<NodeHandle> = BTreeSet::new();
    for n in doc.cursor_descendants(doc.root_handle().as_node()) {
        set.insert(n);
        for a in doc.cursor_attributes(n) {
            set.insert(a);
        }
        for ns in doc.cursor_namespaces_in_scope(n) {
            set.insert(ns);
        }
    }
    set
}

#[test]
fn deeply_nested_tree_does_not_overflow_stack() {
    // Raise the reader's default depth limit of 512 so the test exercises the canonicalizer
    // on a small stack rather than stopping at the parser.
    let depth = 4000usize;
    let handle = thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut xml = String::new();
            for _ in 0..depth {
                xml.push_str("<a>");
            }
            xml.push('x');
            for _ in 0..depth {
                xml.push_str("</a>");
            }
            let doc = {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                    DocumentOptions::from(ReaderOptions::default().with_max_depth(4096)),
                );
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        &xml,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap();
            let out = CanonicalizationEngine::builder()
                .build()
                .collect_document(&doc);
            assert!(out.contains('x'));
            assert_eq!(out.matches("<a>").count(), depth);
            assert_eq!(out.matches("</a>").count(), depth);
        })
        .unwrap();
    handle.join().unwrap();
}

/// The subset walk must handle deep nesting on a small thread stack.
#[test]
fn deeply_nested_subset_does_not_overflow_stack() {
    let depth = 5_000usize;
    let handle = thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(move || {
            let mut doc = deep_document(depth);
            doc.materialize_namespace_nodes().unwrap();
            let set = whole_document_node_set(&doc);
            let out = CanonicalizationEngine::builder()
                .build()
                .collect_subset(&doc, &set);
            assert_eq!(out.matches("<a>").count(), depth);
            assert_eq!(out.matches("</a>").count(), depth);
        })
        .unwrap();
    handle.join().unwrap();
}

/// Check newlines around top-level comments and processing instructions, and namespace
/// scope on nested elements.
#[test]
fn subset_canonicalization_output_is_unchanged_by_the_iterative_walk() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<?pi before?><!--c1--><r xmlns:p="urn:p" a="1"><p:x b="2">t</p:x><!--in--><?pi in?></r><!--c2-->"#))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let set = whole_document_node_set(&doc);

    let out = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .collect_subset(&doc, &set);

    assert_eq!(
        out,
        concat!(
            "<?pi before?>\n<!--c1-->\n",
            r#"<r xmlns:p="urn:p" a="1"><p:x b="2">t</p:x><!--in--><?pi in?></r>"#,
            "\n<!--c2-->",
        ),
        "subset canonical form changed"
    );
}
