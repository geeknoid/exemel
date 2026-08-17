//! Property tests for canonicalization, driven by `bolero`. The headline property is
//! **idempotence**: canonicalizing an already-canonical document reproduces it byte-for-byte — the
//! defining guarantee of C14N.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    reason = "property-test harness"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use bolero::check;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::NodeHandle;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::generate::xml_document;
use std::collections::BTreeSet;

#[test]
fn canonical_output_is_idempotent() {
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        check!()
            .with_type::<Vec<u8>>()
            .for_each(move |seed: &Vec<u8>| {
                let xml = xml_document(seed);
                let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                let opts = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(true)
                    .build();
                let once = opts.collect_document(&doc);
                // The canonical form must itself be well-formed XML and canonicalize to itself.
                let Ok(reparsed) = Document::parse(StringEventReader::from_str(&once)) else {
                    panic!("canonical output must be well-formed XML: {once:?}");
                };
                let twice = opts.collect_document(&reparsed);
                assert_eq!(once, twice, "canonicalization is not idempotent");
            });
    }
}

fn check_c14n_modes_and_subsets(xml: &str, selector: u8) {
    let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let mut set: BTreeSet<NodeHandle> = BTreeSet::new();
    let mut all = BTreeSet::new();
    let mut stack = vec![doc.root_handle().as_node()];
    let mut index = 0u8;
    while let Some(node) = stack.pop() {
        all.insert(node);
        if doc.kind(node) == NodeKind::Element {
            all.extend(doc.cursor_attributes(node));
            all.extend(doc.cursor_namespaces_in_scope(node));
        }
        if index.wrapping_mul(31).wrapping_add(selector) & 1 == 0 {
            set.insert(node);
        }
        index = index.wrapping_add(1);
        stack.extend(doc.cursor_children(node));
    }
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder()
                .mode(mode)
                .comments(comments)
                .build();
            let output = options.collect_document(&doc);
            assert!(
                Document::parse(StringEventReader::from_str(&output)).is_ok(),
                "canonical output must be XML (mode {mode:?}, comments {comments})"
            );
            assert_eq!(
                options.collect_subset(&doc, &all),
                output,
                "selecting every node must reproduce the complete document"
            );
            assert_eq!(options.collect_subset(&doc, &BTreeSet::new()), "");
            let selected_text: BTreeSet<_> = set
                .iter()
                .copied()
                .filter(|&node| doc.kind(node).is_character_data())
                .collect();
            let expected: String = doc
                .root()
                .as_node()
                .descendants()
                .filter(|node| selected_text.contains(&node.handle()))
                .map(|node| {
                    node.node_text()
                        .unwrap_or_default()
                        .replace('&', "&amp;")
                        .replace('<', "&lt;")
                        .replace('>', "&gt;")
                        .replace('\r', "&#xD;")
                })
                .collect();
            assert_eq!(options.collect_subset(&doc, &selected_text), expected);
            assert_eq!(
                options
                    .collect_reader(&mut StringEventReader::from_str(xml))
                    .unwrap(),
                output,
                "event and DOM canonicalization must agree"
            );
        }
    }
}

#[test]
fn modes_and_subsets_accept_arbitrary_documents() {
    check_c14n_modes_and_subsets("<r><a/></r>", 0);
    check_c14n_modes_and_subsets(
        "<r xmlns:a='urn:z' xmlns:z='urn:a' a:k='one' z:k='two'/>",
        1,
    );
    check!()
        .with_type::<(Vec<u8>, u8)>()
        .for_each(|(seed, selector): &(Vec<u8>, u8)| {
            check_c14n_modes_and_subsets(&xml_document(seed), *selector);
        });
}

/// Build `<r xmlns:p="urn:x"><p:c …/></r>` from the attribute list. When `perturb` is set, the
/// element is written in a semantically-identical but textually-different way: attributes reversed,
/// extra insignificant whitespace in the tag, a redundant `xmlns:p` declaration repeating the
/// parent's, and the first attribute value written with a leading numeric character reference.
fn build(attrs: &[(String, String)], perturb: bool) -> String {
    let mut s = String::from(r#"<r xmlns:p="urn:x"><p:c"#);
    let mut list: Vec<&(String, String)> = attrs.iter().collect();
    if perturb {
        list.reverse();
    }
    for (i, (k, v)) in list.iter().enumerate() {
        s.push_str(if perturb { "   " } else { " " });
        s.push_str(k);
        s.push_str("=\"");
        if perturb && i == 0 && !v.is_empty() {
            let first = v.chars().next().unwrap();
            s.push_str(&format!("&#{};", first as u32));
            s.push_str(&v[first.len_utf8()..]);
        } else {
            s.push_str(v);
        }
        s.push('"');
    }
    if perturb {
        // A redundant namespace declaration (same prefix + uri as the in-scope parent binding) and
        // trailing insignificant whitespace before the empty-element close.
        s.push_str(r#" xmlns:p="urn:x"   "#);
    }
    s.push_str("/></r>");
    s
}

/// The canonical form is invariant under insignificant perturbations: attribute order, in-tag
/// whitespace, redundant namespace declarations, and character-reference vs literal spelling.
#[test]
fn canonical_output_is_perturbation_invariant() {
    check!()
        .with_type::<Vec<(u8, u16)>>()
        .for_each(|pairs: &Vec<(u8, u16)>| {
            // Distinct, valid attribute names (`a0`, `a1`, …) with alphanumeric values.
            let attrs: Vec<(String, String)> = pairs
                .iter()
                .take(6)
                .enumerate()
                .map(|(i, &(a, b))| (format!("a{i}"), format!("{a}z{b}")))
                .collect();
            if attrs.is_empty() {
                return;
            }
            let (Ok(base), Ok(pert)) = (
                Document::parse(StringEventReader::from_str(&(build(&attrs, false)))),
                Document::parse(StringEventReader::from_str(&(build(&attrs, true)))),
            ) else {
                return;
            };
            let opts = CanonicalizationEngine::builder()
                .mode(CanonicalizationMode::InclusiveXml10)
                .build();
            assert_eq!(
                opts.collect_document(&base),
                opts.collect_document(&pert),
                "canonical form changed under an insignificant perturbation",
            );
        });
}

use crate::c14n_collected::CollectCanonicalization as _;
