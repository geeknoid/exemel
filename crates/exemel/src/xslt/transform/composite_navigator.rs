#[cfg(test)]
use crate::dom::LegacyNavigator;
use crate::dom::{Document, NamespaceAxisView, Navigator, NodeHandle, NodeSource};
use crate::xslt::doc_transformer::NavigatorSource;
use crate::xslt::result::RtfOp;
use crate::xslt::rtf_replay::fragment_document;
use crate::{Atom, Declaration, Error, ExpandedName, Interner, NodeKind, Position, QName, Result};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::iter;
use core::result;

/// Borrowed primary tree plus an independent, mutable arena for secondary documents and RTFs.
///
/// Source handles retain their indices. Auxiliary handles occupy the disjoint range beginning at
/// `offset`. The navigator translates the auxiliary arena's own handles at this boundary.
/// The auxiliary root is private: only appended document roots and fragment hosts enter `XPath` node sets.
pub(in crate::xslt) struct CompositeNavigator<'a, S: Navigator + ?Sized> {
    source: Source<'a, S>,
    namespace_view: Option<NamespaceAxisView<'a, S>>,
    auxiliary: Document,
    identity: NodeHandle,
    offset: usize,
    auxiliary_handles: Vec<NodeHandle>,
    nodes: Vec<AuxiliaryNode>,
    interner: Interner,
    source_atoms: Vec<Atom>,
    auxiliary_atoms: Vec<Atom>,
    /// One bit per primary storage position, set for whitespace hidden by strip-space rules.
    /// Empty until the first node is hidden.
    stripped: Vec<u64>,
    auxiliary_scopes: BTreeMap<usize, Vec<usize>>,
    namespace_axis: bool,
    node_limit: usize,
    #[cfg(test)]
    rebuild_atoms: bool,
    #[cfg(test)]
    translated_atoms: usize,
}

struct Source<'a, S: Navigator + ?Sized>(NavigatorSource<'a, S>);

impl<S: Navigator + ?Sized> Source<'_, S> {
    fn nav(&self) -> &dyn Navigator {
        &self.0
    }
}

enum AuxiliaryNode {
    Arena(NodeHandle),
    Namespace(SyntheticNamespace),
}

impl AuxiliaryNode {
    /// The node's handle in the auxiliary arena, or `None` for a synthetic namespace node.
    const fn arena(&self) -> Option<NodeHandle> {
        match self {
            Self::Arena(handle) => Some(*handle),
            Self::Namespace(_) => None,
        }
    }
}

/// The composite index of the first auxiliary node after a primary view of `primary_len` nodes.
/// Composite indices, including the auxiliary root at this offset, must stay below `u32::MAX`.
fn auxiliary_offset(primary_len: usize) -> Result<u32> {
    u32::try_from(primary_len)
        .ok()
        .filter(|&offset| offset < u32::MAX)
        .ok_or_else(|| Error::capacity_exceeded(Position::START))
}

struct SyntheticNamespace {
    parent: NodeHandle,
    prefix: Option<Atom>,
    uri: Atom,
}

impl<'a, S: Navigator + ?Sized> CompositeNavigator<'a, S> {
    pub(in crate::xslt) fn new(source: &'a S, namespace_axis: bool) -> Result<Self> {
        Self::build(
            Source(NavigatorSource(source)),
            namespace_axis.then(|| NamespaceAxisView::from_document(source)),
            namespace_axis,
        )
    }

    fn build(
        source: Source<'a, S>,
        namespace_view: Option<Result<NamespaceAxisView<'a, S>>>,
        namespace_axis: bool,
    ) -> Result<Self> {
        let namespace_view = namespace_view.transpose()?;
        let source_view: &dyn Navigator = namespace_view
            .as_ref()
            .map_or_else(|| source.nav(), |view| view);

        let mut interner = Interner::new();
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A fresh default-limit interner contains only builtins already present in every valid source interner. Deduplicated merging reproduces the source's existing bounded name set, never a larger union; allocation exhaustion does not return this Result error.")]
        let source_atoms = interner.merge_atoms(source_view.interner())?;
        let auxiliary = Document::new()?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "A new auxiliary Document contributes only the same builtin names already merged into this fresh default-limit interner. No new name/byte capacity can be exceeded and allocation exhaustion does not return this Result error.")]
        let auxiliary_atoms = interner.merge_atoms(auxiliary.interner())?;
        let auxiliary_root = auxiliary.root_handle().as_node();
        let root_index = auxiliary_offset(source_view.storage_len())?;
        let offset = root_index as usize;
        let identity = NodeHandle::fresh_owner()?;
        let root = identity.with_index(root_index);
        let workspace = Self {
            source,
            namespace_view,
            auxiliary,
            identity,
            offset,
            auxiliary_handles: vec![root],
            nodes: vec![AuxiliaryNode::Arena(auxiliary_root)],
            interner,
            source_atoms,
            auxiliary_atoms,
            stripped: Vec::new(),
            auxiliary_scopes: BTreeMap::new(),
            namespace_axis,
            node_limit: u32::MAX as usize,
            #[cfg(test)]
            rebuild_atoms: false,
            #[cfg(test)]
            translated_atoms: 0,
        };
        workspace.check_capacity(0)?;
        Ok(workspace)
    }

    fn primary(&self) -> &dyn Navigator {
        self.namespace_view
            .as_ref()
            .map_or_else(|| self.source.nav(), |view| view)
    }

    pub(super) fn has_native_names(&self) -> bool {
        self.source.0.0.storage_has_checked_names()
    }

    fn primary_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        match &self.namespace_view {
            Some(view) => view.storage_resolve(handle),
            None => self.source.0.storage_resolve(handle),
        }
    }

    fn is_primary(&self, node: NodeHandle) -> bool {
        if node.same_provenance(self.identity) {
            assert!(
                node.index() >= self.offset && node.index() - self.offset < self.nodes.len(),
                "NodeHandle is outside this composite navigator"
            );
            false
        } else {
            self.primary_resolve(node).expect("primary source identity");
            true
        }
    }

    fn auxiliary_id(&self, node: NodeHandle) -> NodeHandle {
        assert!(
            !self.is_primary(node),
            "auxiliary arena lookup requires an auxiliary node, not a primary source node"
        );
        self.nodes[node.index() - self.offset]
            .arena()
            .expect("auxiliary_id callers handle synthetic namespace nodes first")
    }

    fn combined_id(&self, node: NodeHandle) -> NodeHandle {
        assert!(
            self.auxiliary.contains_handle(node),
            "foreign auxiliary handle"
        );
        self.auxiliary_handles[node.index()]
    }

    fn atom(&self, source: bool, atom: Atom) -> Atom {
        if source {
            self.source_atoms[atom.index() as usize]
        } else {
            self.auxiliary_atoms[atom.index() as usize]
        }
    }

    fn update_auxiliary_atoms(&mut self) -> Result<()> {
        #[cfg(test)]
        if self.rebuild_atoms {
            #[cfg(test)]
            self.record_translations(self.auxiliary.interner().len());
            self.auxiliary_atoms = self.interner.merge_atoms(self.auxiliary.interner())?;
            return Ok(());
        }
        // Auxiliary appends never replace or reorder existing interner indices.
        #[cfg(test)]
        self.record_translations(self.auxiliary.interner().len() - self.auxiliary_atoms.len());
        self.interner
            .extend_atom_translations(self.auxiliary.interner(), &mut self.auxiliary_atoms)
    }

    #[cfg(test)]
    fn record_translations(&mut self, count: usize) {
        self.translated_atoms += count;
    }

    #[cfg(test)]
    fn reference_atom_mapping(setting: Option<&str>) -> bool {
        setting.is_some_and(|value| value == "1")
    }

    #[cfg(test)]
    pub(in crate::xslt) fn set_rebuild_atoms(&mut self, rebuild: bool) {
        self.rebuild_atoms = rebuild;
    }

    fn sync_auxiliary_handles(&mut self) {
        for index in self.auxiliary_handles.len()..self.auxiliary.arena_len() {
            let id = self.identity.with_index(
                u32::try_from(self.offset + self.nodes.len())
                    .expect("composite node capacity checked"),
            );
            let arena_id = self
                .auxiliary
                .root_handle()
                .as_node()
                .with_index(u32::try_from(index).expect("auxiliary arena node capacity"));
            self.auxiliary_handles.push(id);
            self.nodes.push(AuxiliaryNode::Arena(arena_id));
        }
    }

    fn check_capacity(&self, additional: usize) -> Result<()> {
        let last = self
            .offset
            .checked_add(self.nodes.len())
            .and_then(|n| n.checked_add(additional))
            .ok_or_else(|| Error::capacity_exceeded(Position::START))?;
        if last >= self.node_limit {
            return Err(Error::capacity_exceeded(Position::START));
        }
        Ok(())
    }

    fn build_auxiliary_scopes(&mut self, root: NodeHandle) -> Result<()> {
        if !self.namespace_axis {
            return Ok(());
        }
        let mut pending = vec![crate::dom::NodeRef::new(&self.auxiliary, root)];
        while let Some(node) = pending.pop() {
            pending.extend(node.children());
            let Some(element) = node.as_element() else {
                continue;
            };
            let mut nodes = Vec::new();
            for namespace in element.namespaces_in_scope() {
                let (prefix, uri) = namespace
                    .as_node()
                    .raw_namespace_binding()
                    .expect("namespaces_in_scope yields namespace nodes");
                self.check_capacity(1)?;
                let index = u32::try_from(self.offset + self.nodes.len())
                    .expect("check_capacity keeps composite indices below u32::MAX");
                let id = self.identity.with_index(index);
                let parent = self.combined_id(node.handle());
                let prefix = prefix.map(|prefix| self.atom(false, prefix));
                let uri = self.atom(false, uri);
                self.nodes
                    .push(AuxiliaryNode::Namespace(SyntheticNamespace {
                        parent,
                        prefix,
                        uri,
                    }));
                nodes.push(id.index());
            }
            self.auxiliary_scopes
                .insert(self.combined_id(node.handle()).index(), nodes);
        }
        Ok(())
    }

    fn auxiliary_rank(&self, node: usize) -> (u8, usize) {
        let Some(parent) = self.storage_parent(node) else {
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The default (u8, usize) tuple is exactly the returned (0, 0).")]
            return (0, 0);
        };
        if let Some(index) = self
            .auxiliary_scopes
            .get(&parent)
            .and_then(|nodes| nodes.iter().position(|&candidate| candidate == node))
        {
            return (0, index);
        }
        let (category, mut current) = match self.storage_kind(node) {
            NodeKind::Namespace => (0, self.storage_first_namespace(parent)),
            NodeKind::Attribute => (1, self.storage_first_attribute(parent)),
            _ => (2, self.storage_first_child(parent)),
        };
        let mut index = 0;
        while let Some(candidate) = current {
            if candidate == node {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Continuing at the matching candidate skips the cursor advance and repeats the same candidate forever.")]
                break;
            }
            index += 1;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The auxiliary-node cursor must advance through the sibling chain.")]
            current = match category {
                0 => self.storage_next_namespace(candidate),
                1 => self.storage_next_attribute(candidate),
                _ => self.storage_next_sibling(candidate),
            };
        }
        (category, index)
    }

    fn auxiliary_order(&self, a: usize, b: usize) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        let chain = |mut node| {
            #[cfg(all(test, feature = "std"))]
            crate::xslt::helpers::campaign_probe::record("auxiliary-order-chain", node);
            let mut nodes = vec![node];
            while let Some(parent) = self.storage_parent(node) {
                nodes.push(parent);
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The ancestor walk must advance to its parent.")]
                node = parent;
            }
            nodes.reverse();
            nodes
        };
        let a_chain = chain(a);
        let b_chain = chain(b);
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "auxiliary_order has already constructed both full ancestry chains before this check. If their roots differ, both detached roots have no parent, so auxiliary_rank(root)=(0,0). Omitting the early root comparison reaches the first loop iteration, which compares ((0,0),a_root) to ((0,0),b_root), exactly their index comparison. Equal-root behavior is unchanged; only one bounded tuple comparison is added, without allocation or metered work.")]
        a_chain[0] != b_chain[0] {
            return a_chain[0].cmp(&b_chain[0]);
        }
        for (&left, &right) in a_chain.iter().zip(&b_chain) {
            if left != right {
                return (self.auxiliary_rank(left), left).cmp(&(self.auxiliary_rank(right), right));
            }
        }
        a_chain.len().cmp(&b_chain.len())
    }

    /// Add a secondary document without copying or mutating the primary tree.
    pub(in crate::xslt) fn append_document(&mut self, doc: &Document) -> Result<NodeHandle> {
        let mut count = doc.arena_len();
        if self.namespace_axis {
            for node in doc.root().as_node().descendants() {
                if let Some(element) = node.as_element() {
                    // A saturated count fails check_capacity below with the same error.
                    count = count.saturating_add(element.namespaces_in_scope().count());
                }
            }
        }
        self.check_capacity(count)?;
        self.interner.check_merge_capacity(doc.interner())?;
        let root = self
            .auxiliary
            .append_document(doc)
            .map(crate::dom::DocumentHandle::as_node)?;
        self.sync_auxiliary_handles();
        // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="check_merge_capacity above admits every atom of doc into the unchanged combined interner. Detached append imports exactly those atoms into the auxiliary interner, whose older prefix was already translated; updating either the incremental or full mapping therefore cannot return a capacity error.")]
        self.update_auxiliary_atoms()?;
        self.build_auxiliary_scopes(root)?;
        Ok(self.combined_id(root))
    }

    /// Replay a result-tree fragment into detached auxiliary nodes, never under the source root.
    #[cfg(test)]
    pub(in crate::xslt) fn append_fragment(&mut self, ops: &[RtfOp]) -> Result<NodeHandle> {
        self.append_fragment_with_limit(ops, usize::MAX)
    }

    pub(super) fn append_fragment_with_limit(
        &mut self,
        ops: &[RtfOp],
        limit: usize,
    ) -> Result<NodeHandle> {
        let fragment = fragment_document(Document::new()?, ops, limit)?;
        let root = self.append_document(&fragment)?;
        let host = crate::dom::NodeRef::new(self, root)
            .first_child()
            .map(crate::dom::NodeRef::handle)
            .expect("the fragment document's first child is its host element");
        let original = self.auxiliary_id(host);
        self.auxiliary.detach(original);
        Ok(host)
    }

    /// Mark source whitespace removed by stylesheet strip-space rules.
    pub(in crate::xslt) fn hide_source_text(&mut self, node: NodeHandle) {
        assert!(
            self.is_primary(node)
                && matches!(
                    crate::dom::NodeRef::new(self.primary(), node).kind(),
                    NodeKind::Text | NodeKind::CData
                ),
            "whitespace stripping must only hide character-data nodes from the primary source"
        );
        let position = self.primary_resolve(node).expect("primary source identity");
        if self.stripped.is_empty() {
            self.stripped = vec![0; self.offset.div_ceil(64)];
        }
        self.stripped[position / 64] |= 1 << (position % 64);
    }

    /// The primary source's root, navigated without the composite's visibility mask.
    pub(in crate::xslt) fn primary_root(&self) -> crate::dom::NodeRef<'_, dyn Navigator + '_> {
        self.primary().root()
    }

    fn is_stripped(&self, position: usize) -> bool {
        self.stripped
            .get(position / 64)
            .is_some_and(|word| word & (1 << (position % 64)) != 0)
    }

    fn visible_position(&self, mut node: Option<usize>, forward: bool) -> Option<usize> {
        while let Some(current) = node {
            if !self.is_stripped(current) {
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The first visible sibling ends the stripping scan.")]
                break;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The stripping scan must advance to another sibling.")]
            node = if forward {
                self.primary().storage_next_sibling(current)
            } else {
                // #[gamma::skip(expr.increment, tag = "timeout", reason = "Following the wrong sibling index can introduce traversal cycles.")]
                self.primary().storage_prev_sibling(current)
            };
        }
        node
    }

    fn synthetic_position(&self, position: usize) -> Option<&SyntheticNamespace> {
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "synthetic_position returns None early for position < offset. At the sole added equality boundary position==offset, nodes[0] is the auxiliary Document root, initialized once as AuxiliaryNode::Arena and never removed/replaced by appends. Its original match also returns None. Only one fixed enum inspection is omitted; there are no allocations, errors, charges, or callback effects.")]
        position < self.offset {
            return None;
        }
        match &self.nodes[position - self.offset] {
            AuxiliaryNode::Namespace(namespace) => Some(namespace),
            AuxiliaryNode::Arena(_) => None,
        }
    }

    // #[gamma::skip(fn_value.one, tag = "timeout", reason = "Mapping every auxiliary node to one arena position introduces traversal cycles.")]
    fn auxiliary_position(&self, position: usize) -> usize {
        self.nodes[position - self.offset]
            .arena()
            .expect("callers pass only positions of arena nodes")
            .index()
    }

    fn translated_position(&self, position: usize) -> usize {
        self.auxiliary_handles[position].index()
    }
}

