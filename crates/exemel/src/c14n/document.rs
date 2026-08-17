//! Resumable navigator adapters for whole documents and subtrees with ancestor context.

use crate::dom::NodeSource;
use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::Atom;
use crate::NodeKind;
use crate::QName;
use crate::dom::{ElementRef, Navigator, NodeRef};

use crate::c14n::CanonicalizationEngine;
use crate::c14n::CanonicalizerError;
use crate::c14n::attr_entry::AttrEntry;
use crate::c14n::chunk_driver::Driver;
use crate::c14n::chunk_output::{Buffer, ChunkOutput};
use crate::c14n::namespace_scope::{
    NamespaceStack, in_scope_bindings, in_scope_bindings_all, local_bindings, nearest_binding,
    should_render, visibly_utilized,
};
use crate::c14n::scratch::{Scratch, walk_capacity};
use crate::c14n::serializer::{self, Escape};
use crate::c14n::unobserved::Unobserved;
use crate::c14n::walk_observer::WalkObserver;
use crate::c14n::xml_attrs::inherit_xml_attributes;

pub(super) fn start_document<
    'a,
    N: Navigator + ?Sized + 'a,
    B: Buffer<M> + Send + 'a,
    M: Copy + Send + Sync + 'a,
>(
    doc: &'a N,
    options: &CanonicalizationEngine,
    buffer: B,
    memory: M,
) -> Driver<'a, B, M> {
    start_subtree(
        NodeRef::from_position(doc, doc.storage_root()),
        options,
        buffer,
        memory,
    )
}

pub(super) fn start_subtree<
    'a,
    N: Navigator + ?Sized + 'a,
    B: Buffer<M> + Send + 'a,
    M: Copy + Send + Sync + 'a,
>(
    node: NodeRef<'a, N>,
    options: &CanonicalizationEngine,
    buffer: B,
    memory: M,
) -> Driver<'a, B, M> {
    start_observed_subtree(node, options, buffer, memory, Unobserved)
}

/// [`start_subtree`], reporting every visited node to `observer`.
pub(super) fn start_observed_subtree<
    'a,
    N: Navigator + ?Sized + 'a,
    B: Buffer<M> + Send + 'a,
    M: Copy + Send + Sync + 'a,
    O: WalkObserver<N> + Send + 'a,
>(
    node: NodeRef<'a, N>,
    options: &CanonicalizationEngine,
    buffer: B,
    memory: M,
    mut observer: O,
) -> Driver<'a, B, M> {
    let doc = node.document();
    let options = options.clone();
    let output = ChunkOutput::new(buffer, memory, options.output_chunk_size());
    let producer = output.clone();
    let future = Box::pin(async move {
        let mut rendered = NamespaceStack::new();
        match node.kind() {
            NodeKind::Document => {
                let root = root_element(node);
                let mut before_root = root.is_some();
                for child in node.children() {
                    if Some(child) == root {
                        before_root = false;
                    }
                    if matches!(
                        child.kind(),
                        NodeKind::Comment | NodeKind::ProcessingInstruction
                    ) {
                        write_root_markup(
                            child,
                            &options,
                            &mut rendered,
                            before_root,
                            &mut observer,
                            &producer,
                        )
                        .await?;
                    } else {
                        write_node(
                            child,
                            &options,
                            &mut rendered,
                            true,
                            &mut observer,
                            &producer,
                        )
                        .await?;
                    }
                }
                Ok(())
            }
            NodeKind::Comment | NodeKind::ProcessingInstruction
                if node.parent() == Some(NodeRef::from_position(doc, doc.storage_root())) =>
            {
                let before_root = root_element(NodeRef::from_position(doc, doc.storage_root()))
                    .is_some_and(|r| {
                        doc.storage_document_order(node.position(), r.position())
                            .is_lt()
                    });
                write_root_markup(
                    node,
                    &options,
                    &mut rendered,
                    before_root,
                    &mut observer,
                    &producer,
                )
                .await
            }
            _ => {
                write_node(
                    node,
                    &options,
                    &mut rendered,
                    true,
                    &mut observer,
                    &producer,
                )
                .await
            }
        }
    });
    Driver::new(future, output)
}

