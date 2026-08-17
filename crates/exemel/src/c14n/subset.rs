//! Canonicalization of a document subset selected by a node-set, a set of individual nodes.
//! The merlin document-subset test suite specifies these behaviors.
//! The walk skips elements outside the set but still visits their descendants.
//! Namespace and attribute rendering follows the nearest output ancestor rather than a cumulative stack.

use crate::dom::NodeSource;
use core::iter;

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Atom;
use crate::NodeKind;
use crate::QName;
use crate::dom::{ElementRef, Navigator, NodeAccessError, NodeRef};

use crate::c14n::CanonicalizationEngine;
use crate::c14n::CanonicalizerError;
use crate::c14n::attr_entry::AttrEntry;
use crate::c14n::canonicalization_mode::CanonicalizationMode;
use crate::c14n::chunk_driver::Driver;
use crate::c14n::chunk_output::{Buffer, ChunkOutput};
use crate::c14n::document::root_element;
use crate::c14n::namespace_scope::{NamespaceStack, should_render, visibly_utilized};
use crate::c14n::position_set::PositionSet;
use crate::c14n::scratch::{Scratch, walk_capacity};
use crate::c14n::serializer::{self, Escape};
use crate::c14n::xml_attrs::XmlScope;
#[cfg(feature = "dsig")]
use alloc::collections::BTreeSet;
use core::ops;

type WorkCharge<'a> = &'a (dyn Fn(u64) -> crate::Result<()> + Send + Sync);

fn charge_steps(charge: Option<WorkCharge<'_>>, steps: u64) -> Result<(), CanonicalizerError> {
    if steps > 0
        && let Some(charge) = charge
    {
        charge(steps)?;
    }
    Ok(())
}

pub(super) fn start_subset<
    'a,
    N: Navigator + ?Sized + 'a,
    B: Buffer<M> + Send + 'a,
    M: Copy + Send + Sync + 'a,
>(
    doc: &'a N,
    node_set: Result<PositionSet, NodeAccessError>,
    options: &CanonicalizationEngine,
    buffer: B,
    memory: M,
) -> Driver<'a, B, M> {
    let options = options.clone();
    let output = ChunkOutput::new(buffer, memory, options.output_chunk_size());
    let producer = output.clone();
    let future = Box::pin(async move {
        canonicalize_subset_impl(doc, node_set, &options, &producer, None).await
    });
    Driver::new(future, output)
}

#[cfg(feature = "dsig")]
pub(super) fn start_subset_metered<
    'a,
    N: Navigator + ?Sized + 'a,
    B: Buffer<M> + Send + 'a,
    M: Copy + Send + Sync + 'a,
    F: Fn(u64) -> crate::Result<()> + Send + Sync + 'a,
>(
    doc: &'a N,
    selected: &'a BTreeSet<crate::dom::NodeHandle>,
    options: &CanonicalizationEngine,
    buffer: B,
    memory: M,
    charge: F,
) -> Driver<'a, B, M> {
    let options = options.clone();
    let output = ChunkOutput::new(buffer, memory, options.output_chunk_size());
    let producer = output.clone();
    let future = Box::pin(async move {
        let charge_ref: WorkCharge<'_> = &charge;
        let node_set = PositionSet::resolve_metered(doc, selected.iter().copied(), charge_ref)?;
        canonicalize_subset_impl(doc, Ok(node_set), &options, &producer, Some(charge_ref)).await
    });
    Driver::new(future, output)
}

async fn canonicalize_subset_impl<M: Copy>(
    doc: &(impl Navigator + ?Sized),
    node_set: Result<PositionSet, NodeAccessError>,
    options: &CanonicalizationEngine,
    output: &ChunkOutput<impl Buffer<M>, M>,
    charge: Option<WorkCharge<'_>>,
) -> Result<(), CanonicalizerError> {
    let node_set = &node_set.map_err(crate::Error::from)?;
    let mut rendered = NamespaceStack::new();
    let prune = PruneIndex::build(doc, node_set, charge)?;
    let root = NodeRef::from_position(doc, doc.storage_root());
    let root_elem = root_element(root);
    // Document-level comment/PI nodes (siblings of the document element) get the canonical
    // surrounding newline (followed by `\n` before the root element, preceded by `\n` after it),
    // exactly as the whole-document event path does.
    let mut before_root = root_elem.is_some();
    for c in root.children() {
        charge_steps(charge, 1)?;
        if Some(c) == root_elem {
            before_root = false;
            write_subset_node(c, node_set, options, &prune, &mut rendered, output, charge).await?;
            continue;
        }
        let emit = match c.kind() {
            NodeKind::Comment => node_set.contains(c.position()) && options.comments(),
            NodeKind::ProcessingInstruction => node_set.contains(c.position()),
            _ => false,
        };
        if emit {
            if !before_root {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal only appends or awaits split_pieces and unconditionally returns Ok(())")]
                output.literal("\n").await?;
            }
            write_subset_node(c, node_set, options, &prune, &mut rendered, output, charge).await?;
            if before_root {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal only appends or awaits split_pieces and unconditionally returns Ok(())")]
                output.literal("\n").await?;
            }
        } else {
            // Every root child reaching this arm is either an unselected PI/comment or a node kind
            // canonicalization never emits; none can have descendants.
            write_subset_node(c, node_set, options, &prune, &mut rendered, output, charge).await?;
        }
    }
    Ok(())
}

/// Parts of the document that the subset walk can skip.
///
/// A document subset is usually a small subtree of a much larger document.
/// An element outside the node-set can still contribute namespace declarations whose owning element is absent from the output.
/// Without this index, the walk must visit every node.
/// `relevant` contains the selected nodes and all their ancestors.
/// Attribute and namespace nodes use their owning element as their parent.
/// Thus, `relevant` contains exactly the paths from the document root to selected nodes.
///
/// An element outside `relevant` roots a subtree with no selected nodes.
///
/// This alone does not permit skipping the subtree.
/// An element with no selected descendant still renders orphan declarations for selected namespace nodes in scope.
/// An ancestor above the subtree can declare such a node.
/// `ns_owners` holds the elements that declare selected namespace nodes.
/// Skipping also requires that no ancestor of the subtree root belongs to `ns_owners`.
///
/// This test ignores shadowing, so it can visit subtrees that contain nothing to render.
/// It never skips a subtree with something to render.
/// Without selected nodes in the subtree, the same conclusion applies to all descendants.
/// Their in-scope sets add only their own and intervening declarations, none of which are selected.
struct PruneIndex {
    relevant: PositionSet,
    ns_owners: PositionSet,
    /// Child edges `(parent, child)` of `relevant`, grouped by parent, each group in document order.
    children: Vec<(u32, u32)>,
}