impl<S: Navigator + ?Sized> crate::dom::NodeStorage for CompositeNavigator<'_, S> {
    fn local_len(&self) -> usize {
        self.offset + self.nodes.len()
    }
    fn local_resolve(
        &self,
        handle: NodeHandle,
    ) -> result::Result<usize, crate::dom::NodeAccessError> {
        if handle.same_provenance(self.identity) {
            let position = handle.index();
            if position >= self.offset && position < self.storage_len() {
                Ok(position)
            } else {
                Err(crate::dom::NodeAccessError::InvalidHandle)
            }
        } else {
            // The primary view is immutable, and its length is the auxiliary offset.
            self.primary_resolve(handle).inspect(|&position| {
                debug_assert!(position < self.offset, "primary position past the offset");
            })
        }
    }

    fn local_validate_handles(
        &self,
        handles: &[NodeHandle],
    ) -> result::Result<(), crate::dom::NodeAccessError> {
        let composite = |handle: &NodeHandle| handle.same_provenance(self.identity);
        for run in handles.chunk_by(|a, b| composite(a) == composite(b)) {
            if
            // #[gamma::skip(iter.first_to_last, tag = "equivalent", reason = "local_validate_handles first uses chunk_by to partition handles by equality of the composite-provenance predicate. Every handle in each nonempty run therefore has the same predicate value, so run.first().is_some_and(composite) and run.last().is_some_and(composite) are exactly equal. The same validation path, errors, charges, and run length are retained.")]
            run.first().is_some_and(composite) {
                run.iter()
                    .try_for_each(|&handle| self.local_resolve(handle).map(drop))?;
            } else {
                // The primary is shared and immutable, and `offset` is its length, so every
                // position it resolves is already below `offset`.
                #[cfg(all(test, feature = "std"))]
                crate::xslt::helpers::campaign_probe::record("primary-batch-validation", run.len());
                self.primary().storage_validate_handles(run)?;
            }
        }
        Ok(())
    }
    // Appends never remove a node, and the borrowed primary cannot change while this exists.
    // #[gamma::skip(fn_value.none, option.some_to_none, tag = "equivalent", reason = "None disables only lookup_validated's successful-source memoization. Every lookup then performs the same Value::validate_source before cloning/borrowing the unchanged binding; validation has no materialization/work charge or host callback and rejects the same foreign handles.")]
    fn local_validation_stamp(&self) -> Option<NodeHandle> {
        Some(self.identity)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.storage_len(),
            "composite position outside source"
        );
        if position < self.offset {
            self.primary().storage_handle(position)
        } else {
            self.identity
                .with_index(u32::try_from(position).expect("composite node capacity"))
        }
    }

    fn local_root(&self) -> usize {
        self.primary().storage_root()
    }

    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        if self.synthetic_position(node).is_some() {
            None
        } else if node < self.offset {
            self.primary().storage_entity_origin(node)
        } else {
            self.auxiliary
                .storage_entity_origin(self.auxiliary_position(node))
        }
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.primary().base_uri()
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.primary().declaration()
    }

    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.primary().storage_doctype_info(c)
        } else {
            self.auxiliary
                .storage_doctype_info(self.auxiliary_position(c))
        }
    }

    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.primary().is_unparsed_entity(name)
    }

    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.primary().unparsed_entity_uri(name)
    }

    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        self.source.nav().for_each_unparsed_entity(visit);
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        self.source
            .nav()
            .raw_for_each_declared_id_attribute(&mut |name| {
                visit(ExpandedName::new(
                    name.namespace.map(|atom| self.atom(true, atom)),
                    self.atom(true, name.local),
                ));
            });
    }

    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        self.source
            .nav()
            .storage_for_each_scoped_id_attribute(&mut |element, attribute| {
                visit(self.atom(true, element), self.atom(true, attribute));
            });
    }

    fn local_kind(&self, c: usize) -> NodeKind {
        if self.synthetic_position(c).is_some() {
            NodeKind::Namespace
        } else if c < self.offset {
            self.primary().storage_kind(c)
        } else {
            self.auxiliary.storage_kind(self.auxiliary_position(c))
        }
    }

    fn local_parent(&self, c: usize) -> Option<usize> {
        if let Some(namespace) = self.synthetic_position(c) {
            Some(namespace.parent.index())
        } else if c < self.offset {
            self.primary().storage_parent(c)
        } else {
            self.auxiliary
                .storage_parent(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_first_child(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.visible_position(self.primary().storage_first_child(c), true)
        } else {
            self.auxiliary
                .storage_first_child(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "A forward sibling scan must not turn backward while skipping stripped nodes.")]
            self.visible_position(self.primary().storage_next_sibling(c), true)
        } else {
            self.auxiliary
                .storage_next_sibling(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.visible_position(self.primary().storage_prev_sibling(c), false)
        } else {
            self.auxiliary
                .storage_prev_sibling(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.primary().storage_first_attribute(c)
        } else {
            self.auxiliary
                .storage_first_attribute(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.primary().storage_next_attribute(c)
        } else {
            self.auxiliary
                .storage_next_attribute(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.primary().storage_first_namespace(c)
        } else {
            self.auxiliary
                .storage_first_namespace(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        if self.synthetic_position(c).is_some() {
            None
        } else if c < self.offset {
            self.primary().storage_next_namespace(c)
        } else {
            self.auxiliary
                .storage_next_namespace(self.auxiliary_position(c))
                .map(|position| self.translated_position(position))
        }
    }

    fn local_namespace_axis_nodes(&self, c: usize) -> Option<crate::dom::SourceNodes<'_>> {
        if c < self.offset {
            self.primary().storage_namespace_axis_nodes(c)
        } else {
            self.auxiliary_scopes
                .get(&c)
                .map(|nodes| crate::dom::SourceNodes::from_positions(nodes))
        }
    }

    #[cfg(test)]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }

    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        if handles
            .iter()
            .any(|handle| handle.same_provenance(self.identity))
        {
            return false;
        }
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("primary-order-delegation", handles.len());
        self.primary().storage_sort_document_order(handles)
    }

    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        match ((a < self.offset), (b < self.offset)) {
            (true, true) => self.primary().storage_document_order(a, b),
            (false, false)
                // #[gamma::skip(match_guard.always_true, tag = "equivalent", reason = "For two ordinary auxiliary nodes, ancestry and namespace/attribute/child ranks reproduce the auxiliary document's canonical order; the custom comparator only extends that same order with synthetic namespaces.")]
                if self.synthetic_position(a).is_some() || self.synthetic_position(b).is_some() =>
            {
                self.auxiliary_order(a, b)
            }
            (false, false) => self
                .auxiliary
                .storage_document_order(self.auxiliary_position(a), self.auxiliary_position(b)),
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
        }
    }

    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        if self.synthetic_position(c).is_some() {
            return None;
        }
        let source = c < self.offset;
        let name = if source {
            self.primary().storage_expanded_name(c)
        } else {
            self.auxiliary
                .storage_expanded_name(self.auxiliary_position(c))
        }?;
        Some(ExpandedName::new(
            name.namespace.map(|atom| self.atom(source, atom)),
            self.atom(source, name.local),
        ))
    }

    fn local_qname(&self, c: usize) -> Option<QName> {
        if self.synthetic_position(c).is_some() {
            return None;
        }
        let source = c < self.offset;
        let name = if source {
            self.primary().storage_qname(c)
        } else {
            self.auxiliary.storage_qname(self.auxiliary_position(c))
        }?;
        Some(QName {
            prefix: name.prefix.map(|atom| self.atom(source, atom)),
            local: self.atom(source, name.local),
        })
    }

    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        if let Some(namespace) = self.synthetic_position(c) {
            return Cow::Borrowed(self.interner.resolve(namespace.uri));
        }
        if c >= self.offset {
            return NodeSource::storage_string_value(&self.auxiliary, self.auxiliary_position(c));
        }
        if self.stripped.is_empty()
            || !matches!(self.storage_kind(c), NodeKind::Document | NodeKind::Element)
        {
            return self.primary().storage_string_value(c);
        }
        #[cfg(all(test, feature = "std"))]
        crate::xslt::helpers::campaign_probe::record("stripped-string-traversal", c);
        let mut text = String::new();
        let children = |node| {
            iter::successors(self.storage_first_child(node), |&child| {
                self.storage_next_sibling(child)
            })
        };
        let mut pending: Vec<usize> = children(c).collect();
        pending.reverse();
        while let Some(child) = pending.pop() {
            match self.storage_kind(child) {
                NodeKind::Text | NodeKind::CData => {
                    text.push_str(&self.primary().storage_string_value(child));
                }
                NodeKind::Element | NodeKind::Document => {
                    let mut next: Vec<usize> = children(child).collect();
                    next.reverse();
                    pending.extend(next);
                }
                _ => {}
            }
        }
        Cow::Owned(text)
    }

    fn local_interner(&self) -> &Interner {
        &self.interner
    }

    fn local_pi_target(&self, c: usize) -> Option<&str> {
        if self.synthetic_position(c).is_some() {
            return None;
        }
        if c < self.offset {
            self.primary().storage_pi_target(c)
        } else {
            self.auxiliary.storage_pi_target(self.auxiliary_position(c))
        }
    }

    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        if let Some(namespace) = self.synthetic_position(c) {
            return namespace.prefix.map(|prefix| self.interner.resolve(prefix));
        }
        if c < self.offset {
            self.primary().storage_namespace_node_name(c)
        } else {
            self.auxiliary
                .storage_namespace_node_name(self.auxiliary_position(c))
        }
    }

    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        if let Some(namespace) = self.synthetic_position(c) {
            return Some((namespace.prefix, namespace.uri));
        }
        let source = c < self.offset;
        let (prefix, uri) = if source {
            self.primary().storage_namespace_binding(c)
        } else {
            self.auxiliary
                .storage_namespace_binding(self.auxiliary_position(c))
        }?;
        Some((
            prefix.map(|atom| self.atom(source, atom)),
            self.atom(source, uri),
        ))
    }

    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.primary().storage_element_by_id(id)
    }

    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let context = self
            .synthetic_position(context)
            .map_or(context, |namespace| namespace.parent.index());
        if context < self.offset {
            self.primary().storage_element_by_id_in(context, id)
        } else {
            self.auxiliary
                .storage_element_by_id_in(self.auxiliary_position(context), id)
                .map(|position| self.translated_position(position))
        }
    }

    fn local_has_element_name_index(&self) -> bool {
        // XPath's indexed walk requires an index for every document in the arena.
        self.nodes.len() == 1 && self.primary().has_element_name_index()
    }

    #[cfg(any(test, feature = "xpath"))]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<crate::dom::SourceNodes<'_>> {
        if c >= self.offset {
            return None;
        }
        let Some(name) = self.primary().interner().get(self.interner.resolve(name)) else {
            return Some(crate::dom::SourceNodes::from_positions(&[]));
        };
        self.primary()
            .storage_descendant_elements_named(c, name, include_self)
    }
}

