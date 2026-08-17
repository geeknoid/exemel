//! Property tests for the mutable DOM: serialization round-trips, reader/DOM/writer agreement,
//! and structural invariants over generated documents and randomized edit walks.
//!
//! The `bolero` tests replay a versioned corpus as an ordinary `cargo test` run and can also be
//! driven as fuzzers.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::tree_invariants::{
    INVARIANT_SAMPLES, assert_tree_invariants, assert_tree_invariants_in,
};
use bolero::check;
use core::iter;
use core::str;
use exemel::dom::NodeAccessError;
use exemel::dom::NodeRef;
use exemel::dom::{Document, NodeHandle};
use exemel::model::{EventKind, NodeKind, QName, XmlName};
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::generate::{xml_document, xml_document_with_prolog};

/// Round-trip stability + idempotence: if a string parses, re-serializing and re-parsing it must
/// succeed and reach a serialization fixpoint (a second round-trip is byte-identical). A structured
/// generator (valid-ish XML) reaches far deeper than raw bytes.
#[test]
fn serialize_reparse_is_idempotent() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let xml = xml_document(seed);
        let doc =
            Document::parse(StringEventReader::from_str(&xml)).expect("generated XML must parse");
        let once = doc.to_xml_string().unwrap();
        let reparsed = Document::parse(StringEventReader::from_str(&once))
            .expect("serialized DOM must re-parse");
        let twice = reparsed.to_xml_string().unwrap();
        assert_eq!(once, twice, "serialization is not idempotent");
    });
}

/// Parsing arbitrary bytes must never panic and must terminate.
#[test]
fn parse_never_panics() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        if let Ok(s) = str::from_utf8(data) {
            let _ = Document::parse(StringEventReader::from_str(s));
        }
    });
}

/// One element-boundary token of a parse: the open/close flag, the lexical element name, and (for
/// an open tag) the sorted set of non-namespace attribute names.
type Skeleton = Vec<(bool, String, Vec<String>)>;

type NameKey = (Option<String>, String);

/// The element skeleton exemel's streaming reader produces, or `None` if it reports any error.
fn exemel_skeleton(xml: &str) -> Option<Skeleton> {
    let mut reader = StringEventReader::from_str(xml);
    let mut out = Skeleton::new();
    while let Some(event) = reader.next_event() {
        let event = event.ok()?;
        let lexical = |name: XmlName<'_>| {
            QName {
                prefix: name.prefix,
                local: name.local,
            }
            .to_string()
        };
        match event.kind() {
            EventKind::StartElement {
                name, attributes, ..
            } => {
                let mut attrs: Vec<String> =
                    attributes.iter().map(|attr| lexical(attr.name)).collect();
                attrs.sort_unstable();
                out.push((true, lexical(name), attrs));
            }
            EventKind::EndElement { name, .. } => {
                out.push((false, lexical(name), Vec::new()));
            }
            _ => {}
        }
    }
    Some(out)
}

fn expanded_name_key(doc: &Document, id: NodeHandle) -> Option<NameKey> {
    let name = doc.expanded_name(id)?;
    let namespace = name.namespace.map(str::to_owned);
    let local = name.local.to_owned();
    Some((namespace, local))
}

fn attribute_set(doc: &Document, element: NodeHandle) -> Vec<(NameKey, String)> {
    let mut attrs: Vec<_> = doc
        .cursor_attributes(element)
        .map(|attr| {
            (
                expanded_name_key(doc, attr).expect("attribute nodes have expanded names"),
                doc.node_text(attr).unwrap_or_default(),
            )
        })
        .collect();
    attrs.sort_unstable();
    attrs
}

fn children_equal(
    left: &Document,
    left_id: NodeHandle,
    right: &Document,
    right_id: NodeHandle,
) -> bool {
    let left_children: Vec<_> = left.cursor_children(left_id).collect();
    let right_children: Vec<_> = right.cursor_children(right_id).collect();
    left_children.len() == right_children.len()
        && left_children
            .into_iter()
            .zip(right_children)
            .all(|(left_child, right_child)| nodes_equal(left, left_child, right, right_child))
}

fn nodes_equal(
    left: &Document,
    left_id: NodeHandle,
    right: &Document,
    right_id: NodeHandle,
) -> bool {
    let kind = left.kind(left_id);
    if kind != right.kind(right_id) {
        return false;
    }
    match kind {
        NodeKind::Document => children_equal(left, left_id, right, right_id),
        NodeKind::Element => {
            expanded_name_key(left, left_id) == expanded_name_key(right, right_id)
                && attribute_set(left, left_id) == attribute_set(right, right_id)
                && children_equal(left, left_id, right, right_id)
        }
        NodeKind::Attribute => {
            expanded_name_key(left, left_id) == expanded_name_key(right, right_id)
                && left.node_text(left_id) == right.node_text(right_id)
        }
        NodeKind::Text | NodeKind::CData | NodeKind::Comment => {
            left.node_text(left_id) == right.node_text(right_id)
        }
        NodeKind::ProcessingInstruction => {
            left.pi_target(left_id) == right.pi_target(right_id)
                && left.node_text(left_id) == right.node_text(right_id)
        }
        NodeKind::DocumentType | NodeKind::Namespace => true,
    }
}

