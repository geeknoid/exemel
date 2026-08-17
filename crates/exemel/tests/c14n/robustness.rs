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

/// Build `<a><a>…<a>x</a>…</a></a>` nested `depth` deep, as a hand-built DOM (the reader's
/// `max_depth` is capped internally, so the reader cannot construct this case).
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

/// Every element, attribute and namespace node in the document, i.e. the node-set an
/// `(//. | //@* | //namespace::*)` selector produces.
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
    // A tree deep enough that a recursive canonicalizer would overflow a small stack: the
    // iterative walk must process it without overflowing. Run on a deliberately small (256 KiB)
    // stack so a recursive implementation would abort here. The depth exceeds the reader's default
    // `max_depth` (512), so parse with a raised limit (capped internally at 4096) to accept it.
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

/// A native stack overflow is a `SIGABRT`, not a catchable panic, so this runs on a
/// deliberately small stack: a recursive `write_subset_node` would abort the whole test binary
/// here, while the explicit-stack walk completes. `canonicalize` (the sibling entry point) is
/// iterative too, and is covered by `deeply_nested_tree_does_not_overflow_stack` above.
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

/// The subset canonicalization walk must not change what a subset canonicalizes to, including
/// the document-level PI/comment newline rules and the nested-element namespace scoping.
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