pub(super) fn root_element<N: Navigator + ?Sized>(node: NodeRef<'_, N>) -> Option<NodeRef<'_, N>> {
    node.children().find(|child| child.is_element())
}

async fn write_root_markup<N: Navigator + ?Sized, M: Copy>(
    node: NodeRef<'_, N>,
    opts: &CanonicalizationEngine,
    rendered: &mut NamespaceStack,
    before_root: bool,
    observer: &mut impl WalkObserver<N>,
    output: &ChunkOutput<impl Buffer<M>, M>,
) -> Result<(), CanonicalizerError> {
    if node.kind() == NodeKind::Comment && !opts.comments() {
        return observer.leaf(node);
    }
    if !before_root {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal unconditionally returns Ok after infallible buffer writes")]
        output.literal("\n").await?;
    }
    write_node(
        node, opts, rendered,
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "this helper is called only for comment or PI nodes; write_node reads is_apex only when opening elements")]
        false, observer, output,
    )
    .await?;
    if before_root {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal unconditionally returns Ok after infallible buffer writes")]
        output.literal("\n").await?;
    }
    Ok(())
}

/// A pending unit of work for the iterative subtree walk in [`write_node`].
enum C14nWork<K> {
    /// Emit the node at this position (and, if it is an element, schedule its children then its end tag).
    Open {
        node: u32,
        is_apex: bool,
        siblings: bool,
    },
    /// Emit a deferred element end tag and pop its namespace declarations.
    Close {
        name: QName,
        rendered_mark: usize,
        in_scope_mark: usize,
        observer_mark: K,
    },
}