impl PruneIndex {
    fn build(
        doc: &(impl Navigator + ?Sized),
        set: &PositionSet,
        charge: Option<WorkCharge<'_>>,
    ) -> Result<Self, CanonicalizerError> {
        let mut relevant = PositionSet::with_capacity_hint(doc, set.len());
        let mut ns_owners = PositionSet::new(doc);
        let dense_subset = set.is_dense();
        let mut children = Vec::with_capacity(set.len());
        for n in set.iter() {
            charge_steps(charge, 1)?;
            let n = NodeRef::from_position(doc, n);
            if n.kind() == NodeKind::Namespace
                && let Some(owner) = n.parent()
            {
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, unary.remove_not, stmt.delete_call, tag = "equivalent", reason = "Pre-promoting private ns_owners storage to a dense bitset only changes internal representation; PositionSet::insert auto-promotes and membership queries return identical results.")]
                if dense_subset && !ns_owners.is_dense() {
                    ns_owners.ensure_dense();
                }
                ns_owners.insert(owner.position());
            }
            let mut cur = Some(n);
            // Stop at the first node already recorded: everything above it is recorded too, as are
            // the child edges along the way.
            while let Some(c) = cur {
                charge_steps(charge, 1)?;
                if !relevant.insert(c.position()) {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Revisiting a known ancestor must terminate this walk.")]
                    break;
                }
                let kind = c.kind();
                let parent = c.parent();
                // Attribute and namespace nodes are parented to their element but are not on its
                // child list, so they contribute reachability without contributing a walk step.
                if let Some(p) = parent
                    && !matches!(kind, NodeKind::Attribute | NodeKind::Namespace)
                {
                    children.push((p.compact_position(), c.compact_position()));
                }
                cur = parent;
            }
        }
        children.sort_unstable();
        for siblings in children.chunk_by_mut(|a, b| a.0 == b.0) {
            siblings.sort_unstable_by(|&(_, a), &(_, b)| {
                doc.storage_document_order(a as usize, b as usize)
            });
        }
        Ok(Self {
            relevant,
            ns_owners,
            children,
        })
    }

    /// Whether the subtree rooted at `node` emits nothing at all and can be skipped whole.
    fn can_skip_subtree(
        &self,
        node: NodeRef<'_, impl Navigator + ?Sized>,
        selected_ns: bool,
    ) -> bool {
        !self.relevant.contains(node.position()) && !selected_ns
    }

    /// Whether `node` or any ancestor declares a selected namespace node.
    /// Only such declarations can give an element something to render when it has no selected nodes of its own.
    fn inherits_selected_ns(&self, node: NodeRef<'_, impl Navigator + ?Sized>) -> bool {
        // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "An empty owner set makes both contains predicates false, so its early emptiness guard changes only traversal work.")]
        !self.ns_owners.is_empty()
            && (self.ns_owners.contains(node.position())
                || node
                    .ancestors()
                    .any(|a| self.ns_owners.contains(a.position())))
    }

    /// The children of `elem` the walk must visit, or `None` when it must visit them all.
    ///
    /// This keeps work proportional to the subset rather than the whole document.
    /// Without it, a signature with one reference per element walks every sibling again for every reference.
    /// It applies only when no ancestor of `elem` declares a selected namespace node.
    /// Otherwise, a child outside the subset still renders orphan declarations and the walk must visit it.
    fn descend(
        &self,
        elem: NodeRef<'_, impl Navigator + ?Sized>,
        selected_ns: bool,
    ) -> Option<ops::Range<usize>> {
        if selected_ns {
            return None;
        }
        let parent = elem.compact_position();
        let start = self.children.partition_point(|&(p, _)| p < parent);
        let len = self.children[start..].partition_point(|&(p, _)| p == parent);
        Some(start..start + len)
    }
}

/// A pending unit of work for the iterative document-subset walk in [`write_subset_node`].
enum SubsetWork {
    /// Emit the node at this position (and, if it is an element, schedule its children then its deferred end tag).
    Open {
        node: u32,
        inherited_ns: bool,
        siblings: bool,
        next_edge: u32,
        end_edge: u32,
        /// Inclusive mode only: the `xml:*` scope mark of the node's parent.
        xml_mark: u32,
    },
    /// Emit a deferred end tag for an element in the set and pop the namespace state that it pushed.
    /// The two marks use `u32` because namespace and ancestor counts never approach 4 billion.
    /// This keeps the frame as wide as the frame for the whole-subtree walk.
    /// A wider frame increases the peak memory per element in the `stack` Vec.
    Close {
        name: QName,
        /// Exclusive mode: the `rendered` length to restore. Inclusive mode: the `anc_ns` length to
        /// restore. The two modes never share a walk, so one slot serves both.
        ns_mark: u32,
        /// Inclusive mode only: the nearest-output-ancestor block start to restore into `cur_anc`
        /// (`u32::MAX` encodes "no output ancestor"). Ignored in exclusive mode.
        prev_anc: u32,
    },
}

/// Sentinel for `SubsetWork::Close::prev_anc` meaning "no enclosing output ancestor".
const NO_ANC: u32 = u32::MAX;

