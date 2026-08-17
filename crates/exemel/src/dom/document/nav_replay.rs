use crate::dom::NodeSource;
use alloc::borrow::Cow;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::NodeKind;
use crate::sink::{Sink, SinkNs};

use crate::dom::append_sink::{AppendSink, NavAttr};
use crate::dom::{Navigator, NodeAccessError, NodeRef};

enum NavWork<'a, S: Navigator + ?Sized> {
    /// Replay `node` (and, if it is an element, schedule its children then its end tag).
    Open(NodeRef<'a, S>),
    /// Emit a deferred element end tag.
    Close {
        prefix: Option<&'a str>,
        local: &'a str,
    },
}

/// Start-tag buffers reused across elements, holding names borrowed from the source.
struct StartTagScratch<'a> {
    namespaces: Vec<SinkNs<'a>>,
    attributes: Vec<NavAttr<'a>>,
    /// Attribute values the source could not lend, keyed by their index in `attributes`.
    owned_values: Vec<(usize, String)>,
}

/// Replay one source node (and its subtree) into an [`AppendSink`], used by
/// [`crate::dom::Document::from_document`], propagating destination capacity errors.
///
/// The walk is iterative (an explicit heap stack of [`NavWork`] items), so an arbitrarily deep
/// source tree cannot overflow the native call stack.
pub(super) fn emit_nav_node<S: Navigator + ?Sized>(
    node: NodeRef<'_, S>,
    sink: &mut AppendSink<'_>,
) -> Result<(), NodeAccessError> {
    let mut stack = vec![NavWork::Open(node)];
    let mut child_buf = Vec::new();
    let mut scratch = StartTagScratch {
        namespaces: Vec::new(),
        attributes: Vec::new(),
        owned_values: Vec::new(),
    };
    while let Some(work) = stack.pop() {
        match work {
            NavWork::Open(n) => match n.kind() {
                NodeKind::Element => {
                    let (prefix, local) = emit_nav_element_open(n, sink, &mut scratch)?;
                    stack.push(NavWork::Close { prefix, local });
                    // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "Retaining completed children repeatedly expands traversal work.")]
                    child_buf.clear();
                    child_buf.extend(n.children());
                    for &c in child_buf.iter().rev() {
                        stack.push(NavWork::Open(c));
                    }
                }
                NodeKind::Text => {
                    sink.text(&n.string_value())?;
                }
                NodeKind::CData => {
                    sink.cdata(&n.string_value())?;
                }
                NodeKind::Comment => {
                    sink.comment(&n.string_value())?;
                }
                NodeKind::ProcessingInstruction => {
                    // A Navigator processing-instruction node always has a target.
                    let target = n.pi_target().unwrap_or("");
                    sink.processing_instruction(target, &n.string_value())?;
                    if let Some(origin) = n.entity_origin() {
                        sink.event_origin(
                            crate::model::EventOrigin::new(origin),
                            NodeKind::ProcessingInstruction,
                        );
                    }
                }
                NodeKind::DocumentType => {
                    if let Some((name, public_id, system_id)) = n.doctype_info() {
                        sink.doctype(name, public_id, system_id)?;
                    }
                }
                _ => {}
            },
            NavWork::Close { prefix, local } => {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "this function accepts only AppendSink, whose end_element only pops the saved frame, truncates namespace state, and always returns Ok")]
                sink.end_element(prefix, local)?;
            }
        }
    }
    Ok(())
}

/// Replay one source element's start tag (namespaces + attributes) into `sink`, returning its
/// lexical name, borrowed from the source, for the deferred end tag (see the driver in
/// [`emit_nav_node`]).
fn emit_nav_element_open<'a, S: Navigator + ?Sized>(
    node: NodeRef<'a, S>,
    sink: &mut AppendSink<'_>,
    scratch: &mut StartTagScratch<'a>,
) -> Result<(Option<&'a str>, &'a str), NodeAccessError> {
    let interner = node.document().interner();
    let q = node.raw_qname();
    let el_prefix = q.and_then(|q| q.prefix).map(|a| interner.resolve(a));
    let el_local = q.map(|q| interner.resolve(q.local)).unwrap_or_default();
    let el_namespace = node
        .raw_expanded_name()
        .and_then(|expanded| expanded.namespace)
        .map(|a| interner.resolve(a));
    scratch.namespaces.clear();
    for n in node.namespace_nodes() {
        if let Some((p, u)) = n.raw_namespace_binding() {
            scratch.namespaces.push(SinkNs {
                prefix: p.map(|a| interner.resolve(a)),
                uri: interner.resolve(u),
            });
        }
    }
    scratch.attributes.clear();
    scratch.owned_values.clear();
    for a in node.attribute_nodes() {
        let aq = a.raw_qname();
        let value = match a.string_value() {
            Cow::Borrowed(value) => value,
            Cow::Owned(value) => {
                scratch.owned_values.push((scratch.attributes.len(), value));
                Default::default()
            }
        };
        scratch.attributes.push(NavAttr {
            prefix: aq.and_then(|q| q.prefix).map(|x| interner.resolve(x)),
            local: aq.map(|q| interner.resolve(q.local)).unwrap_or_default(),
            namespace: a
                .raw_expanded_name()
                .and_then(|expanded| expanded.namespace)
                .map(|x| interner.resolve(x)),
            value,
        });
    }
    if scratch.owned_values.is_empty() {
        sink.start_nav_element(
            el_prefix,
            el_local,
            el_namespace,
            &scratch.attributes,
            &scratch.namespaces,
        )?;
    } else {
        #[cfg(all(test, feature = "std"))]
        super::super::campaign_work::record(
            super::super::campaign_work::Work::NavReplayAttributeClone,
        );
        let mut attributes: Vec<NavAttr<'_>> = scratch.attributes.clone();
        for (index, value) in &scratch.owned_values {
            attributes[*index].value = value;
        }
        sink.start_nav_element(
            el_prefix,
            el_local,
            el_namespace,
            &attributes,
            &scratch.namespaces,
        )?;
    }
    if let Some(origin) = node.entity_origin() {
        sink.event_origin(crate::model::EventOrigin::new(origin), NodeKind::Element);
    }
    Ok((el_prefix, el_local))
}