#[expect(
    clippy::too_many_lines,
    reason = "the iterative subtree walk keeps node scheduling and namespace restoration together; narrowly scoped mutation annotations add formatting lines"
)]
async fn write_node<'a, N: Navigator + ?Sized, O: WalkObserver<N>, M: Copy>(
    node: NodeRef<'a, N>,
    opts: &CanonicalizationEngine,
    rendered: &mut NamespaceStack,
    is_apex: bool,
    observer: &mut O,
    output: &ChunkOutput<impl Buffer<M>, M>,
) -> Result<(), CanonicalizerError> {
    let doc = node.document();
    // Iterative pre-order walk with an explicit heap stack, so canonicalizing an arbitrarily deep
    // element tree cannot overflow the native call stack. Element end tags and their namespace
    // scope are deferred via `Close` frames placed beneath the element's children.
    let is_element = node.is_element();
    let mut stack = Vec::<C14nWork<O::Mark>>::with_capacity(
        // #[gamma::skip(iter.max_to_min, tag = "equivalent", reason = "the stack grows on push; initial allocation cannot change visit order or canonical bytes")]
        walk_capacity(is_element).max(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "the stack grows on push; initial allocation cannot change visit order or canonical bytes")]
            1,
        ),
    );
    stack.push(C14nWork::Open {
        node: node.compact_position(),
        is_apex,
        siblings: false,
    });
    // The in-scope namespace set, maintained incrementally down the walk exactly as `rendered` is:
    // each element pushes its own declarations and its `Close` frame truncates them. Recomputing
    // it per element costs O(sum of depths), making exclusive canonicalization superlinear in depth.
    let mut in_scope = NamespaceStack::new();
    // Only exclusive mode consults it; inclusive mode reads the apex's in-scope set once and uses
    // cheap local bindings below that, so it should not pay to maintain the stack.
    let track_in_scope = opts.mode().is_exclusive();
    // Reused across every element, so a start tag allocates nothing; contents never outlive the
    // element.
    let mut scratch = walk_scratch::<'a>(
        // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "walk_scratch uses this flag only to reserve growable vectors, which are cleared before use")]
        is_element,
        // #[gamma::skip(bool_expr.negate, tag = "equivalent", reason = "walk_scratch uses this flag only to reserve growable vectors; namespace tracking uses the unchanged track_in_scope variable")]
        track_in_scope,
    );
    while let Some(work) = stack.pop() {
        match work {
            C14nWork::Open {
                node,
                is_apex,
                siblings,
            } => {
                let node = NodeRef::from_position(doc, node as usize);
                if siblings && let Some(next) = node.next_sibling() {
                    stack.push(C14nWork::Open {
                        node: next.compact_position(),
                        is_apex: false,
                        siblings: true,
                    });
                }
                match node.kind() {
                    NodeKind::Element => {
                        let elem = node.as_element().expect("element frame");
                        let observer_mark = observer.open(elem)?;
                        let in_scope_mark = in_scope.len();
                        // The apex inherits declarations from ancestors outside the subtree, so its
                        // frame seeds the stack with the full in-scope set; deeper elements only add
                        // what they declare themselves.
                        if track_in_scope {
                            if is_apex {
                                in_scope.extend(in_scope_bindings_all(elem));
                            } else {
                                in_scope.extend(local_bindings(elem));
                            }
                        }
                        let (name, rendered_mark) =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "write_element_open propagates only ChunkOutput open, namespace, attribute and literal; all return only Ok")]
                        write_element_open::<_, O, _>(
                            elem,
                            opts,
                            rendered,
                            &in_scope,
                            is_apex,
                            &mut scratch,
                            output,
                        )
                        .await?;
                        stack.push(C14nWork::Close {
                            name,
                            rendered_mark,
                            in_scope_mark,
                            observer_mark,
                        });
                        if let Some(child) = node.first_child() {
                            stack.push(C14nWork::Open {
                                node: child.compact_position(),
                                is_apex: false,
                                siblings: true,
                            });
                        }
                    }
                    NodeKind::Text | NodeKind::CData => {
                        observer.leaf(node)?;
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::write dispatches to literal or write_from; neither has an Err return path")]
                        output.write(&node.string_value(), Escape::Text).await?;
                    }
                    NodeKind::Comment => {
                        observer.leaf(node)?;
                        if opts.comments() {
                            let value = node.string_value();
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::comment delegates to pieces, which returns only Ok")]
                            output.comment(value.as_ref()).await?;
                        }
                    }
                    NodeKind::ProcessingInstruction => {
                        observer.leaf(node)?;
                        let data = node.string_value();
                        let target = node.pi_target().unwrap_or("");
                        let data = (!data.is_empty()).then_some(data.as_ref());
                        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="ChunkOutput::pi delegates to pieces, whose buffer operations return only Ok.")]
                        output.pi(target, data).await?;
                    }
                    _ => observer.leaf(node)?,
                }
            }
            C14nWork::Close {
                name,
                rendered_mark,
                in_scope_mark,
                observer_mark,
            } => {
                observer.close(observer_mark);
                // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="write_close delegates to ChunkOutput::close, which returns only Ok.")]
                write_close::<_, O, _>(doc, name, output).await?;
                rendered.truncate(rendered_mark);
                in_scope.truncate(in_scope_mark);
            }
        }
        output.drain().await;
    }
    Ok(())
}

/// Scratch buffers for a walk from an element when `is_element` holds. Only the buffers that every
/// element fills start with room: many documents have no attributes or namespace declarations.
// #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag="equivalent", reason="The condition sizes empty scratch Vec reservations only; all scratch collections grow before use.")]
fn walk_scratch<'a>(is_element: bool, exclusive: bool) -> Scratch<'a> {
    let prefixes = walk_capacity(is_element && exclusive);
    Scratch {
        utilized: Vec::with_capacity(prefixes),
        candidates: Vec::with_capacity(prefixes),
        ..Scratch::default()
    }
}

/// Emit an element's end tag. `O` is the observer of the walk, which gets its own copy of this
/// step so that the walk can inline it.
#[expect(
    clippy::extra_unused_type_parameters,
    reason = "a copy for each observer keeps the step inlined into its walk"
)]
async fn write_close<N: Navigator + ?Sized, O, M: Copy>(
    doc: &N,
    name: QName,
    output: &ChunkOutput<impl Buffer<M>, M>,
) -> Result<(), CanonicalizerError> {
    let prefix = name.prefix.map(|p| doc.interner().resolve(p));
    let local = doc.interner().resolve(name.local);
    output.close(prefix, local).await
}