#[expect(
    clippy::too_many_lines,
    reason = "one iterative walk: the pre-order driver, the in-set/orphan namespace split, and the        incremental nearest-output-ancestor stack read most naturally as a single loop rather than        split across helpers that would each re-take the same borrows"
)]
async fn write_subset_node<'a, M: Copy>(
    node: NodeRef<'a, impl Navigator + ?Sized>,
    set: &PositionSet,
    opts: &CanonicalizationEngine,
    prune: &PruneIndex,
    rendered: &mut NamespaceStack,
    output: &ChunkOutput<impl Buffer<M>, M>,
    charge: Option<WorkCharge<'_>>,
) -> Result<(), CanonicalizerError> {
    let doc = node.document();
    // Iterative pre-order walk with an explicit heap stack, exactly as [`crate::c14n::document`] does for
    // whole-subtree canonicalization, so canonicalizing an arbitrarily deep document subset cannot
    // overflow the native call stack. In-set element end tags and their namespace scope are
    // deferred via `Close` frames placed beneath the element's children.
    let is_element = node.is_element();
    // #[gamma::skip(literal.int_decrement, literal.int_increment, iter.max_to_min, tag = "equivalent", reason = "the private traversal vector grows on push; initial capacity does not change subset selection, order, or canonical output")]
    let mut stack = Vec::with_capacity(walk_capacity(is_element).max(1));
    stack.push(SubsetWork::Open {
        node: node.compact_position(),
        inherited_ns: prune.inherits_selected_ns(node),
        siblings: false,
        next_edge:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "the initial Open frame has siblings=false; both edge cursors are read only by sibling frames")]
            0,
        end_edge: 0,
        xml_mark:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "XmlScope starts with an empty undo log; its initial restore at zero or one performs no undo operation")]
            0,
    });
    let exclusive = opts.mode().is_exclusive();
    // Inclusive mode's in-scope `xml:*` attributes, kept down the walk so that each subset apex
    // inherits them without rescanning its ancestors.
    let mut xml_scope = if
    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "exclusive mode never consults xml_scope; constructing an unused inherited scope cannot change the emitted XML")]
    exclusive {
        XmlScope::default()
    } else {
        XmlScope::of_ancestors(node, opts.mode(), Some(set))
    };
    // Reused across every element so assembling a start tag does not allocate a fresh Vec per
    // element per buffer; each is cleared on entry and its contents never outlive the element.
    // Only the buffers that every element of an element walk fills start with room.
    let mut scratch = Scratch::<'a> {
        utilized: Vec::with_capacity(walk_capacity(
            // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "This bounded Boolean chooses only the private scratch vector's initial capacity; pushes retain the same utilized namespace prefixes.")]
            is_element && exclusive,
        )),
        ..Scratch::default()
    };
    // Inclusive mode's nearest-output-ancestor bindings, maintained incrementally down the walk
    // instead of re-derived per element by walking to the nearest in-set ancestor and recomputing
    // its in-scope set at O(sum of depths). Each output (in-set) element appends its own
    // in-set in-scope bindings as one contiguous block whose tail is always the nearest such block;
    // `cur_anc` holds that block's start, so the nearest output ancestor's set is `anc_ns[cur_anc..]`
    // with no per-block index Vec to allocate. An element outside the node-set is never a valid
    // output ancestor, so it consults `cur_anc` but never pushes: descendants correctly bind against
    // the enclosing in-set element, not the skipped one. The matching `Close` frame truncates
    // `anc_ns` back to the mark taken on entry and restores the prior `cur_anc`, so the unwind is a
    // structural length/scalar restore rather than a hand-matched pop.
    let mut anc_ns: Vec<(Option<Atom>, Atom)> = Vec::new();
    let mut cur_anc: Option<usize> =
    // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "The default Some(0) denotes the same empty ancestor tail as None while anc_ns is empty; every entered output element replaces it and every restoration truncates to that empty tail.")]
    None;
    while let Some(work) = stack.pop() {
        let (node, inherited_ns, siblings, next_edge, end_edge, xml_mark) = match work {
            SubsetWork::Open {
                node,
                inherited_ns,
                siblings,
                next_edge,
                end_edge,
                xml_mark,
            } => (node, inherited_ns, siblings, next_edge, end_edge, xml_mark),
            SubsetWork::Close {
                name,
                ns_mark,
                prev_anc,
            } => {
                let prefix = name.prefix.map(|p| doc.interner().resolve(p));
                let local = doc.interner().resolve(name.local);
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::close only appends through infallible buffer operations and unconditionally returns Ok(())")]
                output.close(prefix, local).await?;
                if exclusive {
                    rendered.truncate(ns_mark as usize);
                } else {
                    anc_ns.truncate(ns_mark as usize);
                    cur_anc = (prev_anc != NO_ANC).then_some(prev_anc as usize);
                }
                output.drain().await;
                continue;
            }
        };
        let node = NodeRef::from_position(doc, node as usize);
        charge_steps(charge, 1)?;
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalSubsetVisit);
        if siblings && let Some(next) = node.next_sibling() {
            stack.push(SubsetWork::Open {
                node: next.compact_position(),
                inherited_ns,
                siblings: true,
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Sibling-walk frames have end_edge zero, so either placeholder cursor zero or one leaves the deferred-edge branch empty.")]
                next_edge: 0,
                end_edge: 0,
                xml_mark,
            });
        } else if next_edge < end_edge {
            stack.push(SubsetWork::Open {
                node: prune.children[next_edge as usize].1,
                inherited_ns,
                siblings: false,
                next_edge:
                // #[gamma::skip(arith.add_to_mul, tag="timeout", reason="Dec10 7b4f8f612229 repeats the same selected edge indefinitely.")]
                next_edge +
                // #[gamma::skip(literal.int_decrement, tag="timeout", reason="Dec10 247af62c7be7 stops advancing the selected-edge cursor.")]
                1,
                end_edge,
                xml_mark,
            });
        }
        let selected_ns = inherited_ns || prune.ns_owners.contains(node.position());
        match node.kind() {
            NodeKind::Element => {
                let elem = node.as_element().expect("element frame");
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Exclusive mode never reads xml_scope; restoring its initially empty undo log changes no output.")]
                !exclusive {
                    xml_scope.restore(xml_mark as usize);
                }
                // Captured before this element mutates either stack; `u32` because the counts
                // are namespace/ancestor depths, not document sizes.
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "rendered/anc_ns hold in-scope namespace bindings on one root-to-node path; their lengths cannot approach u32::MAX"
                )]
                let ns_mark = if exclusive {
                    rendered.len() as u32
                } else {
                    anc_ns.len() as u32
                };
                let prev_anc =
                // #[gamma::skip(fallback.map_or_to_default, tag = "equivalent", reason = "None occurs only with an empty ancestor buffer; restoring index zero instead of the no-ancestor sentinel denotes the identical empty tail after truncation.")]
                cur_anc.map_or(NO_ANC, |v| {
                        #[expect(
                            clippy::cast_possible_truncation,
                            reason = "an ancestor block start indexes in-scope namespace bindings on                   one path; it cannot approach u32::MAX"
                        )]
                        let v = v as u32;
                        v
                    });
                let in_set = set.contains(node.position());
                if in_set {
                    let name = node.raw_qname().unwrap_or(QName::local(Atom::EMPTY));
                    let prefix = name.prefix.map(|p| doc.interner().resolve(p));
                    let local = doc.interner().resolve(name.local);
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::open only appends through infallible buffer operations and unconditionally returns Ok(())")]
                    output.open(prefix, local).await?;
                    let ns_visited = prepare_subset_namespaces(
                        elem,
                        set,
                        opts,
                        rendered,
                        nearest_output_ancestor(&anc_ns, cur_anc),
                        &mut scratch,
                    );
                    charge_steps(charge, ns_visited)?;
                    for &(prefix, uri) in &scratch.ns_render {
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::namespace only appends through infallible buffer operations and unconditionally returns Ok(())")]
                        output
                            .namespace(
                                prefix.map(|p| doc.interner().resolve(p)),
                                doc.interner().resolve(uri),
                            )
                            .await?;
                    }
                    // An in-set element is an output ancestor for its descendants: publish its
                    // own in-set in-scope bindings (already assembled in `scratch.subset_own` by
                    // the inclusive branch above) as a new block and make it the current nearest
                    // ancestor. Exclusive mode dedups via `rendered` instead and leaves this
                    // stack untouched.
                    if
                    // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Exclusive mode deduplicates namespaces with rendered and never reads the inclusive ancestor stack.")]
                    !exclusive {
                        cur_anc = Some(anc_ns.len());
                        anc_ns.extend_from_slice(&scratch.subset_own);
                    }
                    write_subset_attributes(
                        elem,
                        set,
                        opts.mode(),
                        &mut xml_scope,
                        &mut scratch.attrs,
                        output,
                        charge,
                    )
                    .await?;
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal only appends through infallible buffer operations and unconditionally returns Ok(())")]
                    output.literal(">").await?;
                    stack.push(SubsetWork::Close {
                        name,
                        ns_mark,
                        prev_anc,
                    });
                } else {
                    if
                    // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "An irrelevant subtree emits no bindings and descend returns an empty relevant-child range; skipping this optimization emits the same bytes.")]
                    prune.can_skip_subtree(node, selected_ns) {
                        // #[gamma::skip(loop.delete_continue, loop.continue_to_break, tag = "equivalent", reason = "descend schedules only relevant children unless selected_ns is inherited, which forbids this branch. Thus an irrelevant frame here can only be the initial root, with no pending work.")]
                        continue;
                    }
                    // An element outside the node-set is not emitted, but any of its namespace
                    // nodes that *are* in the node-set still render (as bare `xmlns:*`
                    // declarations) at this position — a Canonical XML document-subset behavior
                    // (see merlin-c14n-two-03/06/07, and the exclusive namespace-node-only sets
                    // merlin-c14n-two-24/26).
                    let ns_visited = if exclusive {
                        subset_exclusive_orphan_ns(elem, set, opts, &mut scratch.ns_render)
                    } else {
                        let visited = in_set_ns_bindings_into(elem, set, &mut scratch.subset_own);
                        let ancestor = nearest_output_ancestor(&anc_ns, cur_anc);
                        subset_ns_render_into(
                            doc,
                            &scratch.subset_own,
                            ancestor,
                            false,
                            &mut scratch.ns_render,
                        );
                        visited
                    };
                    charge_steps(charge, ns_visited)?;
                    for &(prefix, uri) in &scratch.ns_render {
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::namespace only appends through infallible buffer operations and unconditionally returns Ok(())")]
                        output
                            .namespace(
                                prefix.map(|p| doc.interner().resolve(p)),
                                doc.interner().resolve(uri),
                            )
                            .await?;
                    }
                }
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Exclusive mode never consults inherited xml attributes; the extra scope entries are unused.")]
                !exclusive {
                    xml_scope.enter(elem, opts.mode(), in_set);
                }
                let child_xml_mark = u32::try_from(xml_scope.mark())
                    .expect("in-scope xml attributes fit source positions");
                if let Some(only) = prune.descend(node, selected_ns) {
                    if !only.is_empty() {
                        stack.push(SubsetWork::Open {
                            node: prune.children[only.start].1,
                            siblings: false,
                            next_edge: u32::try_from(
                                // #[gamma::skip(arith.add_to_sub, tag="outofmem", reason="Dec10 3ce622015134 exhausted memory by revisiting subset edges.")]
                                only.start + 1,
                            )
                            .expect("subset edge count fits source positions"),
                            end_edge: u32::try_from(only.end)
                                .expect("subset edge count fits source positions"),
                            inherited_ns: selected_ns,
                            xml_mark: child_xml_mark,
                        });
                    }
                } else if let Some(child) = node.first_child() {
                    stack.push(SubsetWork::Open {
                        node: child.compact_position(),
                        inherited_ns: selected_ns,
                        siblings: true,
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "The paired end_edge is zero, so changing this unused sibling-walk placeholder from zero to one schedules no deferred edge.")]
                        next_edge: 0,
                        end_edge:
                        // #[gamma::skip(literal.int_increment, tag="outofmem", reason="Dec10 f7c55a9b446e creates a phantom pending edge and exhausted memory.")]
                        0,
                        xml_mark: child_xml_mark,
                    });
                }
            }
            NodeKind::Text | NodeKind::CData if set.contains(node.position()) => {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::write only appends through infallible buffer operations and unconditionally returns Ok(())")]
                output.write(&node.string_value(), Escape::Text).await?;
            }
            NodeKind::Comment if set.contains(node.position()) && opts.comments() => {
                let value = node.string_value();
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::comment only appends through infallible buffer operations and unconditionally returns Ok(())")]
                output.comment(value.as_ref()).await?;
            }
            NodeKind::ProcessingInstruction if set.contains(node.position()) => {
                let data = node.string_value();
                let target = node.pi_target().unwrap_or("");
                let data = (!data.is_empty()).then_some(data.as_ref());
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::pi only appends through infallible buffer operations and unconditionally returns Ok(())")]
                output.pi(target, data).await?;
            }
            _ => {}
        }
        output.drain().await;
    }
    Ok(())
}