#[cfg(test)]
mod capacity_tests {
    #![expect(
        clippy::unwrap_used,
        reason = "valid navigation fixtures and expected capacity errors"
    )]

    use super::*;
    use crate::dom::{LegacyNavigatorExt, NodeRef, NodeStorage};
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    #[cfg(feature = "std")]
    use alloc::vec;
    #[cfg(feature = "std")]
    use std::panic;

    #[test]
    fn dec10_late_auxiliary_namespaces_keep_their_document_id_domain() {
        let primary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<primary xml:id='shared'/>",
        ))
        .unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<secondary xmlns:p='urn:p' xmlns:q='urn:q' xml:id='shared' a='1' b='2'/>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&primary, true).unwrap();
        let root = nav.append_document(&added).unwrap();
        let element = NodeRef::new(&nav, root).first_child().unwrap();
        let position = element.position();
        let namespaces: Vec<_> = nav
            .storage_namespace_axis_nodes(position)
            .unwrap()
            .collect();
        assert!(namespaces.len() >= 3);
        for &namespace in &namespaces {
            assert_eq!(
                nav.storage_element_by_id_in(namespace, "shared"),
                Some(position)
            );
            assert_eq!(nav.storage_next_namespace(namespace), None);
        }
        let attrs: Vec<_> = element
            .as_element()
            .unwrap()
            .attributes()
            .map(|attribute| attribute.as_node().position())
            .collect();
        assert!(attrs.len() >= 3);
        for pair in attrs.windows(2) {
            assert_eq!(nav.storage_document_order(pair[0], pair[1]), Ordering::Less);
        }
        let namespace = nav.storage_handle(namespaces[0]);
        let attribute = nav.storage_handle(attrs[0]);
        assert_eq!(
            nav.storage_document_order(namespaces[0], attrs[0]),
            Ordering::Less,
        );
        assert_eq!(
            nav.storage_document_order(attrs[0], namespaces[0]),
            Ordering::Greater,
        );
        assert_eq!(
            nav.cursor_in_document_order([attribute, namespace, element.handle()]),
            [element.handle(), namespace, attribute],
        );
    }

    #[test]
    fn dec10_appending_a_document_propagates_both_storage_and_atom_admission_failures() {
        let primary = Document::new().unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<unmapped-element unmapped-attribute='value'/>",
        ))
        .unwrap();
        let mut storage = CompositeNavigator::new(&primary, false).unwrap();
        storage
            .auxiliary
            .limit_campaign_nodes(storage.auxiliary.arena_len());
        assert_eq!(
            storage.append_document(&added).unwrap_err().category(),
            Error::capacity_exceeded(Position::START).category(),
        );
        let mut atoms = CompositeNavigator::new(&primary, false).unwrap();
        atoms
            .interner
            .set_capacity_limits(atoms.interner.len(), atoms.interner.stored_bytes());
        assert_eq!(
            atoms.append_document(&added).unwrap_err().category(),
            Error::capacity_exceeded(Position::START).category(),
        );
    }

    #[test]
    fn dec10_auxiliary_document_and_fragment_orders_preserve_all_three_domains() {
        let primary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<primary/>",
        ))
        .unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<added xmlns:p='urn:p' id='a'/>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&primary, true).unwrap();
        let second = nav.append_document(&added).unwrap();
        let fragment = nav
            .append_fragment(&[
                RtfOp::Start {
                    name: "fragment".into(),
                    attrs: Vec::new(),
                },
                RtfOp::Text("payload".into()),
                RtfOp::End,
            ])
            .unwrap();
        let second_element = NodeRef::new(&nav, second).first_child().unwrap().handle();
        let fragment_element = NodeRef::new(&nav, fragment).first_child().unwrap().handle();
        let primary_element = primary.document_element().unwrap().as_node().handle();
        assert_eq!(
            nav.cursor_in_document_order([fragment_element, second_element, primary_element]),
            [primary_element, second_element, fragment_element],
        );
        assert_eq!(nav.string_value(fragment), "payload");
        assert_eq!(
            NodeRef::new(&nav, second_element).local_name(),
            Some("added")
        );
        assert!(
            NodeRef::new(&nav, second_element)
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .any(|namespace| namespace.prefix() == Some("p") && namespace.uri() == "urn:p")
        );
        nav.auxiliary
            .limit_campaign_nodes(nav.auxiliary.arena_len());
        assert_eq!(
            nav.append_fragment(&[RtfOp::Text("another fragment".into())])
                .unwrap_err()
                .category(),
            Error::capacity_exceeded(Position::START).category()
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_composite_creation_and_fragment_mints_propagate_exhaustion() {
        let source = Document::new().unwrap();
        for allowed in [0, 1] {
            crate::dom::DocTag::with_identity_budget(allowed, || {
                assert_eq!(
                    CompositeNavigator::new(&source, false)
                        .err()
                        .unwrap()
                        .category(),
                    crate::ErrorCategory::ResourceLimit,
                );
            });
        }
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        crate::dom::DocTag::with_identity_exhausted(|| {
            assert_eq!(
                nav.append_fragment(&[]).unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
        });
    }

    #[test]
    fn interrupted_campaign_auxiliary_appends_publish_only_valid_nodes_and_requested_namespaces() {
        let source = Document::new().unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<item/>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        nav.append_document(&added).unwrap();
        for position in nav.offset..nav.storage_len() {
            let handle = nav.storage_handle(position);
            assert_eq!(nav.storage_resolve(handle).unwrap(), position);
            let _kind = nav.storage_kind(position);
        }
        assert!(nav.auxiliary_scopes.is_empty());
    }

    #[test]
    fn interrupted_campaign_auxiliary_namespace_preflight_preserves_boundary_and_atomicity() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<item/>",
        ))
        .unwrap();
        let namespaces = added
            .document_element()
            .unwrap()
            .namespaces_in_scope()
            .count();
        let appended = added.arena_len() + namespaces;
        let primary = Document::new().unwrap();
        let mut roomy = CompositeNavigator::new(&primary, true).unwrap();
        let previous = roomy.nodes.len();
        roomy.append_document(&added).unwrap();
        let actual_growth = roomy.nodes.len() - previous;
        // Copying may materialize additional namespace nodes beyond the preflight estimate.
        let success_gap = appended.max(actual_growth) + 2;
        for gap in [appended + 1, success_gap] {
            let source = ProbeNavigator {
                document: Document::new().unwrap(),
                storage_len: Some(u32::MAX as usize - gap),
                element_first: false,
                stop_before_names: false,
            };
            // The empty primary has no namespace nodes; avoid materializing its sparse extent.
            let mut nav =
                CompositeNavigator::build(Source(NavigatorSource(&source)), None, true).unwrap();
            let previous = nav.auxiliary.arena_len();
            let result = nav.append_document(&added);
            if gap == appended + 1 {
                result.unwrap_err();
                assert_eq!(nav.auxiliary.arena_len(), previous);
            } else {
                let root = result.unwrap();
                let element = NodeRef::new(&nav, root).first_child().unwrap();
                assert!(
                    element
                        .as_element()
                        .unwrap()
                        .namespaces_in_scope()
                        .any(|binding| {
                            binding
                                .as_node()
                                .raw_namespace_binding()
                                .is_some_and(|(prefix, _)| {
                                    prefix.is_some_and(|atom| nav.interner.resolve(atom) == "xml")
                                })
                        })
                );
            }
        }
    }

    #[test]
    fn interrupted_campaign_namespace_copy_can_exhaust_capacity_after_successful_preflight() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<item/>",
        ))
        .unwrap();
        let namespaces = added
            .document_element()
            .unwrap()
            .namespaces_in_scope()
            .count();
        let projected = added.arena_len() + namespaces;
        let primary = Document::new().unwrap();
        let mut roomy = CompositeNavigator::new(&primary, true).unwrap();
        let initial = roomy.nodes.len();
        roomy.append_document(&added).unwrap();
        let growth = roomy.nodes.len() - initial;
        assert!(growth > projected);

        let source = ProbeNavigator {
            document: Document::new().unwrap(),
            storage_len: Some(u32::MAX as usize - growth - 1),
            element_first: false,
            stop_before_names: false,
        };
        let mut nav =
            CompositeNavigator::build(Source(NavigatorSource(&source)), None, true).unwrap();
        nav.check_capacity(projected).unwrap();
        let before = nav.auxiliary.arena_len();
        let error = nav.append_document(&added).unwrap_err();
        assert_eq!(
            error.category(),
            Error::capacity_exceeded(Position::START).category()
        );
        assert!(nav.auxiliary.arena_len() > before);
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_composite_preserves_bulk_delegation_and_no_strip_shortcuts() {
        use crate::xslt::helpers::campaign_probe::measure;
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><i>text</i></r>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let primary = source.root_handle().as_node();
        let auxiliary = nav.append_document(&Document::new().unwrap()).unwrap();
        let (result, batches) = measure("primary-batch-validation", || {
            nav.local_validate_handles(&[primary, primary, auxiliary])
        });
        result.unwrap();
        assert_eq!(batches, [2]);
        for handles in [vec![auxiliary, primary], vec![auxiliary, auxiliary]] {
            let mut handles = handles;
            let (sorted, delegations) = measure("primary-order-delegation", || {
                nav.local_sort_document_order(&mut handles)
            });
            assert!(!sorted);
            assert_eq!(delegations, [] as [usize; 0]);
        }
        let (value, traversals) = measure("stripped-string-traversal", || {
            nav.local_string_value(source.storage_root())
        });
        assert_eq!(value, "text");
        assert_eq!(traversals, [] as [usize; 0]);
        let position = nav.storage_resolve(auxiliary).unwrap();
        let (order, chains) = measure("auxiliary-order-chain", || {
            nav.auxiliary_order(position, position)
        });
        assert_eq!(order, Ordering::Equal);
        assert_eq!(chains, [] as [usize; 0]);
    }

    #[test]
    fn interrupted_campaign_primary_name_indexes_honor_self_inclusion_and_missing_capabilities() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><r/></r>",
        ))
        .unwrap();
        let nav = CompositeNavigator::new(&source, false).unwrap();
        let root = source.document_element().unwrap().as_node();
        let atom = nav.interner.get("r").unwrap();
        assert_eq!(
            nav.local_descendant_elements_named(root.position(), atom, true)
                .unwrap()
                .collect::<Vec<_>>(),
            [root.position(), root.first_child().unwrap().position()],
        );
        let source = ProbeNavigator {
            document: source,
            storage_len: None,
            element_first: false,
            stop_before_names: false,
        };
        assert!(
            !CompositeNavigator::new(&source, false)
                .unwrap()
                .local_has_element_name_index()
        );
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn interrupted_campaign_reference_atom_campaign_performs_the_requested_full_rebuilds() {
        let source = Document::new().unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        nav.update_auxiliary_atoms().unwrap();
        nav.update_auxiliary_atoms().unwrap();
        assert_eq!(nav.translated_atoms, 0);
    }

    #[test]
    fn interrupted_campaign_virtual_source_extents_preserve_the_last_admissible_root() {
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;
        let mut source = ProbeNavigator {
            document: Document::new().unwrap(),
            storage_len: Some(u32::MAX as usize - 2),
            element_first: false,
            stop_before_names: false,
        };
        let nav = CompositeNavigator::new(&source, false).unwrap();
        assert_eq!(nav.offset, u32::MAX as usize - 2);
        assert_eq!(nav.storage_len(), u32::MAX as usize - 1);
        drop(nav);
        for size in [u32::MAX as usize - 1, u32::MAX as usize, usize::MAX] {
            source.storage_len = Some(size);
            let error = CompositeNavigator::new(&source, false).err().unwrap();
            assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        }
    }

    #[test]
    fn interrupted_campaign_auxiliary_root_is_valid_at_the_exact_primary_boundary() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<source xmlns:p='urn:p'><p:item/></source>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let position = nav.offset;
        let handle = nav.identity.with_index(u32::try_from(position).unwrap());
        assert_eq!(nav.storage_len(), nav.primary().storage_len() + 1);
        nav.sync_auxiliary_handles();
        assert_eq!(nav.storage_handle(position), handle);
        assert_eq!(nav.storage_resolve(handle), Ok(position));
        assert_eq!(nav.storage_kind(position), NodeKind::Document);
        assert_eq!(nav.storage_parent(position), None);
        assert_eq!(nav.storage_first_child(position), None);
        assert_eq!(nav.storage_next_sibling(position), None);
        assert_eq!(nav.storage_prev_sibling(position), None);
        assert_eq!(nav.storage_first_attribute(position), None);
        assert_eq!(nav.storage_next_attribute(position), None);
        assert_eq!(nav.storage_first_namespace(position), Some(position + 1));
        assert_eq!(nav.storage_next_namespace(position), None);
        assert!(nav.storage_namespace_axis_nodes(position).is_none());
        assert_eq!(nav.storage_entity_origin(position), None);
        assert_eq!(nav.storage_doctype_info(position), None);
        assert_eq!(nav.storage_expanded_name(position), None);
        assert_eq!(nav.storage_qname(position), None);
        assert_eq!(nav.storage_pi_target(position), None);
        assert_eq!(nav.storage_namespace_node_name(position), None);
        assert_eq!(nav.storage_namespace_binding(position), None);
        assert_eq!(nav.storage_string_value(position), "");
        assert_eq!(nav.storage_element_by_id_in(position, "missing"), None);
        assert_eq!(
            nav.storage_document_order(position, nav.storage_root()),
            Ordering::Greater
        );
        let name = nav.interner().get("item").unwrap();
        assert!(
            nav.storage_descendant_elements_named(position, name, true)
                .is_none()
        );
        let invalid = nav
            .identity
            .with_index(u32::try_from(nav.storage_len()).unwrap());
        assert_eq!(
            nav.storage_validate_handles(&[source.root_handle().as_node(), handle, invalid]),
            Err(crate::dom::NodeAccessError::InvalidHandle)
        );
    }

    #[test]
    fn interrupted_campaign_stripped_bits_remain_distinct_across_word_boundaries() {
        let xml = format!("<r>{}</r>", "<i/> ".repeat(100));
        let source =
            Document::parse(crate::stream::adapters::StringEventReader::from_str(&xml)).unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let whitespace: Vec<_> = source
            .document_element()
            .unwrap()
            .as_node()
            .children()
            .filter(|node| node.kind() == NodeKind::Text)
            .map(NodeRef::handle)
            .collect();
        let hidden: Vec<_> = whitespace
            .iter()
            .enumerate()
            .filter(|(index, _)| index % 3 == 0)
            .map(|(_, &node)| node)
            .collect();
        for &node in &hidden {
            nav.hide_source_text(node);
        }
        assert!(nav.offset > 128);
        assert_eq!(nav.stripped.len(), nav.offset.div_ceil(64));
        for position in 0..nav.offset {
            let expected = hidden
                .iter()
                .any(|&node| nav.primary_resolve(node).unwrap() == position);
            assert_eq!(nav.is_stripped(position), expected, "position {position}");
        }
        let visible: Vec<_> = nav
            .cursor_children(source.document_element_handle().unwrap().as_node())
            .filter(|&node| nav.kind(node) == NodeKind::Text)
            .collect();
        assert_eq!(visible.len(), whitespace.len() - hidden.len());
        for node in visible {
            assert!(!hidden.contains(&node));
        }
    }

    #[test]
    fn interrupted_campaign_auxiliary_ranks_keep_every_namespace_and_attribute_position() {
        let source = Document::new().unwrap();
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q' a='A' b='B'><x/><y/></r>",
        ))
        .unwrap();
        for namespace_axis in [false, true] {
            let mut nav = CompositeNavigator::new(&source, namespace_axis).unwrap();
            let first = nav.append_document(&document).unwrap();
            let second = nav.append_document(&document).unwrap();
            assert_eq!(
                nav.auxiliary_order(
                    nav.storage_resolve(first).unwrap(),
                    nav.storage_resolve(second).unwrap()
                ),
                Ordering::Less
            );
            let element = NodeRef::new(&nav, first)
                .child_elements()
                .next()
                .unwrap()
                .as_node();
            if namespace_axis {
                for (index, namespace) in element
                    .as_element()
                    .unwrap()
                    .namespaces_in_scope()
                    .enumerate()
                {
                    assert_eq!(
                        nav.auxiliary_rank(namespace.as_node().position()),
                        (0, index)
                    );
                }
            }
            for (category, nodes) in [
                (0, element.namespace_nodes().collect::<Vec<_>>()),
                (1, element.attribute_nodes().collect::<Vec<_>>()),
                (2, element.children().collect::<Vec<_>>()),
            ] {
                assert!(nodes.len() >= 2);
                for (index, node) in nodes.iter().enumerate() {
                    assert_eq!(nav.auxiliary_rank(node.position()), (category, index));
                }
            }
        }
    }

    #[test]
    fn interrupted_campaign_nested_stripped_string_value_preserves_child_order() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r> <a>A<b>B</b>C<d>D</d></a>E<z>Z</z> </r>",
        ))
        .unwrap();
        let root = source.document_element().unwrap().as_node();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        nav.hide_source_text(root.first_child().unwrap().handle());
        nav.hide_source_text(root.children().last().unwrap().handle());
        assert_eq!(nav.string_value(root.handle()), "ABCDEZ");
    }

    #[test]
    fn interrupted_campaign_atom_rebuild_mode_counts_all_translations_and_preserves_errors() {
        let source = Document::new().unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        nav.set_rebuild_atoms(true);
        let atoms = nav.auxiliary.interner().len();
        assert!(atoms > 0);
        nav.update_auxiliary_atoms().unwrap();
        assert_eq!(nav.translated_atoms, atoms);
        for rebuild in [false, true] {
            nav.set_rebuild_atoms(rebuild);
            nav.auxiliary
                .create_element_handle("new-unmapped-name")
                .unwrap();
            nav.interner
                .set_capacity_limits(nav.interner.len(), nav.interner.stored_bytes());
            assert_eq!(
                nav.update_auxiliary_atoms().unwrap_err().category(),
                Error::capacity_exceeded(Position::START).category()
            );
        }
    }

    #[test]
    fn atom_mapping_configuration_selects_the_real_incremental_or_rebuild_algorithm() {
        let source = Document::new().unwrap();
        for (setting, rebuild) in [
            (None, false),
            (Some(""), false),
            (Some("xyzzy"), false),
            (Some("1"), true),
        ] {
            let mut nav = CompositeNavigator::new(&source, false).unwrap();
            nav.set_rebuild_atoms(CompositeNavigator::<Document>::reference_atom_mapping(
                setting,
            ));
            let before = nav.translated_atoms;
            let retained_atoms = nav.auxiliary.interner().len();
            nav.update_auxiliary_atoms().unwrap();
            assert_eq!(
                nav.translated_atoms - before,
                if rebuild { retained_atoms } else { 0 }
            );
            let root = nav
                .append_fragment(&[RtfOp::Text("payload".into())])
                .unwrap();
            assert_eq!(nav.string_value(root), "payload");
        }
    }

    #[test]
    fn auxiliary_admission_counts_only_the_namespace_nodes_it_will_retain() {
        let source = Document::new().unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><p:child/></r>",
        ))
        .unwrap();
        let mut compact = CompositeNavigator::new(&source, false).unwrap();
        compact.node_limit = compact.offset + compact.nodes.len() + added.arena_len() + 1;
        let root = compact.append_document(&added).unwrap();
        assert_eq!(
            NodeRef::new(&compact, root)
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "r"
        );
        let mut expanded = CompositeNavigator::new(&source, true).unwrap();
        expanded.node_limit = expanded.offset + expanded.nodes.len() + added.arena_len() + 1;
        assert_eq!(
            expanded.append_document(&added).unwrap_err().category(),
            crate::ErrorCategory::ResourceLimit
        );
        assert_eq!(expanded.auxiliary_scopes.len(), 0);
    }

    #[cfg(feature = "std")]
    #[test]
    fn interrupted_campaign_primary_classification_rejects_a_foreign_source_identity() {
        let source = Document::new().unwrap();
        let foreign = Document::new().unwrap();
        let nav = CompositeNavigator::new(&source, false).unwrap();
        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
            nav.is_primary(foreign.root_handle().as_node())
        }));
        result.expect_err("foreign source identity");
    }

    #[test]
    fn stopped_campaign_auxiliary_order_preserves_attribute_namespace_and_boundary_positions() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<source/>",
        ))
        .expect("source XML");
        let secondary = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q' xmlns:s='urn:s' a='1' b='2' c='3'><child/></r>",
        ))
        .expect("auxiliary XML");
        for namespace_axis in [false, true] {
            let mut nav = CompositeNavigator::new(&source, namespace_axis)
                .expect("construct composite navigator");
            let root = nav
                .append_document(&secondary)
                .expect("append auxiliary document");
            assert_eq!(nav.storage_document_order(0, nav.offset), Ordering::Less);
            assert_eq!(nav.storage_document_order(nav.offset, 0), Ordering::Greater);
            let element = NodeRef::new(&nav, root)
                .child_elements()
                .next()
                .expect("auxiliary root element")
                .as_node();
            let attributes: Vec<_> = element.attribute_nodes().collect();
            let namespaces: Vec<_> = element.namespace_nodes().collect();
            for adjacent in attributes.windows(2).chain(namespaces.windows(2)) {
                let a = adjacent[0].position();
                let b = adjacent[1].position();
                assert_eq!(nav.storage_document_order(a, b), Ordering::Less);
                assert_eq!(nav.storage_document_order(b, a), Ordering::Greater);
                assert_eq!(nav.auxiliary_order(a, b), Ordering::Less);
            }
            let child = element.children().next().expect("auxiliary child");
            for node in namespaces.iter().chain(attributes.iter()) {
                assert_eq!(
                    nav.storage_document_order(node.position(), child.position()),
                    Ordering::Less
                );
            }
            if namespace_axis {
                assert!(namespaces.len() >= 3);
                assert_eq!(nav.auxiliary_rank(namespaces[1].position()), (0, 1));
                assert_eq!(
                    nav.storage_document_order(namespaces[1].position(), namespaces[0].position()),
                    Ordering::Greater
                );
            }
        }
    }

    #[test]
    fn composite_handles_outside_the_auxiliary_range_and_capacity_overflow_are_rejected() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).expect("source");
        let nav = CompositeNavigator::new(&source, false).expect("navigator");
        for index in [0, crate::dom::NodeStorage::local_len(&nav)] {
            let handle = nav
                .identity
                .with_index(u32::try_from(index).expect("small index"));
            assert!(matches!(
                crate::dom::NodeStorage::local_resolve(&nav, handle),
                Err(crate::dom::NodeAccessError::InvalidHandle)
            ));
        }
        assert_eq!(
            nav.check_capacity(usize::MAX)
                .expect_err("overflow")
                .category(),
            Error::capacity_exceeded(Position::START).category()
        );
    }

    #[test]
    fn name_capacity_failure_does_not_commit_auxiliary_nodes() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).expect("source");
        let secondary =
            Document::parse(StringEventReader::from_str("<secondary/>")).expect("secondary");
        let mut nav = CompositeNavigator::new(&source, true).expect("navigator");
        nav.interner
            .set_capacity_limits(nav.interner.len(), nav.interner.stored_bytes());
        let before = (
            nav.auxiliary.arena_len(),
            nav.nodes.len(),
            nav.auxiliary_handles.len(),
            nav.auxiliary_atoms.len(),
            nav.auxiliary_scopes.len(),
        );
        let error = nav
            .append_document(&secondary)
            .expect_err("new names exceed capacity");
        assert_eq!(
            error.category(),
            Error::capacity_exceeded(Position::START).category()
        );
        assert_eq!(
            (
                nav.auxiliary.arena_len(),
                nav.nodes.len(),
                nav.auxiliary_handles.len(),
                nav.auxiliary_atoms.len(),
                nav.auxiliary_scopes.len(),
            ),
            before,
        );
        let root = nav
            .append_document(&source)
            .expect("existing names still fit");
        assert_eq!(
            nav.local_name(nav.cursor_first_child(root).expect("element")),
            Some("source")
        );
    }

    #[test]
    fn fragment_capacity_failure_leaves_workspace_unchanged() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).expect("source");
        let mut nav = CompositeNavigator::new(&source, false).expect("navigator");
        nav.interner
            .set_capacity_limits(nav.interner.len(), nav.interner.stored_bytes());
        let before = (
            nav.auxiliary.arena_len(),
            nav.nodes.len(),
            nav.interner.len(),
        );
        let error = nav
            .append_fragment(&[RtfOp::Text("text".into())])
            .expect_err("fragment host name exceeds capacity");
        assert_eq!(
            error.category(),
            Error::capacity_exceeded(Position::START).category()
        );
        assert_eq!(
            (
                nav.auxiliary.arena_len(),
                nav.nodes.len(),
                nav.interner.len()
            ),
            before
        );
    }
}

