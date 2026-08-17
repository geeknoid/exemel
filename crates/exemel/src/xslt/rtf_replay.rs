//! Builds a recorded result-tree fragment into a document's arena.

use crate::dom::{Document, NodeHandle};
use crate::sink::{Sink as _, SinkAttr, SinkNs};
use alloc::vec::Vec;

use crate::xslt::helpers::{DOE_MARKER, INTERNAL_NS, INTERNAL_PREFIX};
use crate::xslt::result::RtfOp;

/// Return the 0-based preorder element indices (under the RTF host) of every `RtfOp::RawText`
/// DOE marker created when replaying `ops`.
pub(super) fn raw_text_element_indices(ops: &[RtfOp]) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut elem_index = 0usize;
    for op in ops {
        match op {
            RtfOp::Start { .. } => elem_index += 1,
            RtfOp::RawText(_) => {
                indices.push(elem_index);
                elem_index += 1;
            }
            _ => {}
        }
    }
    indices
}

/// Build an isolated fragment, preserving the destination document's storage limits.
pub(in crate::xslt) fn fragment_document(
    mut fragment: Document,
    ops: &[RtfOp],
    operation_limit: usize,
) -> crate::Result<Document> {
    if ops.len() > operation_limit {
        return Err(crate::Error::resource_limit(crate::Position::START)
            .with_context("XSLT fragment operation limit"));
    }
    let host = fragment.create_element_handle(super::transform::RTF_HOST)?;
    fragment.append_child(fragment.root_handle().as_node(), host);
    replay_rtf(&mut fragment, host, ops)?;
    Ok(fragment)
}

/// Append the nodes recorded by `ops` under `parent`.
///
/// Splits rendered names, separates namespace declarations, and resolves prefixes.
fn replay_rtf(doc: &mut Document, parent: NodeHandle, ops: &[RtfOp]) -> crate::Result<()> {
    let mut sink = doc.append_sink(parent);
    let mut attrs: Vec<SinkAttr<'_>> = Vec::new();
    let mut namespaces: Vec<SinkNs<'_>> = Vec::new();
    for op in ops {
        match op {
            RtfOp::Start { name, attrs: list } => {
                attrs.clear();
                namespaces.clear();
                for (name, value) in list {
                    match split_name(name) {
                        (None, "xmlns") => namespaces.push(SinkNs {
                            prefix: None,
                            uri: value,
                        }),
                        (Some("xmlns"), prefix) => namespaces.push(SinkNs {
                            prefix: Some(prefix),
                            uri: value,
                        }),
                        (prefix, local) => attrs.push(SinkAttr {
                            prefix,
                            local,
                            value,
                        }),
                    }
                }
                let (prefix, local) = split_name(name);
                sink.start_element(prefix, local, &attrs, &namespaces)
            }
            RtfOp::End => sink.end_element(
                None,
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "replay_rtf always uses Document::append_sink, whose AppendSink::end_element explicitly ignores both _prefix and _local and only pops its tracked stack/namespace mark. The replacement local-name literal is never read, copied or interned; no allocation, work or error changes.")]
                "",
            ),
            RtfOp::Text(text) => sink.text(text),
            // A `disable-output-escaping` run becomes a private marker element (see `DOE_MARKER`)
            // holding the raw text, which is what a later `copy-of` looks for to re-emit it
            // unescaped (§16.4). The marker is not merely a survival aid for a round trip that no
            // longer happens: it is where the fragment records that this run is raw, and it keeps
            // the run from coalescing into an adjacent escaped one, which a flag on the text node
            // could not do.
            RtfOp::RawText(text) => {
                let ns = [SinkNs {
                    prefix: Some(INTERNAL_PREFIX),
                    uri: INTERNAL_NS,
                }];
                sink.start_element(Some(INTERNAL_PREFIX), DOE_MARKER, &[], &ns)?;
                sink.text(text)?;
                sink.end_element(
                    None,
                    // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "This raw-marker end call uses the same concrete AppendSink::end_element implementation, which ignores its _local argument and closes its tracked open element. Changing the unused literal leaves every node, namespace, allocation, charge and error unchanged.")]
                    "",
                )
            }
            RtfOp::Comment(text) => sink.comment(text),
            RtfOp::Pi(target, data) => sink.processing_instruction(target, data),
        }?;
    }
    Ok(())
}