/// The nearest output ancestor's in-set in-scope bindings: the tail block of `anc_ns`, which starts
/// at `cur_anc`. Empty when the element has no in-set ancestor element.
fn nearest_output_ancestor(
    anc_ns: &[(Option<Atom>, Atom)],
    cur_anc: Option<usize>,
) -> &[(Option<Atom>, Atom)] {
    cur_anc.map_or(&[][..], |start| &anc_ns[start..])
}

/// Collect the in-set namespace bindings `(prefix, uri)` of `elem` (excluding the `xml` prefix)
/// into `out`, replacing its previous contents, and return the count of in-scope bindings visited.
fn in_set_ns_bindings_into(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    set: &PositionSet,
    out: &mut Vec<(Option<Atom>, Atom)>,
) -> u64 {
    out.clear();
    let mut visited = 0u64;
    elem.for_each_namespace_in_scope(|ns| {
        visited += 1;
        if !set.contains(ns.as_node().position()) {
            return;
        }
        iter::once(ns.raw_binding()).for_each(|(prefix, uri)| {
            if prefix == Some(Atom::XML) {
                return;
            }
            out.push((prefix, uri));
        });
    });
    visited
}

/// Replace `to_render` with an element's sorted namespace declarations `(prefix, uri)` for a subset.
/// Include bindings in `own` whose `(prefix, value)` is absent from `ancestor`, plus a structural `xmlns=""` undeclaration.
/// `own` contains the element's namespace bindings that belong to the set.
/// `ancestor` contains only the nearest output ancestor's bindings that belong to the set, not a cumulative output stack.
/// A binding appears again whenever an intervening output element drops it (see merlin-c14n-two-02/03).
/// The walk ([`write_subset_node`]) maintains both `own` and `ancestor`, so this function does not walk ancestors again for each element.
fn subset_ns_render_into(
    doc: &(impl Navigator + ?Sized),
    own: &[(Option<Atom>, Atom)],
    ancestor: &[(Option<Atom>, Atom)],
    with_undeclaration: bool,
    to_render: &mut Vec<(Option<Atom>, Atom)>,
) {
    to_render.clear();
    debug_assert!(
        ancestor.is_sorted(),
        "output ancestor blocks are published sorted"
    );
    let mut has_default = false;
    for &(prefix, uri) in own {
        if prefix.is_none() {
            has_default = true;
        }
        if ancestor.binary_search(&(prefix, uri)).is_err() {
            to_render.push((prefix, uri));
        }
    }
    // A default-namespace undeclaration (`xmlns=""`) is structural: emit it only into an in-set
    // element's start tag when the element has no in-set default but its nearest output ancestor
    // rendered a non-empty default (Canonical XML). Orphan (non-output) elements have no start tag.
    if with_undeclaration
        && !has_default
        && ancestor
            .iter()
            .any(|(p, u)| p.is_none() && *u != Atom::EMPTY)
    {
        to_render.push((None, Atom::EMPTY));
    }
    serializer::sort_namespaces(to_render, doc.interner());
}