#[cfg(test)]
mod test_composite_navigator {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::CompositeNavigator;
    use crate::NodeKind;
    use crate::dom::LegacyNavigator;
    use crate::dom::LegacyNavigatorExt;
    use crate::dom::NodeSource;
    use crate::dom::{Document, Navigator, NavigatorExt, NodeRef};
    use crate::stream::adapters::StringEventReader;
    use crate::xslt::result::RtfOp;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cmp::Ordering;
    use core::ptr;

    #[test]
    fn has_native_names_requires_checked_names_on_the_primary_source() {
        use crate::dom::subtree_navigator::SubtreeNavigator;
        use crate::xslt::stylesheet_document::capacity_tests::ProbeNavigator;

        let doc = Document::new().unwrap();
        let subtree = SubtreeNavigator::new(&doc, doc.root_handle().as_node()).unwrap();
        assert!(
            CompositeNavigator::new(&doc, false)
                .unwrap()
                .has_native_names()
        );
        assert!(
            CompositeNavigator::new(&subtree, false)
                .unwrap()
                .has_native_names()
        );

        let probe = ProbeNavigator {
            document: doc,
            storage_len: None,
            element_first: false,
            stop_before_names: false,
        };
        assert!(
            !CompositeNavigator::new(&probe, false)
                .unwrap()
                .has_native_names()
        );
    }