/// Split a rendered name into its prefix and local part.
fn split_name(name: &str) -> (Option<&str>, &str) {
    match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "test assertions require valid fixture nodes"
    )]

    use super::{fragment_document, replay_rtf};
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::result::RtfOp;

    #[test]
    fn bounded_fragment_replay_propagates_storage_failure_and_preserves_success() {
        let ops = [RtfOp::Text("payload".into())];
        let needed = fragment_document(Document::new().unwrap(), &ops, usize::MAX)
            .unwrap()
            .arena_len();
        let mut admitted = Document::new().unwrap();
        admitted.limit_campaign_nodes(needed);
        let fragment = fragment_document(admitted, &ops, usize::MAX).unwrap();
        assert_eq!(fragment.root().as_node().string_value(), "payload");
        for limit in [0, needed - 1] {
            let mut denied = Document::new().unwrap();
            denied.limit_campaign_nodes(limit);
            let error = fragment_document(denied, &ops, usize::MAX).unwrap_err();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        }
    }
    use alloc::vec;
    use compact_str::CompactString;

    #[test]
    fn interrupted_campaign_raw_fragment_text_propagates_node_capacity_errors() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<root/>",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        doc.limit_campaign_nodes(doc.arena_len() + 2);
        assert_eq!(
            replay_rtf(&mut doc, root, &[RtfOp::RawText("raw".into())])
                .unwrap_err()
                .category(),
            crate::ErrorCategory::ResourceLimit,
        );
        let marker = doc.resolve(root).unwrap().first_child().unwrap();
        assert!(marker.first_child().is_none());
    }

    #[test]
    fn interrupted_campaign_raw_fragment_marker_admission_propagates_capacity_errors() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        doc.interner
            .set_capacity_limits(doc.interner.len(), usize::MAX);
        let error = replay_rtf(&mut doc, root, &[RtfOp::RawText("<raw/>".into())]).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(
            doc.resolve(root).unwrap().to_xml_string().unwrap(),
            "<root></root>"
        );
    }

    #[test]
    fn consecutive_fragment_elements_do_not_reuse_attributes_or_namespaces() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let ops = vec![
            RtfOp::Start {
                name: CompactString::from("p:first"),
                attrs: vec![
                    (CompactString::from("xmlns:p"), CompactString::from("urn:p")),
                    (CompactString::from("a"), CompactString::from("one")),
                ],
            },
            RtfOp::End,
            RtfOp::Start {
                name: CompactString::from("second"),
                attrs: vec![],
            },
            RtfOp::End,
        ];
        replay_rtf(&mut doc, root, &ops).unwrap();
        assert_eq!(
            doc.resolve(root).unwrap().to_xml_string().unwrap(),
            r#"<root><p:first xmlns:p="urn:p" a="one"></p:first><second></second></root>"#
        );
    }

    #[test]
    fn a_rejected_fragment_node_stops_the_replay() {
        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let before = doc.resolve(root).unwrap().to_xml_string().unwrap();
        let names = doc.interner.len();
        doc.interner.set_capacity_limits(names, usize::MAX);
        let ops = vec![
            RtfOp::Start {
                name: CompactString::from("new-name"),
                attrs: vec![],
            },
            RtfOp::End,
            RtfOp::Text("not added".into()),
        ];
        let error = replay_rtf(&mut doc, root, &ops).unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(doc.resolve(root).unwrap().to_xml_string().unwrap(), before);
    }

    #[test]
    fn raw_text_replay_declares_and_uses_internal_prefix() {
        use crate::xslt::helpers::{DOE_MARKER, INTERNAL_NS, INTERNAL_PREFIX};

        let mut doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        replay_rtf(&mut doc, root, &[RtfOp::RawText("raw".into())]).unwrap();
        let marker = doc
            .resolve(root)
            .unwrap()
            .first_child()
            .unwrap()
            .as_element()
            .unwrap();
        assert_eq!(marker.qname().prefix, Some(INTERNAL_PREFIX));
        assert_eq!(marker.local_name(), DOE_MARKER);
        assert_eq!(marker.namespace_uri(), Some(INTERNAL_NS));
        assert!(
            marker
                .namespaces()
                .any(|ns| ns.prefix() == Some(INTERNAL_PREFIX) && ns.uri() == INTERNAL_NS)
        );
    }
}