/// Exclusive-mode orphan namespace declarations are selected namespace nodes whose owning element is absent from the output.
/// With no output element to visibly use a prefix, only nodes listed in `InclusiveNamespaces` render.
/// Emit them unchanged in canonical order, without removing duplicates from output ancestors.
/// See the namespace-node-only sets merlin-c14n-two-24/26.
fn subset_exclusive_orphan_ns(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    set: &PositionSet,
    opts: &CanonicalizationEngine,
    to_render: &mut Vec<(Option<Atom>, Atom)>,
) -> u64 {
    let doc = elem.as_node().document();
    to_render.clear();
    let mut visited = 0u64;
    elem.for_each_namespace_in_scope(|ns| {
        visited += 1;
        if !set.contains(ns.as_node().position()) {
            return;
        }
        iter::once(ns.raw_binding()).for_each(|(prefix, uri)| {
            if prefix == Some(Atom::XML) {
                return;
            }
            if opts.includes_prefix(prefix.map(|prefix| doc.interner().resolve(prefix))) {
                to_render.push((prefix, uri));
            }
        });
    });
    serializer::sort_namespaces(to_render, doc.interner());
    visited
}

/// Exclusive-mode namespace declarations for an element in the set.
/// Include its namespace nodes that belong to the node-set and are visibly used or listed in `InclusiveNamespaces`.
/// Omit nodes already output by an ancestor in the set, tracked in `rendered`.
/// Collect the unsorted result into
/// `scratch.ns_render`. Use `scratch.utilized` as working storage for visibly used prefixes.
fn subset_exclusive_ns_into(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    set: &PositionSet,
    opts: &CanonicalizationEngine,
    rendered: &NamespaceStack,
    scratch: &mut Scratch<'_>,
) -> u64 {
    let doc = elem.as_node().document();
    let utilized = &mut scratch.utilized;
    utilized.clear();
    visibly_utilized(elem, utilized);
    utilized.sort_unstable();
    // #[gamma::skip(iter.remove_dedup, tag = "equivalent", reason = "utilized is sorted and consulted only by binary_search; duplicate keys do not change membership")]
    utilized.dedup();
    let utilized = &*utilized;
    let inclusive_default = opts.inclusive_default;
    let to_render = &mut scratch.ns_render;
    to_render.clear();
    let mut default_in_set = false;
    let mut visited = 0u64;
    elem.for_each_namespace_in_scope(|ns| {
        visited += 1;
        if !set.contains(ns.as_node().position()) {
            return;
        }
        iter::once(ns.raw_binding()).for_each(|(prefix, uri)| {
            if prefix == Some(Atom::XML) {
                return;
            }
            if prefix.is_none() {
                default_in_set = true;
            }
            let inclusive =
                opts.includes_prefix(prefix.map(|prefix| doc.interner().resolve(prefix)));
            if !(utilized.binary_search(&prefix).is_ok() || inclusive) {
                return;
            }
            if should_render(prefix, uri, rendered) {
                to_render.push((prefix, uri));
            }
        });
    });
    // Emit `xmlns=""` when this element contributes no in-set default namespace node but an output
    // ancestor rendered a non-empty default — the default must be undeclared for this element (see
    // the alternating-parity default node-set merlin-c14n-two-26).
    if (utilized.binary_search(&None).is_ok() || inclusive_default)
        && !default_in_set
        && should_render(None, Atom::EMPTY, rendered)
    {
        to_render.push((None, Atom::EMPTY));
    }
    visited
}