    #[test]
    fn primary_batches_sort_natively_and_mixed_batches_preserve_fallback_order() {
        let source = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .unwrap();
        let primary: Vec<_> = source
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .map(|node| node.as_node().handle())
            .collect();
        let mut navigator = CompositeNavigator::new(&source, false).unwrap();
        let mut nodes = vec![primary[1], primary[0], primary[0]];
        assert!(navigator.storage_sort_document_order(&mut nodes));
        assert_eq!(nodes, vec![primary[0], primary[0], primary[1]]);
        assert_eq!(navigator.cursor_in_document_order(nodes), primary);
        let auxiliary = navigator
            .append_document(
                &Document::parse(crate::stream::adapters::StringEventReader::from_str(
                    "<aux/>",
                ))
                .unwrap(),
            )
            .unwrap();
        let mixed = vec![auxiliary, primary[1], primary[0], auxiliary];
        let mut unchanged = mixed.clone();
        assert!(!navigator.storage_sort_document_order(&mut unchanged));
        assert_eq!(unchanged, mixed);
        assert_eq!(
            navigator.cursor_in_document_order(mixed),
            vec![primary[0], primary[1], auxiliary],
        );
    }

    #[test]
    fn rebuilt_and_incremental_atom_maps_preserve_names_across_auxiliary_appends() {
        let source = Document::parse(StringEventReader::from_str(
            "<p:root xmlns:p='urn:source'><p:item/></p:root>",
        ))
        .unwrap();
        let first = Document::parse(StringEventReader::from_str(
            "<q:root xmlns:q='urn:first'><q:item>first</q:item></q:root>",
        ))
        .unwrap();
        let second = Document::parse(StringEventReader::from_str(
            "<q:root xmlns:q='urn:second'><q:item>second</q:item></q:root>",
        ))
        .unwrap();
        for rebuild in [false, true] {
            let mut navigator = CompositeNavigator::new(&source, true).unwrap();
            navigator.rebuild_atoms = rebuild;
            let primary = navigator.document_element().unwrap().as_node().handle();
            let first_root = navigator.append_document(&first).unwrap();
            let second_root = navigator.append_document(&second).unwrap();
            assert_eq!(
                navigator.node(primary).unwrap().namespace_uri(),
                Some("urn:source")
            );
            for (root, namespace, text) in [
                (first_root, "urn:first", "first"),
                (second_root, "urn:second", "second"),
            ] {
                let root = navigator
                    .node(root)
                    .unwrap()
                    .child_elements()
                    .next()
                    .unwrap();
                assert_eq!(root.local_name(), "root");
                assert_eq!(root.namespace_uri(), Some(namespace));
                let child = root.as_node().child_elements().next().unwrap();
                assert_eq!(child.local_name(), "item");
                assert_eq!(child.namespace_uri(), Some(namespace));
                assert_eq!(child.as_node().string_value(), text);
            }
            assert_eq!(
                navigator.document_order(first_root, second_root),
                Ordering::Less
            );
        }
    }

    #[test]
    fn primary_name_indexes_reject_names_introduced_only_by_secondary_documents() {
        let source = Document::parse(StringEventReader::from_str("<r><item/></r>")).unwrap();
        let secondary = Document::parse(StringEventReader::from_str(
            "<secondary><added/></secondary>",
        ))
        .unwrap();
        let mut navigator = CompositeNavigator::new(&source, false).unwrap();
        let root = navigator.append_document(&secondary).unwrap();
        let name = navigator.interner().get("added").unwrap();
        assert_eq!(
            navigator
                .storage_descendant_elements_named(navigator.storage_root(), name, false,)
                .unwrap()
                .count(),
            0
        );
        assert!(
            navigator
                .storage_descendant_elements_named(
                    navigator.storage_resolve(root).unwrap(),
                    name,
                    false,
                )
                .is_none()
        );
        let xpath = crate::xpath::XPath::compile("count(descendant::added)").unwrap();
        assert_eq!(
            xpath.evaluate(navigator.root()).unwrap(),
            crate::xpath::Value::Num(0.0)
        );
        assert_eq!(
            xpath.evaluate(navigator.node(root).unwrap()).unwrap(),
            crate::xpath::Value::Num(1.0)
        );
    }

    #[test]
    fn declared_id_metadata_uses_the_composite_interner() {
        let mut source = Document::parse(StringEventReader::from_str(
            "<r xmlns:p='urn:id' p:key='source-id'/>",
        ))
        .unwrap();
        source.declare_id_attribute(Some("urn:id"), "key").unwrap();
        let nav = CompositeNavigator::new(&source, true).unwrap();
        let mut names = Vec::new();
        nav.raw_for_each_declared_id_attribute(&mut |name| {
            names.push((
                name.namespace.map(|atom| nav.interner().resolve(atom)),
                nav.interner().resolve(name.local),
            ));
        });
        assert_eq!(names, [(Some("urn:id"), "key")]);
        #[cfg(feature = "readonly-dom")]
        {
            let copy = crate::dom::ReadOnlyDocument::from_document(&nav).unwrap();
            assert_eq!(
                copy.element_by_id("source-id")
                    .map(|element| element.as_node().handle()),
                copy.document_element_handle()
                    .map(crate::dom::ElementHandle::as_node)
            );
        }
    }