/// Parsing into the DOM and serializing back must preserve the element-tree semantics observed by
/// the streaming reader.
#[test]
fn reader_dom_writer_reader_skeleton_agrees() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let xml = xml_document(data);
        let original =
            exemel_skeleton(&xml).expect("reader rejected generated well-formed XML document");
        let doc = Document::parse(StringEventReader::from_str(&xml))
            .expect("DOM rejected generated well-formed XML document");
        let serialized = doc.to_xml_string().unwrap();
        let roundtripped =
            exemel_skeleton(&serialized).expect("reader rejected serialized DOM document");
        assert_eq!(
            original, roundtripped,
            "reader skeleton changed after DOM round-trip for:\n{xml}\nserialized:\n{serialized}"
        );
    });
}

/// Re-parsing a serialized DOM must reproduce the same node structure, not just the same bytes on a
/// later serialization pass. The prolog generator exercises declarations, leading/trailing misc,
/// comments, and processing instructions around the document element.
#[test]
fn serialize_reparse_is_node_equal() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let xml = xml_document_with_prolog(data);
        let doc = Document::parse(StringEventReader::from_str(&xml))
            .expect("DOM rejected generated well-formed XML document");
        let serialized = doc.to_xml_string().unwrap();
        let reparsed = Document::parse(StringEventReader::from_str(&serialized))
            .expect("serialized DOM must re-parse");
        assert_eq!(
            doc.declaration(),
            reparsed.declaration(),
            "XML declaration changed after DOM round-trip for:\n{xml}\nserialized:\n{serialized}"
        );
        assert!(
            nodes_equal(
                &doc,
                doc.root_handle().as_node(),
                &reparsed,
                reparsed.root_handle().as_node()
            ),
            "DOM nodes changed after reparse for:\n{xml}\nserialized:\n{serialized}"
        );
    });
}

#[test]
fn generated_documents_satisfy_every_structural_invariant() {
    for seed in 0u32..256 {
        let bytes = seed.to_le_bytes();
        for xml in [xml_document(&bytes), xml_document_with_prolog(&bytes)] {
            let Ok(doc) = Document::parse(StringEventReader::from_str(&xml)) else {
                continue;
            };
            assert_tree_invariants(&doc, doc.root_handle().as_node());
        }
    }
}