/// Emit an element's start tag with namespaces and attributes, and register its namespace declarations
/// in `rendered`. Return the rendered element name and the previous length of `rendered`.
/// After writing the children and end tag, truncate `rendered` to that length.
/// See the iterative driver in [`write_node`]. `O` is as for [`write_close`].
#[expect(
    clippy::extra_unused_type_parameters,
    reason = "a copy for each observer keeps the step inlined into its walk"
)]
async fn write_element_open<'a, N: Navigator + ?Sized, O, M: Copy>(
    elem: ElementRef<'a, N>,
    opts: &CanonicalizationEngine,
    rendered: &mut NamespaceStack,
    in_scope: &NamespaceStack,
    is_apex: bool,
    scratch: &mut Scratch<'a>,
    output: &ChunkOutput<impl Buffer<M>, M>,
) -> Result<(QName, usize), CanonicalizerError> {
    let doc = elem.as_node().document();
    let rendered_mark = rendered.len();
    let name = elem.raw_qname();
    let prefix = name.prefix.map(|p| doc.interner().resolve(p));
    let local = doc.interner().resolve(name.local);
    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::open delegates to pieces, which returns only Ok")]
    output.open(prefix, local).await?;

    namespaces_to_render(elem, opts, rendered, in_scope, is_apex, scratch);
    rendered.extend_from_slice(&scratch.ns_render);
    serializer::sort_namespaces(&mut scratch.ns_render, doc.interner());
    for (prefix, uri) in &scratch.ns_render {
        let prefix = prefix.map(|p| doc.interner().resolve(p));
        let uri = doc.interner().resolve(*uri);
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::namespace delegates to quoted, whose output operations return only Ok")]
        output.namespace(prefix, uri).await?;
    }

    // Attributes, sorted by (namespace uri, local name). In inclusive mode the apex
    // element of a subtree inherits in-scope `xml:*` attributes from ancestors.
    let attrs = &mut scratch.attrs;
    attrs.clear();
    attrs.extend(elem.attributes().map(|a| AttrEntry {
        ns: a.namespace_uri().unwrap_or(""),
        local: a.local_name(),
        prefix: a.raw_qname().prefix.map(|p| doc.interner().resolve(p)),
        value: a.as_node().string_value(),
    }));
    if is_apex && !opts.mode().is_exclusive() {
        inherit_xml_attributes(elem, opts.mode(), attrs);
    }
    serializer::sort_attributes(attrs, AttrEntry::sort_key);
    for a in attrs.iter() {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::attribute delegates to quoted, whose output operations return only Ok")]
        output
            .attribute(a.prefix, a.local, a.value.as_ref())
            .await?;
    }

    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "ChunkOutput::literal only appends, optionally awaits unit-returning split_pieces, and returns Ok")]
    output.literal(">").await?;
    Ok((name, rendered_mark))
}