    #[test]
    fn ordinary_views_reacquire_saved_identities_after_workspace_changes() {
        let source = Document::parse(StringEventReader::from_str(
            "<p:root xmlns:p='urn:source'><p:item/></p:root>",
        ))
        .unwrap();
        let extra = Document::parse(StringEventReader::from_str(
            "<q:other xmlns:q='urn:aux' xml:id='saved'><q:item/></q:other>",
        ))
        .unwrap();
        let mut combined = CompositeNavigator::new(&source, false).unwrap();
        let saved = combined.document_element().unwrap().handle();
        let secondary = combined.append_document(&extra).unwrap();
        let fragment = combined
            .append_fragment(&[RtfOp::Text("fragment".into())])
            .unwrap();
        let primary = combined
            .node(saved.as_node())
            .expect("source node")
            .as_element()
            .unwrap();
        assert!(ptr::eq(
            primary.as_node().document(),
            ptr::from_ref(&combined)
        ));
        assert_eq!(primary.namespace_uri(), Some("urn:source"));
        let auxiliary = combined
            .node(secondary)
            .expect("source node")
            .element_by_id("saved")
            .unwrap();
        assert!(ptr::eq(
            auxiliary.as_node().document(),
            ptr::from_ref(&combined)
        ));
        assert_eq!(auxiliary.namespace_uri(), Some("urn:aux"));
        let child = combined
            .node(auxiliary.as_node().handle())
            .expect("source node")
            .children()
            .next()
            .unwrap();
        assert!(ptr::eq(child.document(), ptr::from_ref(&combined)));
        assert_eq!(child.as_element().unwrap().namespace_uri(), Some("urn:aux"));
        assert_eq!(
            primary.as_node().document_order(auxiliary.as_node()),
            Ok(Ordering::Less)
        );
        assert_eq!(
            combined.node(fragment).expect("source node").string_value(),
            "fragment"
        );
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one metadata parity check covers primary, auxiliary, and synthetic namespace nodes"
    )]
    fn forwards_metadata_and_names_across_source_and_secondary_documents() {
        let source = Document::parse(StringEventReader::from_str(
            r#"<?xml version="1.0"?>
        <!DOCTYPE r [<!NOTATION n SYSTEM "urn:n"><!ENTITY logo SYSTEM "urn:logo" NDATA n>]>
        <r xmlns:p="urn:source"><p:item a="1"/><?src data?></r>"#,
        ))
        .unwrap();
        let secondary = Document::parse(StringEventReader::from_str(
            r#"<!DOCTYPE q:root [<!ATTLIST q:root id ID #IMPLIED>]>
        <q:root xmlns:q="urn:other" id="second"><q:item b="2"/><?extra value?></q:root>"#,
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let source_root = nav.document_element_handle().unwrap();
        let source_namespace = nav.cursor_first_namespace(source_root).unwrap();
        assert!(nav.namespace_binding(source_namespace).is_some());
        assert_eq!(
            nav.cursor_next_namespace(source_namespace),
            nav.primary().cursor_next_namespace(source_namespace)
        );
        let source_item = nav
            .node(source_root)
            .expect("source node")
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let source_pi = nav
            .cursor_children(source_root)
            .find(|&node| nav.kind(node) == NodeKind::ProcessingInstruction)
            .unwrap();
        assert!(nav.declaration().is_some());
        assert!(nav.is_unparsed_entity("logo"));
        assert_eq!(nav.unparsed_entity_uri("logo"), Some("urn:logo"));
        let mut found_logo = false;
        nav.for_each_unparsed_entity(&mut |name, uri| {
            if name == "logo" && uri == "urn:logo" {
                found_logo = true;
            }
        });
        assert!(found_logo);
        assert_eq!(nav.pi_target(source_pi), Some("src"));

        let secondary_doc = nav.append_document(&secondary).unwrap();
        let secondary_root = nav
            .cursor_children(secondary_doc)
            .find(|&node| nav.kind(node) == NodeKind::Element)
            .unwrap();
        let secondary_item = nav
            .node(secondary_root)
            .expect("source node")
            .child_elements()
            .next()
            .unwrap()
            .as_node()
            .handle();
        let secondary_pi = nav
            .cursor_children(secondary_root)
            .find(|&node| nav.kind(node) == NodeKind::ProcessingInstruction)
            .unwrap();
        assert_eq!(nav.pi_target(secondary_pi), Some("extra"));
        assert_eq!(
            nav.node(secondary_doc)
                .expect("source node")
                .element_by_id("second")
                .map(|element| element.as_node().handle()),
            Some(secondary_root)
        );
        let secondary_namespace = nav
            .node(secondary_root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .find(|namespace| namespace.prefix() == Some("q"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        assert!(
            nav.storage_namespace_axis_nodes(nav.storage_resolve(secondary_root).unwrap())
                .is_some()
        );
        assert!(nav.doctype_info(secondary_namespace).is_none());
        assert_eq!(
            nav.node(secondary_namespace)
                .expect("source node")
                .element_by_id("second")
                .map(|element| element.as_node().handle()),
            Some(secondary_root)
        );
        assert_eq!(
            nav.node(source.root_handle().as_node())
                .expect("source node")
                .element_by_id("second"),
            None
        );
        assert_eq!(
            nav.document_order(source_item, secondary_item),
            Ordering::Less
        );
        for (element, prefix, uri) in [
            (source_item, "p", "urn:source"),
            (secondary_item, "q", "urn:other"),
        ] {
            assert!(
                nav.storage_namespace_axis_nodes(nav.storage_resolve(element).unwrap())
                    .is_some()
            );
            let qname = nav.qname(element).unwrap();
            assert_eq!(nav.interner().resolve(qname.prefix.unwrap()), prefix);
            let expanded = nav.expanded_name(element).unwrap();
            assert_eq!(nav.interner().resolve(expanded.namespace.unwrap()), uri);
            let ns = nav
                .node(element)
                .unwrap()
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .find(|namespace| namespace.prefix() == Some(prefix))
                .map(|namespace| namespace.as_node().handle())
                .unwrap();
            assert_eq!(nav.string_value(ns), uri);
            assert_eq!(nav.namespace_node_name(ns), Some(prefix));
            assert_eq!(nav.node(ns).unwrap().entity_origin(), None);
            assert_eq!(nav.cursor_parent(ns), Some(element));
            assert_eq!(nav.cursor_first_child(ns), None);
            assert_eq!(nav.cursor_first_attribute(ns), None);
            assert_eq!(nav.cursor_first_namespace(ns), None);
            assert_eq!(nav.qname(ns), None);
            assert_eq!(nav.expanded_name(ns), None);
        }
        for doc in [source.root_handle().as_node(), secondary_doc] {
            let doctype = nav
                .cursor_children(doc)
                .find(|&node| nav.kind(node) == NodeKind::DocumentType)
                .unwrap();
            assert!(nav.doctype_info(doctype).is_some());
        }
    }

    #[test]
    fn forwards_secondary_siblings_attributes_and_namespace_nodes() {
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let secondary = Document::parse(StringEventReader::from_str(
            r#"<s xmlns:p="urn:p" a="one" b="two"><p:first/><p:second/></s>"#,
        ))
        .unwrap();
        let doc = nav.append_document(&secondary).unwrap();
        let root = nav.cursor_first_child(doc).unwrap();
        let first = nav.cursor_first_child(root).unwrap();
        let second = nav.cursor_next_sibling(first).unwrap();
        let first_attr = nav.cursor_first_attribute(root).unwrap();
        let second_attr = nav.cursor_next_attribute(first_attr).unwrap();
        assert_eq!(nav.cursor_prev_sibling(second), Some(first));
        assert_eq!(nav.cursor_next_sibling(second), None);
        assert_eq!(nav.cursor_next_attribute(second_attr), None);
        assert_eq!(nav.cursor_parent(first_attr), Some(root));
        assert_eq!(nav.document_order(first_attr, first), Ordering::Less);
        let namespace = nav.cursor_first_namespace(root).unwrap();
        assert_eq!(nav.kind(namespace), NodeKind::Namespace);
        assert_eq!(nav.cursor_parent(namespace), Some(root));
        assert!(nav.namespace_binding(namespace).is_some());
        assert_eq!(nav.cursor_first_child(namespace), None);
        assert_eq!(nav.cursor_next_sibling(namespace), None);
        assert_eq!(nav.cursor_prev_sibling(namespace), None);
        assert_eq!(nav.cursor_next_attribute(namespace), None);
        assert_eq!(nav.cursor_next_namespace(namespace), None);
    }

    #[test]
    fn raw_auxiliary_axes_rank_every_namespace_attribute_and_child_in_chain_order() {
        let source = Document::new().unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' xmlns:q='urn:q' xmlns:s='urn:s' a='1' b='2' c='3'><one/><two/><three/></r>",
        )).unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let root = nav.append_document(&added).unwrap();
        let element = NodeRef::new(&nav, root).first_child().unwrap();
        for (category, nodes) in [
            (0, element.namespace_nodes().collect::<Vec<_>>()),
            (1, element.attribute_nodes().collect()),
            (2, element.children().collect()),
        ] {
            assert!(nodes.len() >= 3);
            for (index, node) in nodes.iter().enumerate() {
                assert_eq!(nav.auxiliary_rank(node.position()), (category, index));
            }
        }
    }

    #[test]
    fn final_synthetic_namespace_has_no_doctype_metadata_or_arena_cursor() {
        let source = Document::new().unwrap();
        let added = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r SYSTEM 'secondary.dtd'><r xmlns:p='urn:p'/>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let root = nav.append_document(&added).unwrap();
        let doctype = NodeRef::new(&nav, root)
            .children()
            .find(|node| node.kind() == NodeKind::DocumentType)
            .unwrap();
        assert_eq!(
            doctype.doctype_info(),
            Some(("r", None, Some("secondary.dtd")))
        );
        let last = NodeRef::from_position(&nav, nav.storage_len() - 1);
        assert_eq!(last.kind(), NodeKind::Namespace);
        assert_eq!(last.doctype_info(), None);
    }

    #[test]
    fn auxiliary_order_and_capacity_keep_independent_documents_distinct() {
        let source =
            Document::parse(StringEventReader::from_str("<source xmlns:p='urn:p'/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let first_doc = nav
            .append_document(
                &Document::parse(StringEventReader::from_str(
                    "<one a='1' b='2'><x/><y/></one>",
                ))
                .unwrap(),
            )
            .unwrap();
        let second_doc = nav
            .append_document(&Document::parse(StringEventReader::from_str("<two/>")).unwrap())
            .unwrap();
        assert_eq!(nav.document_order(first_doc, second_doc), Ordering::Less);
        assert_eq!(
            nav.auxiliary_rank(nav.storage_resolve(first_doc).unwrap()),
            (0, 0)
        );
        let root = nav.cursor_first_child(first_doc).unwrap();
        let attributes: Vec<_> = nav.cursor_attributes(root).collect();
        let children: Vec<_> = nav.cursor_children(root).collect();
        assert_eq!(
            nav.auxiliary_rank(nav.storage_resolve(attributes[1]).unwrap()),
            (1, 1)
        );
        assert_eq!(
            nav.auxiliary_rank(nav.storage_resolve(children[1]).unwrap()),
            (2, 1)
        );
        assert_eq!(
            nav.document_order(attributes[1], children[0]),
            Ordering::Less
        );
        assert_eq!(nav.element_by_id("missing"), None);
        assert!(nav.namespace_binding(root).is_none());

        nav.offset = u32::MAX as usize - nav.nodes.len() - 1;
        assert!(nav.check_capacity(1).is_err());
    }

    #[test]
    fn stripped_source_string_value_ignores_comment_and_pi_siblings() {
        let source = Document::parse(StringEventReader::from_str(
            "<r> <a>keep</a><!--ignored--><?pi ignored?> </r>",
        ))
        .unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let root = nav.document_element_handle().unwrap();
        let first_text = nav.cursor_first_child(root).unwrap();
        nav.hide_source_text(first_text);
        assert_eq!(nav.string_value(root), "keep ");
    }

    #[test]
    fn auxiliary_arena_namespaces_and_raw_fragment_text_are_navigable() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let doc = nav
            .append_document(
                &Document::parse(StringEventReader::from_str(
                    "<r xmlns:a='urn:a' xmlns:b='urn:b' a='1'><child/></r>",
                ))
                .unwrap(),
            )
            .unwrap();
        let root = nav.cursor_first_child(doc).unwrap();
        let namespaces: Vec<_> = nav.cursor_namespaces(root).collect();
        assert!(namespaces.len() >= 2);
        let a = namespaces
            .iter()
            .copied()
            .find(|&node| nav.namespace_node_name(node) == Some("a"))
            .unwrap();
        let b = namespaces
            .iter()
            .copied()
            .find(|&node| nav.namespace_node_name(node) == Some("b"))
            .unwrap();
        assert!(nav.namespace_binding(a).is_some());
        assert_eq!(nav.auxiliary_rank(nav.storage_resolve(b).unwrap()).0, 0);
        assert!(
            nav.auxiliary_rank(nav.storage_resolve(b).unwrap()).1
                > nav.auxiliary_rank(nav.storage_resolve(a).unwrap()).1
        );
        assert!(nav.same_node(a, a));
        assert!(!nav.same_node(a, b));
        assert_eq!(nav.cursor_next_namespace(a), Some(b));

        let fragment = nav
            .append_fragment(&[RtfOp::RawText("raw text".into())])
            .unwrap();
        assert_eq!(nav.string_value(fragment), "raw text");
        assert_ne!(fragment, doc);
    }

    #[test]
    fn synthetic_namespaces_from_detached_roots_have_stable_document_order() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let doc = nav
            .append_document(
                &Document::parse(StringEventReader::from_str("<one xmlns:p='urn:one'/>")).unwrap(),
            )
            .unwrap();
        let first = nav.cursor_first_child(doc).unwrap();
        let doc_namespace = nav
            .node(first)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .find(|namespace| namespace.prefix() == Some("p"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        let fragment = nav
            .append_fragment(&[
                RtfOp::Start {
                    name: "two".into(),
                    attrs: vec![("xmlns:q".into(), "urn:two".into())],
                },
                RtfOp::End,
            ])
            .unwrap();
        let second = nav.cursor_first_child(fragment).unwrap();
        for element in [first, second] {
            assert!(
                nav.storage_namespace_axis_nodes(nav.storage_resolve(element).unwrap())
                    .is_some()
            );
        }
        let fragment_namespace = nav
            .node(second)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .find(|namespace| namespace.prefix() == Some("q"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        assert_eq!(
            nav.document_order(doc_namespace, fragment_namespace),
            Ordering::Less
        );
        assert_eq!(
            nav.document_order(fragment_namespace, doc_namespace),
            Ordering::Greater
        );
    }

    #[test]
    fn auxiliary_namespace_axis_omits_empty_default_undeclaration() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let doc = nav
            .append_document(
                &Document::parse(StringEventReader::from_str(
                    "<r xmlns='urn:r'><e xmlns=''/></r>",
                ))
                .unwrap(),
            )
            .unwrap();
        let root = nav.cursor_first_child(doc).unwrap();
        let child = nav.cursor_first_child(root).unwrap();
        for element in [root, child] {
            assert!(
                nav.storage_namespace_axis_nodes(nav.storage_resolve(element).unwrap())
                    .is_some()
            );
        }
        assert!(
            nav.node(root)
                .unwrap()
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .any(|namespace| namespace.prefix().is_none())
        );
        assert!(
            nav.node(child)
                .unwrap()
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .all(|namespace| !namespace.uri().is_empty())
        );
        assert_eq!(nav.namespace_uri(child), None);
    }

    #[test]
    fn auxiliary_namespace_axis_omits_xml11_prefix_undeclaration() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let doc = nav
            .append_document(
                &Document::parse(StringEventReader::from_str(
                    "<?xml version='1.1'?><r xmlns:p='urn:p'><e xmlns:p=''/></r>",
                ))
                .unwrap(),
            )
            .unwrap();
        let root = nav.cursor_first_child(doc).unwrap();
        let child = nav.cursor_first_child(root).unwrap();
        let prefixes = |element| {
            nav.node(element)
                .unwrap()
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .map(|namespace| {
                    (
                        namespace.prefix().map(String::from),
                        String::from(namespace.uri()),
                    )
                })
                .collect::<Vec<_>>()
        };
        assert!(prefixes(root).contains(&(Some("p".into()), "urn:p".into())));
        let undeclared = prefixes(child);
        assert!(
            undeclared
                .iter()
                .all(|(prefix, uri)| prefix.as_deref() != Some("p") && !uri.is_empty()),
            "{undeclared:?}"
        );
        assert!(nav.nodes.iter().any(|node| node.arena().is_none()));
    }

    #[test]
    fn namespace_view_failure_fails_construction() {
        let source = Document::parse(StringEventReader::from_str("<source/>")).unwrap();
        let error = CompositeNavigator::build(
            super::Source(crate::xslt::doc_transformer::NavigatorSource(&source)),
            Some(Err(crate::Error::capacity_exceeded(crate::Position::START)
                .with_context("view rejected"))),
            true,
        )
        .err()
        .unwrap();
        assert!(format!("{error}").contains("view rejected"), "{error}");
    }

    #[test]
    fn auxiliary_offset_keeps_composite_indices_below_u32_max() {
        assert_eq!(
            super::auxiliary_offset(u32::MAX as usize - 1).unwrap(),
            u32::MAX - 1
        );
        for len in [u32::MAX as usize, usize::MAX] {
            assert_eq!(
                super::auxiliary_offset(len).unwrap_err().category(),
                crate::ErrorCategory::ResourceLimit
            );
        }
    }

    #[test]
    fn batch_handle_validation_matches_resolving_each_handle() {
        let parse = |xml| Document::parse(StringEventReader::from_str(xml)).unwrap();
        let source = parse("<r><a/><b/></r>");
        let extra = parse("<x/>");
        let foreign = parse("<y/>");
        for namespace_axis in [false, true] {
            let mut combined = CompositeNavigator::new(&source, namespace_axis).unwrap();
            let mut other = CompositeNavigator::new(&source, namespace_axis).unwrap();
            let element = combined.document_element().unwrap().handle().as_node();
            let child = combined
                .node(element)
                .unwrap()
                .children()
                .next()
                .unwrap()
                .handle();
            let secondary = combined.append_document(&extra).unwrap();
            let fragment = combined
                .append_fragment(&[RtfOp::Text("fragment".into())])
                .unwrap();
            let elsewhere = other.append_document(&extra).unwrap();
            let outsider = foreign.root_handle().as_node();
            for handles in [
                &[][..],
                &[element, child, secondary, fragment, element],
                &[secondary, element, outsider],
                &[outsider, element],
                &[element, elsewhere, secondary],
                &[fragment, elsewhere],
            ] {
                let each = handles
                    .iter()
                    .try_for_each(|&handle| combined.storage_resolve(handle).map(drop));
                assert_eq!(combined.storage_validate_handles(handles), each);
            }
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod auxiliary_tests {
    #![expect(clippy::unwrap_used, reason = "test fixtures must compile")]

    use super::*;
    use crate::dom::NavigatorExt;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;
    use core::fmt::Write as _;

    #[test]
    fn audit_incremental_atom_translations_keep_prior_names_and_handles() {
        let source = Document::parse(StringEventReader::from_str(
            "<p:primary xmlns:p='urn:primary'/>",
        ))
        .unwrap();
        let mut workspace = CompositeNavigator::new(&source, true).unwrap();
        let initial_atoms = workspace.auxiliary_atoms.len();
        let primary_atoms = workspace.source_atoms.clone();
        let first = Document::parse(StringEventReader::from_str(
            "<p:first xmlns:p='urn:first' id='one'/>",
        ))
        .unwrap();
        let first_root = workspace.append_document(&first).unwrap();
        let first_element = workspace.cursor_first_child(first_root).unwrap();
        let first_atoms = workspace.auxiliary_atoms.clone();
        let first_count = workspace.translated_atoms;
        workspace.append_document(&first).unwrap();
        assert_eq!(workspace.translated_atoms, first_count);
        assert_eq!(workspace.auxiliary_atoms, first_atoms);
        let second = Document::parse(StringEventReader::from_str(
            "<q:second xmlns:q='urn:second'/>",
        ))
        .unwrap();
        workspace.append_document(&second).unwrap();
        assert_eq!(&workspace.auxiliary_atoms[..first_atoms.len()], first_atoms);
        assert_eq!(workspace.source_atoms, primary_atoms);
        assert_eq!(
            workspace.cursor_first_child(first_root),
            Some(first_element)
        );
        assert_eq!(workspace.local_name(first_element), Some("first"));
        assert_eq!(workspace.namespace_uri(first_element), Some("urn:first"));
        assert_eq!(
            workspace.attribute(first_element, "id").as_deref(),
            Some("one")
        );
        assert_eq!(
            workspace.translated_atoms,
            workspace.auxiliary_atoms.len() - initial_atoms
        );
    }

    #[test]
    fn auxiliary_vocabularies_preserve_names_and_values() {
        for source_size in [1, 10] {
            let source = Document::parse(StringEventReader::from_str(
                &(format!("<r>{}</r>", "<source/>".repeat(source_size))),
            ))
            .unwrap();
            for count in [1, 10] {
                for fresh_names in [0, 3] {
                    let documents: Vec<_> = (0..count)
                        .map(|index| {
                            let names = fresh_names.max(1);
                            let mut xml = String::from("<r>");
                            for name in 0..names {
                                let tag = if fresh_names == 0 {
                                    "fixed".to_string()
                                } else {
                                    format!("n{index}_{name}")
                                };
                                write!(
                                    xml,
                                    "<p:{tag} xmlns:p='urn:{tag}' id='{index}_{name}'>v</p:{tag}>"
                                )
                                .unwrap();
                            }

                            xml.push_str("</r>");
                            Document::parse(StringEventReader::from_str(&xml)).unwrap()
                        })
                        .collect();
                    for reference in [false, true] {
                        let mut workspace = CompositeNavigator::new(&source, true).unwrap();
                        workspace.rebuild_atoms = reference;
                        let mut roots = Vec::new();
                        for doc in &documents {
                            roots.push(workspace.append_document(doc).unwrap());
                        }
                        for (index, root) in roots.iter().copied().enumerate() {
                            let r = workspace.node(root).unwrap().first_child().unwrap();
                            let node = r.first_child().unwrap();
                            let expected = if fresh_names == 0 {
                                "fixed".to_string()
                            } else {
                                format!("n{index}_0")
                            };
                            assert_eq!(node.local_name(), Some(expected.as_str()));
                            assert_eq!(
                                node.namespace_uri(),
                                Some(format!("urn:{expected}").as_str())
                            );
                            assert_eq!(node.first_child().unwrap().node_text(), Some("v".into()));
                            assert_eq!(node, r.first_child().unwrap());
                            for (name, child) in r.child_elements().enumerate() {
                                let expected = if fresh_names == 0 {
                                    "fixed".to_string()
                                } else {
                                    format!("n{index}_{name}")
                                };
                                assert_eq!(child.local_name(), expected.as_str());
                                assert_eq!(
                                    child.namespace_uri(),
                                    Some(format!("urn:{expected}").as_str())
                                );
                                assert_eq!(
                                    child.attribute("id").as_deref(),
                                    Some(format!("{index}_{name}").as_str())
                                );
                            }
                        }
                        assert_eq!(
                            source
                                .document_element()
                                .unwrap()
                                .as_node()
                                .child_elements()
                                .count(),
                            source_size
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn auxiliary_documents_preserve_requests_messages_and_output() {
        use crate::U64Cell;
        use crate::xslt::TransformationOptions;
        use crate::xslt::test_support::collected::CollectTransform as _;
        use core::cell::RefCell;
        let source = Document::parse(StringEventReader::from_str("<r><primary/></r>")).unwrap();
        let mut sheet = crate::xslt::test_support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="document('index')/r/i"><xsl:message><xsl:value-of select="."/></xsl:message><xsl:for-each select="document(string(.))/r/*"><xsl:value-of select="local-name()"/>|<xsl:value-of select="namespace-uri()"/>|<xsl:value-of select="@id"/>|<xsl:value-of select="generate-id(.) = generate-id(.)"/>;</xsl:for-each></xsl:for-each></xsl:template></xsl:stylesheet>"#,
    ).unwrap();
        for count in [1, 10] {
            for fresh in [0, 3] {
                let mut index = String::from("<r>");
                let mut expected = String::new();
                let mut inputs = Vec::new();
                let mut expected_requests = vec![String::from("index")];
                let mut expected_messages = Vec::new();
                for i in 0..count {
                    write!(index, "<i>d{i}</i>").unwrap();
                    expected_requests.push(format!("d{i}"));
                    expected_messages.push(format!("d{i}"));
                    let mut xml = String::from("<r>");
                    for j in 0..fresh.max(1) {
                        let name = if fresh == 0 {
                            "fixed".to_string()
                        } else {
                            format!("n{i}_{j}")
                        };
                        write!(xml, "<p:{name} xmlns:p='urn:{name}' id='{i}_{j}'/>").unwrap();
                        write!(expected, "{name}|urn:{name}|{i}_{j}|true;").unwrap();
                    }
                    xml.push_str("</r>");
                    inputs.push(xml);
                }
                index.push_str("</r>");
                let requests = RefCell::new(Vec::new());
                let load = |location: &str| {
                    requests.borrow_mut().push(location.to_string());
                    Some(if location == "index" {
                        index.clone()
                    } else {
                        inputs[location
                            .strip_prefix('d')
                            .unwrap()
                            .parse::<usize>()
                            .unwrap()]
                        .clone()
                    })
                };
                let remaining = U64Cell::new(100_000_000_u64);
                let meter = |units| {
                    let next = remaining.get().checked_sub(units).ok_or_else(|| {
                        Error::depth_limit_exceeded(Position::START)
                            .with_context("auxiliary request test work limit")
                    })?;
                    remaining.set(next);
                    Ok(())
                };
                let options = TransformationOptions::new()
                    .with_max_secondary_documents(count + 1)
                    .with_work_meter(&meter);
                for reference in [false, true] {
                    sheet.rebuild_auxiliary_atoms = reference;
                    requests.borrow_mut().clear();
                    remaining.set(100_000_000);
                    let result = sheet
                        .collect_transform_with_documents(&source, &options, &load)
                        .unwrap();
                    assert_eq!(result.output, expected);
                    assert_eq!(result.messages, expected_messages);
                    assert_eq!(*requests.borrow(), expected_requests);
                }
            }
        }
    }

    #[test]
    fn fragment_demand_preserves_messages_and_output() {
        use crate::xslt::test_support::collected::CollectTransform as _;
        for count in [1, 10] {
            let source = Document::parse(StringEventReader::from_str(
                &(format!("<r>{}</r>", "<i>v</i>".repeat(count))),
            ))
            .unwrap();
            for demand in ["string", "all", "mixed", "late"] {
                let selection = match demand {
                    "all" => "exsl:node-set($v)/*",
                    _ => "$v",
                };
                let tail = match demand {
                    "mixed" => {
                        r#"<xsl:choose><xsl:when test="position() mod 2 = 0"><xsl:value-of select="exsl:node-set($v)/*"/></xsl:when><xsl:otherwise><xsl:value-of select="$v"/></xsl:otherwise></xsl:choose>"#
                    }

                    "late" => r#"<xsl:value-of select="exsl:node-set($v)/*"/>"#,
                    _ => r#"<xsl:value-of select="$v"/>"#,
                };
                let mut sheet = crate::xslt::test_support::compile(format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="r/i"><xsl:variable name="v"><xsl:message>capture</xsl:message><xsl:element name="n{{position()}}" namespace="urn:{{position()}}"><xsl:value-of select="."/></xsl:element></xsl:variable><xsl:value-of select="{selection}"/><xsl:value-of select="{selection}"/><xsl:value-of select="{selection}"/><xsl:value-of select="{selection}"/>{tail}</xsl:for-each></xsl:template></xsl:stylesheet>"#
            )).unwrap();
                let required = sheet.fragment_trees_required;
                for reference in [false, true] {
                    sheet.fragment_trees_required = required || reference;
                    let result = sheet.collect_transform(&source).unwrap();
                    assert_eq!(result.output, "v".repeat(count * 5));
                    assert_eq!(result.messages, vec!["capture"; count]);
                }
            }
        }
    }
}

#[cfg(all(test, feature = "readonly-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::CompositeNavigator;
    use crate::NodeKind;
    use crate::dom::LegacyNavigator;
    use crate::dom::LegacyNavigatorExt;
    use crate::dom::NodeSource;
    use crate::dom::{Document, Navigator, NavigatorExt, ReadOnlyDocument};
    use crate::stream::adapters::StringEventReader;
    use crate::xpath::XPath;
    use crate::xslt::TransformationOptions;
    use crate::xslt::result::RtfOp;
    use crate::xslt::transform::Workspace;
    use alloc::boxed::Box;
    use alloc::string::String;
    use alloc::vec;
    use alloc::vec::Vec;
    use compact_str::CompactString;
    use core::cmp::Ordering;

    #[test]
    fn borrowed_unsized_source_survives_behind_workspace_interface() {
        let source =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r xmlns:p='urn:p'><p:n/></r>"))
                .unwrap();
        let nav: &dyn Navigator = &source;
        let combined = CompositeNavigator::new(nav, true).unwrap();
        let mut workspace = Workspace::Borrowed(Box::new(combined));
        let root = workspace.root_handle();
        let element = workspace.cursor_children(root).next().unwrap();
        let child = workspace.cursor_children(element).next().unwrap();
        assert!(
            workspace
                .storage_namespace_axis_nodes(workspace.storage_resolve(child).unwrap())
                .is_some()
        );
        let namespace = workspace
            .node(child)
            .unwrap()
            .as_element()
            .unwrap()
            .namespaces_in_scope()
            .find(|namespace| namespace.prefix() == Some("p"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        assert_eq!(workspace.cursor_parent(namespace), Some(child));
        let secondary = Document::parse(StringEventReader::from_str("<more/>")).unwrap();
        let appended = workspace.append_document(&secondary).unwrap();
        assert_ne!(root, appended);
        assert_eq!(workspace.cursor_parent(namespace), Some(child));
        assert_eq!(workspace.string_value(appended), "");
    }

    #[test]
    fn borrowed_and_appended_trees_keep_distinct_nodes_and_names() {
        let source = ReadOnlyDocument::parse(StringEventReader::from_str("<!DOCTYPE root [<!ATTLIST p:item id ID #IMPLIED>]><root xmlns:p='urn:one'><p:item id='shared'> a </p:item>  </root>"))
    .unwrap();
        let mut combined = CompositeNavigator::new(&source, true).unwrap();
        let root = combined.document_element_handle().unwrap();
        let item = combined.cursor_children(root).next().unwrap();
        let whitespace = combined.cursor_children(root).nth(1).unwrap();
        combined.hide_source_text(whitespace);

        let secondary = Document::parse(StringEventReader::from_str("<!DOCTYPE p:item [<!ATTLIST p:item id ID #IMPLIED>]><p:item id='shared' xmlns:p='urn:two'>b</p:item>")).unwrap();
        let extra = combined.append_document(&secondary).unwrap();
        let extra_item = combined
            .cursor_children(extra)
            .find(|&n| combined.kind(n) == NodeKind::Element)
            .unwrap();
        let extra_element = combined.node(extra_item).unwrap().as_element().unwrap();
        let extra_namespace = extra_element
            .namespaces_in_scope()
            .find(|namespace| namespace.prefix() == Some("p"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        assert!(
            combined
                .storage_namespace_axis_nodes(extra_element.as_node().position())
                .is_some()
        );
        assert_ne!(item, extra_item);
        assert!(extra_namespace.index() < 100);
        assert_eq!(combined.cursor_parent(extra_namespace), Some(extra_item));
        assert_eq!(combined.document_order(item, extra_item), Ordering::Less);
        assert_eq!(combined.string_value(root), " a ");
        assert_eq!(combined.cursor_children(root).count(), 1);
        assert_eq!(combined.namespace_uri(item), Some("urn:one"));
        assert_eq!(combined.namespace_uri(extra_item), Some("urn:two"));
        assert_eq!(combined.cursor_parent(extra_item), Some(extra));
        assert_eq!(
            combined
                .node(item)
                .expect("source node")
                .element_by_id("shared")
                .map(|element| element.as_node().handle()),
            Some(item)
        );
        assert_eq!(
            combined
                .node(extra_item)
                .expect("source node")
                .element_by_id("shared")
                .map(|element| element.as_node().handle()),
            Some(extra_item)
        );
        let fragment = combined
            .append_fragment(&[
                RtfOp::Start {
                    name: CompactString::from("p:piece"),
                    attrs: vec![(
                        CompactString::from("xmlns:p"),
                        CompactString::from("urn:fragment"),
                    )],
                },
                RtfOp::Text(String::from("part")),
                RtfOp::End,
            ])
            .unwrap();
        let piece = combined.cursor_children(fragment).next().unwrap();
        assert_eq!(combined.namespace_uri(piece), Some("urn:fragment"));
        assert_eq!(combined.string_value(fragment), "part");
        assert_eq!(combined.cursor_parent(fragment), None);
        let later = Document::parse(StringEventReader::from_str(
            "<z xmlns:p='urn:three'><p:entry/></z>",
        ))
        .unwrap();
        let later_root = combined.append_document(&later).unwrap();
        let later_element = combined
            .cursor_children(later_root)
            .find(|&node| combined.kind(node) == NodeKind::Element)
            .unwrap();
        let later_entry = combined.cursor_children(later_element).next().unwrap();
        assert_eq!(combined.namespace_uri(later_entry), Some("urn:three"));
        assert_eq!(combined.document_order(piece, later_entry), Ordering::Less);
        assert_eq!(
            combined.cursor_children(combined.root_handle()).count(),
            source
                .cursor_children(source.root_handle().as_node())
                .count()
        );
        assert_eq!(
            XPath::compile("count(/root/namespace::*)")
                .unwrap()
                .evaluate(crate::dom::NodeRef::new(&combined, combined.root_handle()))
                .unwrap()
                .to_number(&combined),
            2.0
        );
        assert_eq!(
            XPath::compile("string(/root/*)")
                .unwrap()
                .evaluate(crate::dom::NodeRef::new(&combined, combined.root_handle()))
                .unwrap()
                .into_string(&combined),
            " a "
        );
    }

    #[test]
    fn stylesheet_prepares_borrowed_source_without_mutation() {
        let sheet = crate::xslt::test_support::compile(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
            <xsl:strip-space elements="*"/>
            <xsl:template match="/"><xsl:value-of select="document('extra')/extra"/></xsl:template>
          </xsl:stylesheet>"#,
        )
        .unwrap();
        let source = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<!DOCTYPE r [<!NOTATION n SYSTEM "urn:n"><!ENTITY pic SYSTEM "urn:pic" NDATA n>]>
           <r> <item xml:space="preserve"> </item> </r>"#,
        ))
        .unwrap();
        let resolver = |uri: &str| (uri == "extra").then(|| "<extra>secondary</extra>".into());
        let options = TransformationOptions::new();
        let (combined, docs) = sheet
            .prepare_navigator_workspace(&source, &options)
            .unwrap();
        let root = combined.document_element_handle().unwrap();
        assert_eq!(combined.cursor_children(root).count(), 1);
        assert_eq!(
            source
                .cursor_children(
                    source
                        .document_element_handle()
                        .map(crate::dom::ElementHandle::as_node)
                        .unwrap()
                )
                .count(),
            3
        );
        let item = combined.cursor_children(root).next().unwrap();
        assert_eq!(combined.string_value(item), " ");
        assert_eq!(combined.unparsed_entity_uri("pic"), Some("urn:pic"));
        assert!(docs.is_empty());
        drop(combined);
        let result = crate::xslt::test_support::finish_documents(
            sheet.transform_with_options(
                &source,
                options,
                crate::xslt::test_support::collected::memory(),
            ),
            &resolver,
        )
        .unwrap();
        assert!(result.output.ends_with("secondary"));
    }

    #[test]
    fn auxiliary_namespace_axis_orders_namespaces_attributes_and_children() {
        use core::cmp::Ordering::{Equal, Greater, Less};

        let source = ReadOnlyDocument::parse(StringEventReader::from_str("<source/>")).unwrap();
        let mut nav = CompositeNavigator::new(&source, true).unwrap();
        let secondary = Document::parse(StringEventReader::from_str(
            "<root xmlns:p='urn:p' xmlns:q='urn:q' a='1' b='2'><p:first/><q:second/></root>",
        ))
        .unwrap();
        let doc = nav.append_document(&secondary).unwrap();
        let root = nav.cursor_first_child(doc).unwrap();
        let first = nav.cursor_first_child(root).unwrap();
        let second = nav.cursor_next_sibling(first).unwrap();
        let attr = nav.cursor_first_attribute(root).unwrap();
        let next_attr = nav.cursor_next_attribute(attr).unwrap();
        let root_element = nav.node(root).unwrap().as_element().unwrap();
        for element in [root, first] {
            assert!(
                nav.storage_namespace_axis_nodes(nav.storage_resolve(element).unwrap())
                    .is_some()
            );
        }
        let scopes: Vec<_> = root_element.namespaces_in_scope().collect();
        let p = scopes
            .iter()
            .find(|namespace| namespace.prefix() == Some("p"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();
        let q = scopes
            .iter()
            .find(|namespace| namespace.prefix() == Some("q"))
            .map(|namespace| namespace.as_node().handle())
            .unwrap();

        assert_eq!(nav.kind(p), NodeKind::Namespace);
        assert_eq!(nav.cursor_parent(p), Some(root));
        assert_eq!(nav.string_value(p), "urn:p");
        assert_eq!(
            nav.namespace_binding(p)
                .map(|(_, uri)| nav.interner().resolve(uri)),
            Some("urn:p")
        );
        assert_eq!(nav.qname(p), None);
        assert_eq!(nav.expanded_name(p), None);
        assert_eq!(nav.pi_target(p), None);
        assert_eq!(nav.cursor_first_child(p), None);
        assert_eq!(nav.cursor_next_sibling(p), None);
        assert_eq!(nav.cursor_prev_sibling(p), None);
        assert_eq!(nav.cursor_first_attribute(p), None);
        assert_eq!(nav.cursor_next_attribute(p), None);
        assert_eq!(nav.cursor_first_namespace(p), None);
        assert_eq!(nav.cursor_next_namespace(p), None);
        assert_eq!(nav.document_order(p, p), Equal);
        assert_eq!(nav.document_order(p, q), Less);
        assert_eq!(nav.document_order(q, p), Greater);
        assert_eq!(nav.document_order(q, attr), Less);
        assert_eq!(nav.document_order(attr, next_attr), Less);
        assert_eq!(nav.document_order(next_attr, first), Less);
        assert_eq!(nav.document_order(first, second), Less);
        assert_eq!(nav.document_order(root, p), Less);
        assert_eq!(nav.document_order(second, root), Greater);
        assert_eq!(nav.cursor_prev_sibling(second), Some(first));
        if let Some(namespace) = nav.cursor_first_namespace(root) {
            assert_eq!(nav.kind(namespace), NodeKind::Namespace);
            assert_eq!(nav.cursor_parent(namespace), Some(root));
            assert!(nav.namespace_binding(namespace).is_some());
        }
        assert_eq!(
            nav.node(first)
                .unwrap()
                .as_element()
                .unwrap()
                .namespaces_in_scope()
                .count(),
            scopes.len()
        );
        assert_eq!(
            nav.document_order(source.root_handle().as_node(), doc),
            Less
        );
        assert_eq!(
            nav.document_order(doc, source.root_handle().as_node()),
            Greater
        );
        assert_eq!(nav.document_order(doc, doc), Equal);
    }

    #[test]
    fn stripped_source_text_is_invisible_in_both_sibling_directions() {
        let source =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r> \n<a/> \t<b/> \n</r>"))
                .unwrap();
        let mut nav = CompositeNavigator::new(&source, false).unwrap();
        let root = nav.document_element_handle().unwrap();
        let children: Vec<_> = nav.cursor_children(root).collect();
        assert_eq!(children.len(), 5);
        assert_eq!(nav.string_value(root), " \n \t \n");
        for &text in &[children[0], children[2], children[4]] {
            nav.hide_source_text(text);
        }
        assert_eq!(nav.cursor_first_child(root), Some(children[1]));
        assert_eq!(nav.cursor_next_sibling(children[1]), Some(children[3]));
        assert_eq!(nav.cursor_next_sibling(children[3]), None);
        assert_eq!(nav.cursor_prev_sibling(children[3]), Some(children[1]));
        assert_eq!(nav.cursor_prev_sibling(children[1]), None);
        assert_eq!(nav.string_value(root), "");
        assert_eq!(nav.string_value(nav.root_handle()), "");
    }
}