#[cfg(all(test, feature = "readwrite-dom"))]
#[expect(
    clippy::unwrap_used,
    reason = "mutation regression helpers remain after their focused tests"
)]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::Cow;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use core::num::NonZeroUsize;

    fn atom(doc: &Document, value: &str) -> Atom {
        doc.interner().get(value).expect("fixture interned value")
    }

    #[test]
    fn selected_inherited_namespace_is_rendered_at_unselected_descendants() {
        let doc =
            Document::parse_str_internal("<outer><r xmlns:p='urn:p'><a/><b/></r></outer>").unwrap();
        let namespace = doc
            .document_element()
            .unwrap()
            .as_node()
            .first_child()
            .unwrap()
            .namespace_nodes()
            .find(|node| node.namespace_node_name() == Some("p"))
            .unwrap();
        let selected = PositionSet::resolve(&doc, [namespace.handle()]).unwrap();
        assert_eq!(
            subset_from_apex(
                doc.document_element().unwrap().as_node(),
                &selected,
                &CanonicalizationEngine::builder().build()
            ),
            " xmlns:p=\"urn:p\" xmlns:p=\"urn:p\" xmlns:p=\"urn:p\""
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn pruned_sibling_edges_emit_selected_nodes_exactly_once() {
        let doc = Document::parse_str_internal(
            "<r xmlns:p='urn:p'><a><p:x/></a><gap/><b><p:y/><?target data?></b><tail/></r>",
        )
        .unwrap();
        let selected = PositionSet::resolve(
            &doc,
            doc.root()
                .as_node()
                .descendants()
                .filter(|node| {
                    matches!(node.local_name(), Some("a" | "x" | "b" | "y"))
                        || node.kind() == NodeKind::ProcessingInstruction
                })
                .map(NodeRef::handle),
        )
        .unwrap();
        let options = CanonicalizationEngine::builder().build();
        let (actual, work) = crate::dom::campaign_work::observe(|| {
            subset_from_apex(
                doc.document_element().unwrap().as_node(),
                &selected,
                &options,
            )
        });
        assert_eq!(
            actual,
            "<a><p:x></p:x></a><b><p:y></p:y><?target data?></b>"
        );
        assert_eq!(
            work.get(&crate::dom::campaign_work::Work::CanonicalSubsetVisit),
            Some(&6)
        );
    }

    #[test]
    fn pruning_plans_preserve_exact_reachable_children_and_inherited_namespace_obligations() {
        let document = Document::parse_str_internal(
            "<r xmlns:p='urn:p'><unused/><branch><left/><target/><right/></branch></r>",
        )
        .unwrap();
        let root = document.document_element().unwrap().as_node();
        let branch = root.child_elements().nth(1).unwrap().as_node();
        let target = branch.child_elements().nth(1).unwrap().as_node();
        let selected = PositionSet::resolve(&document, [target.handle()]).unwrap();
        let prune = PruneIndex::build(&document, &selected, None).unwrap();
        for node in root.descendants_and_self() {
            let relevant = node == target || target.ancestors().any(|ancestor| ancestor == node);
            assert_eq!(prune.can_skip_subtree(node, false), !relevant);
            assert!(!prune.can_skip_subtree(node, true));
            let only = prune
                .descend(node, false)
                .expect("unselected namespace scope permits an indexed child range");
            let actual: Vec<_> = prune.children[only]
                .iter()
                .map(|&(_, child)| child as usize)
                .collect();
            let expected: Vec<_> = node
                .children()
                .filter(|child| {
                    *child == target || target.ancestors().any(|ancestor| ancestor == *child)
                })
                .map(NodeRef::position)
                .collect();
            assert_eq!(actual, expected);
            assert!(prune.descend(node, true).is_none());
        }
        let namespace = root
            .namespace_nodes()
            .find(|node| node.namespace_node_name() == Some("p"))
            .unwrap();
        let selected = PositionSet::resolve(&document, [namespace.handle()]).unwrap();
        let prune = PruneIndex::build(&document, &selected, None).unwrap();
        assert!(prune.inherits_selected_ns(target));
        assert!(prune.inherits_selected_ns(root));
        assert!(!prune.inherits_selected_ns(document.root().as_node()));
    }

    fn subset_from_apex(
        node: NodeRef<'_, Document>,
        selected: &PositionSet,
        options: &CanonicalizationEngine,
    ) -> String {
        let prune = PruneIndex::build(node.document(), selected, None).unwrap();
        let output = ChunkOutput::new(Vec::new(), (), options.output_chunk_size());
        let sink = output.clone();
        let future = Box::pin(async move {
            write_subset_node(
                node,
                selected,
                options,
                &prune,
                &mut NamespaceStack::new(),
                &sink,
                None,
            )
            .await?;
            Ok(())
        });
        let chunks: Vec<_> = Driver::new(future, output)
            .collect::<Result<_, _>>()
            .unwrap();
        String::from_utf8(chunks.concat()).unwrap()
    }

    #[test]
    fn inclusive_subset_apices_inherit_xml_attributes_while_exclusive_apices_do_not() {
        let document =
            Document::parse_str_internal("<ancestor xml:lang='fr'><inner/></ancestor>").unwrap();
        let inner = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let selected = PositionSet::resolve(&document, [inner.handle()]).unwrap();
        let inclusive = CanonicalizationEngine::builder().build();
        assert_eq!(
            subset_from_apex(inner, &selected, &inclusive),
            "<inner xml:lang=\"fr\"></inner>"
        );
        let exclusive = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        assert_eq!(
            subset_from_apex(inner, &selected, &exclusive),
            "<inner></inner>"
        );
    }

    #[test]
    fn subset_attribute_output_releases_owned_base_fixup_storage_after_emitting_it() {
        let base = format!("https://example.test/{}/", "a".repeat(65_536));
        let document = Document::parse_str_internal(format!(
            "<ancestor xml:base='{base}'><inner xml:base='next'/></ancestor>"
        ))
        .unwrap();
        let inner = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap();
        let inner_base = inner
            .attributes()
            .next()
            .expect("inner carries xml:base")
            .as_node()
            .handle();
        let selected =
            PositionSet::resolve(&document, [inner.handle().as_node(), inner_base]).unwrap();
        let mode = CanonicalizationMode::InclusiveXml11;
        let mut scope = XmlScope::of_ancestors(inner.as_node(), mode, Some(&selected));
        let mut attributes = Vec::new();
        let output = ChunkOutput::new(Vec::new(), (), NonZeroUsize::new(4096).unwrap());
        let sink = output.clone();
        let chunks: Vec<_> = {
            let future = Box::pin(async {
                write_subset_attributes(
                    inner,
                    &selected,
                    mode,
                    &mut scope,
                    &mut attributes,
                    &sink,
                    None,
                )
                .await?;
                Ok(())
            });
            Driver::new(future, output)
                .collect::<Result<_, _>>()
                .unwrap()
        };
        assert_eq!(
            String::from_utf8(chunks.concat()).unwrap(),
            format!(" xml:base=\"{base}next\"")
        );
        let retained: usize = attributes
            .iter()
            .filter_map(|attribute| match &attribute.value {
                Cow::Owned(value) => Some(value.len()),
                Cow::Borrowed(_) => None,
            })
            .sum();
        assert_eq!(
            retained, 0,
            "the reusable attribute buffer must not pin the large owned base join"
        );
    }

    #[test]
    fn empty_output_default_namespace_does_not_require_another_undeclaration() {
        let doc =
            Document::parse(crate::stream::adapters::StringEventReader::from_str("<r/>")).unwrap();
        let mut rendered = Vec::new();
        subset_ns_render_into(&doc, &[], &[(None, Atom::EMPTY)], true, &mut rendered);
        assert_eq!(rendered.as_slice(), &[]);
    }

    #[test]
    fn exclusive_utilized_prefixes_are_searched_independent_of_use_order() {
        let mut doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:a='urn:a' xmlns:z='urn:z'><z:e a:x='v'/></r>",
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let element = doc
            .root()
            .as_node()
            .descendants()
            .find(|n| n.local_name() == Some("e"))
            .unwrap()
            .as_element()
            .unwrap();
        let selected = PositionSet::resolve(
            &doc,
            doc.cursor_namespaces_in_scope(element.as_node().handle()),
        )
        .unwrap();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .build();
        let mut scratch = Scratch::default();
        subset_exclusive_ns_into(
            element,
            &selected,
            &options,
            &NamespaceStack::new(),
            &mut scratch,
        );
        assert_eq!(
            scratch
                .ns_render
                .iter()
                .copied()
                .collect::<alloc::collections::BTreeSet<_>>(),
            alloc::collections::BTreeSet::from([
                (Some(atom(&doc, "a")), atom(&doc, "urn:a")),
                (Some(atom(&doc, "z")), atom(&doc, "urn:z"))
            ])
        );
    }

    #[test]
    fn unselected_document_comments_do_not_emit_surrounding_newlines() {
        use crate::c14n::test_support::CollectCanonicalization as _;
        use alloc::collections::BTreeSet;
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!--before--><r/><!--after-->",
        ))
        .unwrap();
        let root = doc.document_element_handle().unwrap().as_node();
        let output = CanonicalizationEngine::builder()
            .comments(true)
            .build()
            .collect_subset(&doc, &BTreeSet::from([root]));
        assert_eq!(output, "<r></r>");
    }

    #[test]
    fn inclusive_subset_namespace_rendering_sorts_and_undeclares_exactly() {
        let doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns="urn:default" xmlns:z="urn:z" xmlns:a="urn:a"/>"#,
        ))
        .unwrap();
        let default = atom(&doc, "urn:default");
        let a = atom(&doc, "a");
        let a_uri = atom(&doc, "urn:a");
        let z = atom(&doc, "z");
        let z_uri = atom(&doc, "urn:z");

        let mut rendered = Vec::new();
        subset_ns_render_into(
            &doc,
            &[(Some(z), z_uri), (None, default), (Some(a), a_uri)],
            &[],
            false,
            &mut rendered,
        );
        assert_eq!(
            rendered,
            vec![(None, default), (Some(a), a_uri), (Some(z), z_uri)]
        );

        subset_ns_render_into(
            &doc,
            &[(Some(a), a_uri)],
            &[(None, default)],
            true,
            &mut rendered,
        );
        assert_eq!(rendered, vec![(None, Atom::EMPTY), (Some(a), a_uri)]);
    }

    #[test]
    fn exclusive_namespace_scratch_is_cleared_and_tracks_default_inclusion() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns="urn:outer" xmlns:p="urn:p"><p:e xmlns=""/></r>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let elem = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let p = atom(&doc, "p");
        let p_uri = atom(&doc, "urn:p");
        let all_ns = doc.cursor_namespaces_in_scope(elem);
        let set = PositionSet::resolve(&doc, all_ns.iter().copied()).unwrap();
        let opts = crate::c14n::CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(vec![String::from("#default"), String::from("p")])
            .build();
        let mut scratch = Scratch::default();

        subset_exclusive_ns_into(
            crate::dom::NodeRef::new(&doc, elem).as_element().unwrap(),
            &set,
            &opts,
            &NamespaceStack::new(),
            &mut scratch,
        );
        assert!(scratch.ns_render.contains(&(Some(p), p_uri)));

        // Removing the namespace nodes leaves no declaration to carry over from the prior call.
        let set = PositionSet::new(&doc);
        subset_exclusive_ns_into(
            crate::dom::NodeRef::new(&doc, elem).as_element().unwrap(),
            &set,
            &opts,
            &NamespaceStack::new(),
            &mut scratch,
        );
        assert_eq!((scratch.ns_render).len(), 0);
    }

    #[test]
    fn exclusive_orphan_namespaces_only_render_selected_inclusive_bindings_in_order() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:z="urn:z" xmlns:a="urn:a"><e/></r>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let elem = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let selected = PositionSet::resolve(
            &doc,
            doc.cursor_namespaces_in_scope(elem)
                .into_iter()
                .filter(|&ns| doc.namespace_node_name(ns) == Some("z")),
        )
        .unwrap();
        let opts = crate::c14n::CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(vec![String::from("z"), String::from("a")])
            .build();
        let mut rendered = Vec::new();

        subset_exclusive_orphan_ns(
            crate::dom::NodeRef::new(&doc, elem).as_element().unwrap(),
            &selected,
            &opts,
            &mut rendered,
        );

        assert_eq!(rendered, vec![(Some(atom(&doc, "z")), atom(&doc, "urn:z"))]);
    }

    #[test]
    fn exclusive_namespace_inclusion_accepts_one_matching_prefix_and_omits_xml() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:p="urn:p" xmlns:q="urn:q"><e/></r>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let elem = doc
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let selected = PositionSet::resolve(&doc, doc.cursor_namespaces_in_scope(elem)).unwrap();
        let opts = crate::c14n::CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(vec![String::from("not-present"), String::from("q")])
            .build();
        let mut scratch = Scratch::default();

        subset_exclusive_ns_into(
            crate::dom::NodeRef::new(&doc, elem).as_element().unwrap(),
            &selected,
            &opts,
            &NamespaceStack::new(),
            &mut scratch,
        );

        assert_eq!(
            scratch.ns_render,
            vec![(Some(atom(&doc, "q")), atom(&doc, "urn:q"))]
        );
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn subset_metered_budget_exhaustion_propagates_across_root_and_node_walk() {
        use alloc::string::ToString;
        use core::sync::atomic::{AtomicUsize, Ordering};

        let mut doc = Document::parse(StringEventReader::from_str(
            "<!--sel--><?unsel?><r xmlns:p='urn:p' a='1'><u/></r>",
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root_children: Vec<_> = doc.root().as_node().children().collect();
        let sel_comment = root_children[0].handle();
        let root_elem = doc.document_element().unwrap();
        let attr = root_elem.attributes().next().unwrap().as_node().handle();
        let child_u = root_elem.as_node().child_elements().next().unwrap();

        let mut selected = BTreeSet::new();
        selected.insert(sel_comment);
        selected.insert(root_elem.as_node().handle());
        selected.insert(attr);
        for ns in root_elem.as_node().namespace_nodes() {
            selected.insert(ns.handle());
        }
        for ns in child_u.as_node().namespace_nodes() {
            selected.insert(ns.handle());
        }

        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml10)
            .comments(true)
            .build();
        let mut completed = false;
        for budget in 0..=128usize {
            let remaining = AtomicUsize::new(budget);
            let driver =
                start_subset_metered(&doc, &selected, &options, Vec::new(), (), move |n| {
                    let steps = usize::try_from(n).unwrap_or(usize::MAX);
                    let prev = remaining.load(Ordering::Relaxed);
                    if steps > prev {
                        return Err(crate::Error::resource_limit(crate::Position::START)
                            .with_context("subset step budget exhausted"));
                    }
                    remaining.store(prev - steps, Ordering::Relaxed);
                    Ok(())
                });
            let outcome: Result<Vec<Vec<u8>>, CanonicalizerError> = driver.collect();
            match outcome {
                Ok(chunks) => {
                    let rendered = String::from_utf8(chunks.concat()).unwrap();
                    assert!(rendered.starts_with("<!--sel-->\n<r "));
                    completed = true;
                    break;
                }
                Err(error) => {
                    assert!(error.to_string().contains("budget"), "{error}");
                }
            }
        }
        assert!(completed, "small subset must fit within 128 metered steps");
    }

    #[test]
    fn charge_steps_skips_zero_step_work() {
        let reject = |_: u64| {
            Err(crate::Error::resource_limit(crate::Position::START)
                .with_context("zero steps must not invoke the charge callback"))
        };
        charge_steps(Some(&reject), 0).unwrap();
    }

    #[test]
    fn subset_from_apex_stops_xml_base_inheritance_at_selected_ancestor() {
        let doc = Document::parse_str_internal(
            r#"<r xml:base="http://example.test/root/"><mid xml:base="mid/"><inner/></mid></r>"#,
        )
        .unwrap();
        let root = doc.document_element().unwrap().as_node();
        let mid = root.child_elements().next().unwrap().as_node();
        let inner = mid.child_elements().next().unwrap().as_node();
        let selected = PositionSet::resolve(&doc, [root.handle(), inner.handle()]).unwrap();
        let options = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::InclusiveXml11)
            .build();
        assert_eq!(
            subset_from_apex(inner, &selected, &options),
            "<inner xml:base=\"mid/\"></inner>"
        );
    }

    #[test]
    fn exclusive_namespace_helpers_report_exact_visited_counts() {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:z="urn:z" xmlns:a="urn:a"><e/></r>"#,
        ))
        .unwrap();
        doc.materialize_namespace_nodes().unwrap();
        let root = doc.document_element().unwrap().as_node();
        let elem = root.child_elements().next().unwrap();
        let selected = PositionSet::resolve(
            &doc,
            doc.cursor_namespaces_in_scope(elem.as_node().handle()),
        )
        .unwrap();
        let opts = CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .inclusive_prefixes(vec![String::from("z")])
            .build();

        let mut rendered = Vec::new();
        let orphan_visited = subset_exclusive_orphan_ns(elem, &selected, &opts, &mut rendered);
        assert_eq!(orphan_visited, 3);
        assert_eq!(rendered, vec![(Some(atom(&doc, "z")), atom(&doc, "urn:z"))]);

        let mut scratch = Scratch::default();
        let selected_visited =
            subset_exclusive_ns_into(elem, &selected, &opts, &NamespaceStack::new(), &mut scratch);
        assert_eq!(selected_visited, 3);
        assert_eq!(
            scratch.ns_render,
            vec![(Some(atom(&doc, "z")), atom(&doc, "urn:z"))]
        );
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn subset_metered_charges_unselected_element_namespace_scans() {
        use core::sync::atomic::{AtomicU64, Ordering};

        let measure = |xml: &str, mode: CanonicalizationMode| -> u64 {
            let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
            doc.materialize_namespace_nodes().unwrap();
            let root = doc.document_element().unwrap();
            let child = root.as_node().child_elements().next().unwrap();
            let mut selected = BTreeSet::new();
            child.for_each_namespace_in_scope(|ns| {
                if ns.as_node().namespace_node_name() == Some("p") {
                    selected.insert(ns.as_node().handle());
                }
            });
            assert_eq!(selected.len(), 1);
            let options = CanonicalizationEngine::builder()
                .mode(mode)
                .inclusive_prefixes(vec![String::from("p")])
                .build();
            let total = AtomicU64::new(0);
            let driver = start_subset_metered(&doc, &selected, &options, Vec::new(), (), |steps| {
                assert!(steps > 0, "charge_steps must not debit zero");
                total.fetch_add(steps, Ordering::Relaxed);
                Ok(())
            });
            let chunks: Vec<_> = driver.collect::<Result<_, _>>().unwrap();
            assert_eq!(
                String::from_utf8(chunks.concat()).unwrap(),
                " xmlns:p=\"urn:p\""
            );
            total.load(Ordering::Relaxed)
        };

        for mode in [
            CanonicalizationMode::Exclusive,
            CanonicalizationMode::InclusiveXml10,
        ] {
            let one_ns = measure("<r xmlns:p='urn:p'><u/></r>", mode);
            let two_ns = measure("<r xmlns:p='urn:p' xmlns:q='urn:q'><u/></r>", mode);
            assert_eq!(two_ns - one_ns, 2, "mode={mode:?}");
        }
    }
}