/// Decide which namespace declarations this element must render.
fn namespaces_to_render(
    elem: ElementRef<'_, impl Navigator + ?Sized>,
    opts: &CanonicalizationEngine,
    rendered: &NamespaceStack,
    in_scope: &NamespaceStack,
    is_apex: bool,
    scratch: &mut Scratch<'_>,
) {
    let doc = elem.as_node().document();
    let to_render = &mut scratch.ns_render;
    to_render.clear();
    if opts.mode().is_exclusive() {
        let utilized = &mut scratch.utilized;
        utilized.clear();
        visibly_utilized(elem, utilized);
        let inclusive_default = opts.inclusive_default;
        // Only visibly utilized prefixes, plus any the caller listed as inclusive, can be
        // rendered — so resolve those against the in-scope stack rather than materializing and
        // filtering the whole set. `utilized` may name a prefix twice (element and attribute).
        let candidates = &mut scratch.candidates;
        candidates.clear();
        candidates.extend_from_slice(utilized);
        // Below the apex every element has an output parent. When this element declares nothing,
        // its in-scope set is its parent's, and the parent already rendered every listed binding.
        if
        // #[gamma::skip(logical.and_remove_left, logical.and_remove_right, logical.and_to_or, cond.always_true, tag = "equivalent", reason = "includes_prefix rejects every prefix for an empty list; below the apex without local declarations every listed binding is already rendered")]
        opts.has_inclusive_prefixes() && (is_apex || elem.namespaces().next().is_some()) {
            let mut include = |prefix: Option<Atom>| {
                if opts.includes_prefix(prefix.map(|prefix| doc.interner().resolve(prefix))) {
                    candidates.push(prefix);
                }
            };
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "below the apex inherited listed bindings have already been rendered; should_render rejects them when scanning the full scope")]
            is_apex {
                for &(prefix, _) in in_scope.iter() {
                    include(prefix);
                }
            } else {
                for (prefix, _) in local_bindings(elem) {
                    include(prefix);
                }
            }
        }
        // The declarations are sorted before output, so the candidate order is free.
        candidates.sort_unstable();
        candidates.dedup();
        for &prefix in candidates.iter() {
            // An empty default namespace is the absence of a binding, not one to render here;
            // the explicit `xmlns=""` case is handled below.
            let Some(uri) = nearest_binding(in_scope, prefix) else {
                continue;
            };
            if prefix.is_none() && uri == Atom::EMPTY {
                continue;
            }
            if should_render(prefix, uri, rendered) {
                to_render.push((prefix, uri));
            }
        }
        // Emit an explicit `xmlns=""` when the default namespace is empty here but an
        // ancestor rendered a non-empty one. If `#default` is in InclusiveNamespaces, this
        // applies even for prefixed elements.
        let default_absent = nearest_binding(in_scope, None).is_none_or(|uri| uri == Atom::EMPTY);
        if (utilized.contains(&None) || inclusive_default)
            && default_absent
            && should_render(None, Atom::EMPTY, rendered)
        {
            to_render.push((None, Atom::EMPTY));
        }
    } else {
        // Inclusive c14n renders every in-scope binding not already rendered by an
        // output ancestor. The subtree apex has no output ancestors, so it must render
        // the full in-scope set (inherited ancestor declarations), not just its own.
        let pending = |&(prefix, uri): &(Option<Atom>, Atom)| should_render(prefix, uri, rendered);
        if is_apex {
            to_render.extend(in_scope_bindings(elem).into_iter().filter(pending));
        } else {
            to_render.extend(local_bindings(elem).filter(pending));
        }
    }
    // The `xml` prefix is implicitly declared; canonical XML never renders `xmlns:xml`.
    to_render.retain(|(prefix, _)| *prefix != Some(Atom::XML));
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::borrow::Cow;
    use core::cmp::Ordering;
    use core::iter;

    #[test]
    fn exclusive_walk_scratch_accepts_a_typical_prefix_set_without_growing() {
        for element in [false, true] {
            for exclusive in [false, true] {
                let mut scratch = walk_scratch(element, exclusive);
                let count = walk_capacity(element && exclusive);
                let before = (scratch.utilized.capacity(), scratch.candidates.capacity());
                scratch.utilized.extend(iter::repeat_n(None, count));
                scratch.candidates.extend(iter::repeat_n(None, count));
                assert_eq!(
                    (scratch.utilized.capacity(), scratch.candidates.capacity()),
                    before
                );
            }
        }
    }

    struct MissingPiTarget<'a>(&'a Document);

    macro_rules! forward_storage {
        ($($local:ident => $storage:ident($($arg:ident: $argument:ty),*) -> $result:ty;)*) => {
            $(fn $local(&self, $($arg: $argument),*) -> $result {
                self.0.$storage($($arg),*)
            })*
        };
    }

    impl crate::dom::NodeStorage for MissingPiTarget<'_> {
        forward_storage! {
            local_len => storage_len() -> usize;
            local_resolve => storage_resolve(handle: crate::dom::NodeHandle) -> Result<usize, crate::dom::NodeAccessError>;
            local_handle => storage_handle(position: usize) -> crate::dom::NodeHandle;
            local_root => storage_root() -> usize;
            local_kind => storage_kind(c: usize) -> NodeKind;
            local_parent => storage_parent(c: usize) -> Option<usize>;
            local_first_child => storage_first_child(c: usize) -> Option<usize>;
            local_next_sibling => storage_next_sibling(c: usize) -> Option<usize>;
            local_prev_sibling => storage_prev_sibling(c: usize) -> Option<usize>;
            local_first_attribute => storage_first_attribute(c: usize) -> Option<usize>;
            local_next_attribute => storage_next_attribute(c: usize) -> Option<usize>;
            local_first_namespace => storage_first_namespace(c: usize) -> Option<usize>;
            local_next_namespace => storage_next_namespace(c: usize) -> Option<usize>;
            local_same_node => storage_same_node(a: usize, b: usize) -> bool;
            local_document_order => storage_document_order(a: usize, b: usize) -> Ordering;
            local_expanded_name => storage_expanded_name(c: usize) -> Option<crate::ExpandedName>;
            local_qname => storage_qname(c: usize) -> Option<crate::QName>;
            local_string_value => storage_string_value(c: usize) -> Cow<'_, str>;
            local_namespace_node_name => storage_namespace_node_name(c: usize) -> Option<&str>;
            local_namespace_binding => storage_namespace_binding(c: usize) -> Option<(Option<crate::Atom>, crate::Atom)>;
        }
        fn local_interner(&self) -> &crate::Interner {
            self.0.interner()
        }
        fn local_pi_target(&self, _c: usize) -> Option<&str> {
            None
        }
    }

    #[test]
    fn missing_provider_pi_targets_never_turn_into_an_invented_instruction_name() {
        use crate::c14n::test_support::CollectCanonicalization as _;
        let document = Document::parse_str_internal("<r><?target data?></r>").expect("fixture");
        let source = MissingPiTarget(&document);
        assert_eq!(
            CanonicalizationEngine::builder()
                .build()
                .collect_document(&source),
            "<r><? data?></r>"
        );
        let mut bytes = Vec::new();
        for chunk in CanonicalizationEngine::builder()
            .build()
            .canonicalize_subset(
                &source,
                (0..source.storage_len()).map(|position| source.storage_handle(position)),
                crate::c14n::test_memory(),
            )
        {
            chunk
                .expect("subset output")
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, b"<r><? data?></r>");
    }

    struct Reject(NodeKind);

    impl<N: Navigator + ?Sized> WalkObserver<N> for Reject {
        type Mark = ();

        fn open(&mut self, _: ElementRef<'_, N>) -> Result<(), CanonicalizerError> {
            if self.0 == NodeKind::Element {
                Err(CanonicalizerError::invalid_event("walk observer sentinel"))
            } else {
                Ok(())
            }
        }

        fn close(&mut self, (): ()) {}

        fn leaf(&mut self, node: NodeRef<'_, N>) -> Result<(), CanonicalizerError> {
            if self.0 == node.kind() {
                Err(CanonicalizerError::invalid_event("walk observer sentinel"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn canonical_walk_preserves_observer_errors_at_root_and_nested_markup() {
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder().comments(comments).build();
            for (xml, rejected) in [
                ("<?before data?><r/>", NodeKind::ProcessingInstruction),
                ("<!--before--><r/>", NodeKind::Comment),
                ("<r>text<!--inside--><?pi data?></r>", NodeKind::Comment),
                (
                    "<r>text<!--inside--><?pi data?></r>",
                    NodeKind::ProcessingInstruction,
                ),
                ("<r/>", NodeKind::Element),
            ] {
                let document =
                    Document::parse(StringEventReader::from_str(xml)).expect("valid XML");
                let error = start_observed_subtree(
                    document.root().as_node(),
                    &options,
                    Vec::<u8>::new(),
                    (),
                    Reject(rejected),
                )
                .collect::<Result<Vec<_>, _>>()
                .expect_err("observer failure must propagate");
                assert_eq!(
                    error.invalid_event_message(),
                    Some("walk observer sentinel"),
                    "{xml}, comments={comments}",
                );
            }
        }
    }

    #[test]
    fn observing_a_nonrendered_doctype_still_propagates_the_observer_error() {
        let document = Document::parse_str_internal("<!DOCTYPE r><r/>").expect("document");
        let doctype = document
            .root()
            .as_node()
            .children()
            .find(|node| node.kind() == NodeKind::DocumentType)
            .expect("doctype");
        let error = start_observed_subtree(
            doctype,
            &CanonicalizationEngine::builder().build(),
            Vec::<u8>::new(),
            (),
            Reject(NodeKind::DocumentType),
        )
        .collect::<Result<Vec<_>, _>>()
        .expect_err("the observer must see even nonrendered leaves");
        assert_eq!(
            error.invalid_event_message(),
            Some("walk observer sentinel")
        );
    }
}
