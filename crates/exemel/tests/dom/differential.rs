//! Differential tests for the DOM layer against `roxmltree`, the popular
//! read-only Rust XML DOM — an independent oracle for the parsed tree (element names, namespaces,
//! attributes, and mixed-content order), complementing the reader-level differentials.
//!
//! Both trees are reduced to the *same* canonical string by symmetric walks (elements recurse,
//! adjacent character data is coalesced, comments/PIs are ignored), so a mismatch is a genuine
//! structural divergence rather than an artefact of node granularity.
#![expect(clippy::unwrap_used, reason = "differential-test harness")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use std::thread::Builder;

use bolero::check;
use core::str;
use exemel::dom::{Document, NodeHandle};
use exemel::model::NodeKind;
use std::fs;

#[path = "../support/well_formed.rs"]
mod well_formed;
use exemel::dom::ElementHandle;
use exemel::stream::adapters::StringEventReader;
use well_formed::build_well_formed;

#[expect(dead_code, reason = "only the document-loading corpus is used")]
#[path = "../../benches/support/corpus.rs"]
mod loading_corpus;

#[test]
fn document_loading_benchmark_trees_match_roxmltree() {
    // The existing canonical-tree helpers recurse through the 500-level deep fixture.
    Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            for shape in loading_corpus::Shape::ALL {
                let xml = loading_corpus::default_document(shape);
                let ours = exemel_tree(&xml).expect("the loading benchmark must parse");
                let theirs = roxml_tree(&xml).expect("the reference loading benchmark must parse");
                assert_eq!(ours, theirs, "loading benchmark shape: {shape:?}");
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Append the escaped form of `s` (so text and structural punctuation can't be confused) to `out`.
fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '<' => out.push_str("\\<"),
            '>' => out.push_str("\\>"),
            '@' => out.push_str("\\@"),
            _ => out.push(c),
        }
    }
}

/// A namespace-qualified name rendered as `{uri}local` (or `local` in no namespace).
fn push_qname(out: &mut String, ns: Option<&str>, local: &str) {
    if let Some(uri) = ns {
        out.push('{');
        push_escaped(out, uri);
        out.push('}');
    }
    push_escaped(out, local);
}

/// The canonical form exemel's DOM produces for an element subtree.
fn exemel_canon(doc: &Document, node: NodeHandle, out: &mut String) {
    out.push('<');
    push_qname(
        out,
        doc.namespace_uri(node),
        doc.local_name(node).unwrap_or(""),
    );
    let mut attrs: Vec<String> = doc
        .cursor_attributes(node)
        .map(|a| {
            let mut s = String::from("@");
            push_qname(
                &mut s,
                doc.namespace_uri(a),
                doc.local_name(a).unwrap_or(""),
            );
            s.push('=');
            push_escaped(&mut s, doc.node_text(a).as_deref().unwrap_or(""));
            s
        })
        .collect();
    attrs.sort();
    for a in &attrs {
        out.push_str(a);
    }
    out.push('>');
    let mut text = String::new();
    for c in doc.cursor_children(node) {
        match doc.kind(c) {
            NodeKind::Element => {
                flush_text(out, &mut text);
                exemel_canon(doc, c, out);
            }
            NodeKind::Text | NodeKind::CData => {
                text.push_str(doc.node_text(c).as_deref().unwrap_or(""));
            }
            _ => {}
        }
    }
    flush_text(out, &mut text);
    out.push_str("</>");
}

/// The canonical form roxmltree produces for an element subtree.
fn roxml_canon(node: roxmltree::Node<'_, '_>, out: &mut String) {
    out.push('<');
    let tag = node.tag_name();
    push_qname(out, tag.namespace(), tag.name());
    let mut attrs: Vec<String> = node
        .attributes()
        .map(|a| {
            let mut s = String::from("@");
            push_qname(&mut s, a.namespace(), a.name());
            s.push('=');
            push_escaped(&mut s, a.value());
            s
        })
        .collect();
    attrs.sort();
    for a in &attrs {
        out.push_str(a);
    }
    out.push('>');
    let mut text = String::new();
    for c in node.children() {
        if c.is_element() {
            flush_text(out, &mut text);
            roxml_canon(c, out);
        } else if c.is_text() {
            text.push_str(c.text().unwrap_or(""));
        }
    }
    flush_text(out, &mut text);
    out.push_str("</>");
}

/// Emit a coalesced text run (quoted so an empty run is distinguishable), then clear the buffer.
fn flush_text(out: &mut String, text: &mut String) {
    if !text.is_empty() {
        out.push('"');
        push_escaped(out, text);
        out.push('"');
        text.clear();
    }
}

/// The canonical tree exemel builds, or `None` if exemel rejects the input.
fn exemel_tree(xml: &str) -> Option<String> {
    let doc = Document::parse(StringEventReader::from_str(xml)).ok()?;
    let root = doc.document_element_handle().map(ElementHandle::as_node)?;
    let mut out = String::new();
    exemel_canon(&doc, root, &mut out);
    Some(out)
}

/// The canonical tree roxmltree builds, or `None` if roxmltree rejects the input.
fn roxml_tree(xml: &str) -> Option<String> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let mut out = String::new();
    roxml_canon(doc.root_element(), &mut out);
    Some(out)
}

/// Generated well-formed XML must build the identical canonical DOM tree in both engines.
#[test]
fn well_formed_xml_builds_identical_dom() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let xml = build_well_formed(data);
        let ours = exemel_tree(&xml).expect("exemel rejected generated well-formed XML");
        let theirs = roxml_tree(&xml).expect("roxmltree rejected generated well-formed XML");
        assert_eq!(ours, theirs, "DOM mismatch for:\n{xml}");
    });
}

/// Over arbitrary UTF-8, whenever *both* engines build a tree they must agree; a rejection by
/// either side is a permitted strictness divergence and is skipped.
#[test]
fn arbitrary_input_builds_identical_dom_when_both_accept() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let Ok(xml) = str::from_utf8(data) else {
            return;
        };
        if let (Some(ours), Some(theirs)) = (exemel_tree(xml), roxml_tree(xml)) {
            assert_eq!(ours, theirs, "DOM mismatch for accepted input:\n{xml:?}");
        }
    });
}

/// Every committed reader seed document: when both engines accept it, their DOM trees agree.
#[test]
fn seed_corpus_dom_agrees_when_both_accept() {
    // Reuse the reader crate's committed corpus (a superset of DOM-relevant samples).
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reader/data/corpus");
    let mut checked = 0usize;
    for entry in fs::read_dir(dir).expect("corpus dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let xml = fs::read_to_string(&path).unwrap();
        checked += 1;
        if let (Some(ours), Some(theirs)) = (exemel_tree(&xml), roxml_tree(&xml)) {
            assert_eq!(ours, theirs, "DOM mismatch in {}", path.display());
        }
    }
    assert!(checked > 0, "no corpus files were found");
}