/// A deterministic pseudo-random walk over the whole mutation repertoire, checking the invariants
/// after every single operation.
///
/// This is the test with real leverage: it reaches relink states no hand-written sequence covers —
/// removing the only child, inserting before the first, replacing the last, moving a subtree onto
/// its own former sibling — and each one is checked against every link rather than against one
/// serialized string.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one mutation walk checks invariants after every edit kind"
)]
fn randomized_edit_walk_preserves_every_structural_invariant() {
    const EDITS: [&str; 11] = [
        "append_child",
        "prepend_child",
        "insert_before",
        "insert_after",
        "detach",
        "replace_with",
        "move_subtree",
        "set_attribute",
        "remove_attribute",
        "rename",
        "set_attribute_ns",
    ];

    #[track_caller]
    fn attempt(
        doc: &mut Document,
        context: &str,
        edit: impl FnOnce(&mut Document) -> Result<(), NodeAccessError>,
    ) {
        let revision = doc.revision();
        if let Err(error) = edit(doc) {
            assert_ne!(
                error,
                NodeAccessError::InvalidHandle,
                "{context}: edit reported an invalid handle"
            );
            assert_eq!(
                doc.revision(),
                revision,
                "{context}: rejected edit must leave the tree unchanged"
            );
        }
    }

    for seed in 0u64..192 {
        let mut rng = Rng::new(seed);
        let mut doc = Document::parse(StringEventReader::from_str(
            INVARIANT_SAMPLES[usize::try_from(seed).unwrap() % INVARIANT_SAMPLES.len()],
        ))
        .unwrap();
        let mut pool: Vec<NodeHandle> = doc
            .resolve(doc.root_handle())
            .unwrap()
            .descendants_and_self()
            .map(NodeRef::handle)
            .collect();

        for step in 0..48 {
            let target = pool[rng.next_below(pool.len())];
            let other = pool[rng.next_below(pool.len())];
            let kind = rng.next_below(EDITS.len());
            let context = format!("seed {seed}, step {step}, edit {}", EDITS[kind]);
            let context = context.as_str();

            match kind {
                0 => {
                    let fresh = doc
                        .create_element(format!("n{step}"))
                        .expect(context)
                        .into_handle()
                        .as_node();
                    attempt(&mut doc, context, |doc| {
                        doc.edit(target).expect(context).append_child(fresh)
                    });
                    pool.push(fresh);
                }
                1 => {
                    let fresh = doc
                        .create_text(format!("t{step}"))
                        .expect(context)
                        .into_handle();
                    attempt(&mut doc, context, |doc| {
                        doc.edit(target).expect(context).prepend_child(fresh)
                    });
                    pool.push(fresh.as_node());
                }
                2 => {
                    let fresh = doc
                        .create_comment(format!("c{step}"))
                        .expect(context)
                        .into_handle();
                    attempt(&mut doc, context, |doc| {
                        doc.edit(target).expect(context).insert_before(fresh)
                    });
                    pool.push(fresh.as_node());
                }
                3 => {
                    let fresh = doc
                        .create_pi("go", format!("d{step}"))
                        .expect(context)
                        .into_handle();
                    attempt(&mut doc, context, |doc| {
                        doc.edit(target).expect(context).insert_after(fresh)
                    });
                    pool.push(fresh.as_node());
                }
                4 => attempt(&mut doc, context, |doc| {
                    doc.edit(target).expect(context).detach()
                }),
                5 => {
                    let fresh = doc
                        .create_cdata(format!("r{step}"))
                        .expect(context)
                        .into_handle();
                    attempt(&mut doc, context, |doc| {
                        doc.edit(target).expect(context).replace_with(fresh)
                    });
                    pool.push(fresh.as_node());
                }
                6 => attempt(&mut doc, context, |doc| {
                    doc.edit(other).expect(context).append_child(target)
                }),
                7 => {
                    if doc.kind(target) == NodeKind::Element {
                        doc.edit(target)
                            .expect(context)
                            .into_element()
                            .expect(context)
                            .set_attribute(format!("a{}", step % 3), format!("v{step}"))
                            .expect(context);
                    }
                }
                8 => {
                    if doc.kind(target) == NodeKind::Element {
                        let _ = doc
                            .edit(target)
                            .expect(context)
                            .into_element()
                            .expect(context)
                            .remove_attribute(format!("a{}", step % 3));
                    }
                }
                9 => {
                    if doc.kind(target) == NodeKind::Element {
                        doc.edit(target)
                            .expect(context)
                            .into_element()
                            .expect(context)
                            .rename(Some("urn:new"), Some("p"), "renamed")
                            .expect(context);
                    }
                }
                _ => {
                    if doc.kind(target) == NodeKind::Element {
                        let uri = ["urn:p", "urn:new", "urn:d"][rng.next_below(3)];
                        doc.edit(target)
                            .expect(context)
                            .into_element()
                            .expect(context)
                            .set_attribute_ns(
                                Some(uri),
                                Some("p"),
                                format!("a{}", step % 3),
                                format!("v{step}"),
                            )
                            .expect(context);
                    }
                }
            }

            // Mutations may leave an XML-invalid document but must preserve the tree links.
            assert_tree_invariants_in(&doc, doc.root_handle().as_node(), context);
            assert_output_keeps_expanded_names(&doc, context);
        }
    }
}

/// The namespace URI and local name of each element and attribute, in document order.
fn expanded_names(doc: &Document) -> Vec<(Option<String>, String)> {
    let mut names = Vec::new();
    for node in doc.cursor_descendants(doc.root_handle().as_node()) {
        if doc.kind(node) != NodeKind::Element {
            continue;
        }
        for named in iter::once(node).chain(doc.cursor_attributes(node)) {
            names.push((
                doc.namespace_uri(named).map(str::to_owned),
                doc.local_name(named).unwrap().to_owned(),
            ));
        }
    }
    names
}

/// When the document is well-formed in shape, writing it and reading it back must keep the
/// expanded name of every element and attribute.
#[track_caller]
fn assert_output_keeps_expanded_names(doc: &Document, context: &str) {
    let top: Vec<NodeKind> = doc
        .cursor_children(doc.root_handle().as_node())
        .map(|node| doc.kind(node))
        .collect();
    let elements = top
        .iter()
        .filter(|&&kind| kind == NodeKind::Element)
        .count();
    if elements != 1 || top.iter().any(|&kind| kind.is_character_data()) {
        return;
    }
    let xml = doc
        .to_xml_string()
        .unwrap_or_else(|error| panic!("{context}: serialization failed: {error}"));
    let reparsed = Document::parse(StringEventReader::from_str(&xml))
        .unwrap_or_else(|error| panic!("{context}: {xml:?} does not parse: {error}"));
    assert_eq!(
        expanded_names(&reparsed),
        expanded_names(doc),
        "{context}: {xml:?}"
    );
}

/// A tiny deterministic generator. Reproducibility matters more than distribution quality here:
/// a failure must be replayable from its seed alone.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next_below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % bound.max(1)
    }
}