/// Prepare the sorted namespace declarations for an element in the set.
/// Inclusive modes use the document-subset rule for the nearest output ancestor.
/// The caller supplies that ancestor's selected bindings without walking ancestors again.
/// Exclusive mode renders only visibly used bindings, or bindings listed in `InclusiveNamespaces`, that no selected ancestor already output.
/// In inclusive mode, leave the element's selected bindings in `scratch.subset_own`.
/// The caller publishes them as the next output-ancestor block.
fn prepare_subset_namespaces(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    set: &PositionSet,
    opts: &CanonicalizationEngine,
    rendered: &mut NamespaceStack,
    ancestor: &[(Option<Atom>, Atom)],
    scratch: &mut Scratch<'_>,
) -> u64 {
    let doc = elem.as_node().document();
    if opts.mode().is_exclusive() {
        // #[gamma::skip(call_result.default, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
        let visited = subset_exclusive_ns_into(elem, set, opts, rendered, scratch);
        rendered.extend_from_slice(&scratch.ns_render);
        serializer::sort_namespaces(&mut scratch.ns_render, doc.interner());
        visited
    } else {
        let visited = in_set_ns_bindings_into(elem, set, &mut scratch.subset_own);
        // Sorted because the caller publishes it as the output-ancestor block that descendants
        // binary-search in `subset_ns_render_into`.
        scratch.subset_own.sort_unstable();
        subset_ns_render_into(
            doc,
            &scratch.subset_own,
            ancestor,
            true,
            &mut scratch.ns_render,
        );
        visited
    }
}

async fn write_subset_attributes<'a, M: Copy>(
    elem: ElementRef<'a, impl Navigator + ?Sized>,
    set: &PositionSet,
    mode: CanonicalizationMode,
    xml_scope: &mut XmlScope<'a>,
    scratch: &mut Vec<AttrEntry<'a>>,
    output: &ChunkOutput<impl Buffer<M>, M>,
    charge: Option<WorkCharge<'_>>,
) -> Result<(), CanonicalizerError> {
    let doc = elem.as_node().document();
    let attrs = scratch;
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Scratch.attrs starts empty, and the same write_subset_attributes function unconditionally clears it at the end of every successful call")]
    attrs.clear();
    let mut visited = 0u64;
    for a in elem.attributes() {
        visited += 1;
        if set.contains(a.as_node().position()) {
            attrs.push(AttrEntry {
                ns: a.namespace_uri().unwrap_or(""),
                local: a.local_name(),
                prefix: a.raw_qname().prefix.map(|p| doc.interner().resolve(p)),
                value: a.as_node().string_value(),
            });
        }
    }
    charge_steps(charge, visited)?;
    // When this element's parent is not in the output (it is a subset apex), it inherits in-scope
    // `xml:*` attributes from its (non-output) ancestors (Canonical XML document-subset rule).
    // Exclusive canonicalization does not inherit `xml:*` attributes.
    let parent_in_set = elem
        .as_node()
        .parent()
        .is_some_and(|p| set.contains(p.position()));
    if
    // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Exclusive walks leave XmlScope empty and never request InclusiveXml11 base fixup, so inherit only visits own attributes and appends nothing in that mode.")]
    !parent_in_set && !mode.is_exclusive() {
        xml_scope.inherit(elem, mode, Some(set), attrs);
    }
    serializer::sort_attributes(attrs, AttrEntry::sort_key);
    for a in attrs.iter() {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::attribute delegates to quoted, whose pieces, write_from and literal paths can return only Ok")]
        output
            .attribute(a.prefix, a.local, a.value.as_ref())
            .await?;
    }
    attrs.clear();
    Ok(())
}
