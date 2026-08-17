use super::*;
use crate::dom::SourceNodes;
use core::iter::successors;

impl crate::dom::NodeStorage for Document {
    fn local_entity_origin(&self, node: usize) -> Option<&str> {
        self.entity_origins.get(node)
    }

    fn local_to_bytes(
        &self,
        position: usize,
        options: &crate::stream::WriterOptions,
    ) -> Option<crate::Result<Vec<u8>>> {
        assert!(position < self.nodes.len(), "position outside source");
        Some((|| {
            let mut writer = crate::writer::PushWriter::with_options(options);
            self.write_to_local(
                NodeIndex::new(u32::try_from(position).expect("source position fits local index")),
                &mut writer,
            )?;
            writer.finish()
        })())
    }

    fn local_base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }

    #[cfg(feature = "dsig")]
    fn local_edit_observer(&self) -> crate::dom::EditObserver {
        self.edit_observer()
    }
    #[cfg(feature = "schematron")]
    fn local_native_store(&self) -> Option<crate::dom::NativeStore<'_>> {
        Some(crate::dom::NativeStore::Document(self))
    }
    // The node arena never shrinks and the tag never changes, so an edit cannot drop a handle.
    #[cfg(any(feature = "xslt", feature = "xsd"))]
    fn local_validation_stamp(&self) -> Option<NodeHandle> {
        Some(self.node_handle(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec13 a4fbed27754e: This opaque validation stamp only needs a retained handle of this arena; both fixed rows zero and one survive every edit.")]
            0,
        ))
    }
    fn local_declaration(&self) -> Option<&Declaration> {
        self.declaration.as_ref()
    }
    fn local_is_unparsed_entity(&self, name: &str) -> bool {
        self.unparsed_entities.contains_key(name)
    }
    fn local_unparsed_entity_uri(&self, name: &str) -> Option<&str> {
        self.unparsed_entities.get(name).map(AsRef::as_ref)
    }
    fn local_for_each_unparsed_entity(&self, visit: &mut dyn FnMut(&str, &str)) {
        for (name, uri) in &self.unparsed_entities {
            visit(name, uri);
        }
    }
    fn local_for_each_declared_id_attribute(&self, visit: &mut dyn FnMut(ExpandedName)) {
        for name in self.id_attributes.iter().filter_map(|name| name.global()) {
            visit(name);
        }
    }
    fn local_for_each_scoped_id_attribute(&self, visit: &mut dyn FnMut(Atom, Atom)) {
        for declaration in &self.id_attributes {
            if let IdAttribute::Scoped { element, attribute } = *declaration {
                visit(element, attribute);
            }
        }
    }
    fn local_interner(&self) -> &Interner {
        self.interner()
    }
    fn local_has_stable_string_values(&self) -> bool {
        true
    }
    #[inline]
    fn local_has_checked_names(&self) -> bool {
        true
    }
    fn local_has_element_name_index(&self) -> bool {
        Self::has_element_name_index(self)
    }
    fn local_len(&self) -> usize {
        self.nodes.len()
    }
    fn local_copy_capacity(&self) -> Option<(usize, usize)> {
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "Every path that sets mutated=true uses mark_mutated, which clears child_order; it is never repopulated on a mutated workspace")]
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The omitted mutated/non-intact terms protect edits/imports that already clear child_order and materialized aliases already rejected by nonempty scope_ns")]
        // #[gamma::skip(logical.or_remove_right, logical.or_to_and, tag = "equivalent", reason = "Every edit/import clears child_order, so either branch still returns None for edited stores. A materialized nonempty scope has doc_order_intact=false, so either guard rejects its extra rows. Materializing an empty document leaves only its two fixed rows and no child entries: choosing its exact (2,1) hint instead of reachable preflight produces the identical counts and admission.")]
        (
            // #[gamma::skip(logical.or_remove_right, tag = "equivalent", reason = "A non-intact arena arises from edits/imports (which invalidate child_order) or namespace materialization (which has nonempty scope_ns for every nonempty tree)")]
            // #[gamma::skip(logical.or_to_and, tag = "equivalent", reason = "If mutated and non-intact differ, either an edit has already cleared child_order or namespace materialization is rejected by the outer nonempty scope guard. The empty materialization exception retains exact two-row, one-tree-entry counts.")]
            self.mutated || !self.doc_order_intact
        ) || !self.scope_ns.is_empty()
        {
            return None;
        }
        self.child_order
            .as_ref()
            .map(|order| (self.nodes.len(), order.len() + 1))
    }
    fn local_resolve(&self, handle: NodeHandle) -> result::Result<usize, NodeAccessError> {
        self.contains_handle(handle)
            .then_some(handle.index())
            .ok_or(NodeAccessError::InvalidHandle)
    }
    fn local_handle(&self, position: usize) -> NodeHandle {
        assert!(
            position < self.nodes.len(),
            "source position {position} is outside the {} document nodes",
            self.nodes.len()
        );
        self.node_handle(u32::try_from(position).expect("source position fits local index"))
    }
    // #[gamma::skip(fn_value.zero, tag = "equivalent", reason = "All Document constructors reserve root row 0 and retain it permanently")]
    fn local_root(&self) -> usize {
        self.root.index()
    }
    #[inline]
    fn local_kind(&self, c: usize) -> NodeKind {
        self.nodes[c].data.kind()
    }
    fn local_parent(&self, c: usize) -> Option<usize> {
        self.nodes[c].parent.map(|id| id.get() as usize)
    }
    fn local_first_child(&self, c: usize) -> Option<usize> {
        self.nodes[c].first_child.map(|id| id.get() as usize)
    }
    fn local_next_sibling(&self, c: usize) -> Option<usize> {
        let node = &self.nodes[c];
        (!node.data.is_owned_by_element())
            .then(|| node.next.map(|id| id.get() as usize))
            .flatten()
    }
    fn local_prev_sibling(&self, c: usize) -> Option<usize> {
        let node = &self.nodes[c];
        (!node.data.is_owned_by_element())
            .then(|| node.prev.map(|id| id.get() as usize))
            .flatten()
    }
    #[inline]
    fn local_first_attribute(&self, c: usize) -> Option<usize> {
        self.nodes[c].first_attr.map(|id| id.get() as usize)
    }
    #[inline]
    fn local_attribute_count(&self, c: usize) -> usize {
        self.nodes[c].attribute_count as usize
    }
    fn local_next_attribute(&self, c: usize) -> Option<usize> {
        let node = &self.nodes[c];
        (node.data.kind() == NodeKind::Attribute)
            .then(|| node.next.map(|id| id.get() as usize))
            .flatten()
    }
    fn local_first_namespace(&self, c: usize) -> Option<usize> {
        self.nodes[c].first_ns.map(|id| id.get() as usize)
    }
    fn local_next_namespace(&self, c: usize) -> Option<usize> {
        let node = &self.nodes[c];
        (node.data.kind() == NodeKind::Namespace)
            .then(|| node.next.map(|id| id.get() as usize))
            .flatten()
    }
    #[cfg(all(test, feature = "readwrite-dom"))]
    fn local_same_node(&self, a: usize, b: usize) -> bool {
        a == b
    }
    #[expect(
        clippy::blocks_in_conditions,
        reason = "blocks isolate exact mutation-directive AST scopes"
    )]
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        if a == b {
            return Ordering::Equal;
        }
        if {
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Document::new reserves slot IMPLICIT_XML_NS as a namespace permanently; public edits never replace a node's kind or reuse its slot.")]
            a == IMPLICIT_XML_NS as usize && self.storage_kind(a) == NodeKind::Namespace
        } {
            return Ordering::Greater;
        }
        if {
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The reserved implicit-xml slot always has namespace kind, including after detachment; public node identities are never reused.")]
            b == IMPLICIT_XML_NS as usize && self.storage_kind(b) == NodeKind::Namespace
        } {
            return Ordering::Less;
        }
        if self.doc_order_intact {
            return a.cmp(&b);
        }
        self.local_document_order(a, b)
    }
    fn local_expanded_name(&self, c: usize) -> Option<ExpandedName> {
        match self.nodes[c].data {
            NodeData::Element { expanded, .. } | NodeData::Attribute { expanded, .. } => {
                Some(expanded)
            }
            _ => None,
        }
    }
    fn local_qname(&self, c: usize) -> Option<QName> {
        match self.nodes[c].data {
            NodeData::Element { name, .. } | NodeData::Attribute { name, .. } => Some(name),
            _ => None,
        }
    }
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured elimination of native dispatch tail jumps"
    )]
    fn local_string_value(&self, c: usize) -> Cow<'_, str> {
        match &self.nodes[c].data {
            NodeData::Element { .. } | NodeData::Document => {
                crate::dom::source_text::string_value(self, c)
            }
            NodeData::Text(value)
            | NodeData::CData(value)
            | NodeData::Comment(value)
            | NodeData::Attribute { value, .. } => Cow::Borrowed(self.text_value(*value)),
            NodeData::Pi(pi) => Cow::Borrowed(&self.pi_data(*pi).data),
            NodeData::Namespace { uri, .. } => Cow::Borrowed(self.interner.resolve(*uri)),
            NodeData::Doctype(_) => Cow::Borrowed(""),
        }
    }
    fn local_pi_target(&self, c: usize) -> Option<&str> {
        match &self.nodes[c].data {
            NodeData::Pi(pi) => Some(&self.pi_data(*pi).target),
            _ => None,
        }
    }
    fn local_namespace_node_name(&self, c: usize) -> Option<&str> {
        match self.nodes[c].data {
            NodeData::Namespace { prefix, .. } => {
                Some(prefix.map_or("", |p| self.interner.resolve(p)))
            }
            _ => None,
        }
    }
    fn local_namespace_binding(&self, c: usize) -> Option<(Option<Atom>, Atom)> {
        match self.nodes[c].data {
            NodeData::Namespace { prefix, uri } => Some((prefix, uri)),
            _ => None,
        }
    }
    fn local_doctype_info(&self, c: usize) -> Option<(&str, Option<&str>, Option<&str>)> {
        match &self.nodes[c].data {
            NodeData::Doctype(d) => {
                let d = self.doctype_data(*d);
                Some((&d.name, d.public_id.as_deref(), d.system_id.as_deref()))
            }
            _ => None,
        }
    }
    fn local_for_each_descendant(&self, n: usize, f: &mut dyn FnMut(usize)) {
        if let Some(order) = &self.child_order
            && matches!(self.storage_kind(n), NodeKind::Document | NodeKind::Element)
        {
            let end = self.local_subtree_end(n);
            let start = order.partition_point(|id| id.get() as usize <= n);
            let end = order.partition_point(|id| (id.get() as usize) < end);
            for node in &order[start..end] {
                f(node.get() as usize);
            }
            return;
        }
        crate::dom::source_text::for_each_descendant(self, n, f);
    }
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured elimination of native dispatch tail jumps"
    )]
    fn local_descendant_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        let order = self.child_order.as_ref()?;
        if !matches!(self.storage_kind(c), NodeKind::Document | NodeKind::Element) {
            return None;
        }
        let end = self.local_subtree_end(c);
        let start = order.partition_point(|id| id.get() as usize <= c);
        let end = order.partition_point(|id| (id.get() as usize) < end);
        Some(SourceNodes::from_indices(&order[start..end]))
    }
    #[cfg(feature = "xpath")]
    fn local_descendant_elements_named(
        &self,
        c: usize,
        name: Atom,
        include_self: bool,
    ) -> Option<SourceNodes<'_>> {
        if !self.has_element_name_index() {
            return None;
        }
        if matches!(
            self.storage_kind(c),
            NodeKind::Attribute | NodeKind::Namespace
        ) {
            return Some(SourceNodes::from_positions(&[]));
        }
        let nodes = self.element_name_rows().named(name);
        let lo = c + usize::from(!include_self);
        let hi = self.local_subtree_end(c);
        let start = nodes.partition_point(|node| (node.get() as usize) < lo);
        let end = nodes.partition_point(|node| (node.get() as usize) < hi);
        Some(SourceNodes::from_indices(&nodes[start..end]))
    }
    #[cfg(any(test, feature = "xpath"))]
    fn local_sort_document_order(&self, handles: &mut [NodeHandle]) -> bool {
        let implicit = IMPLICIT_XML_NS as usize;
        let implicit_ns = self
            .nodes
            .get(implicit)
            .is_some_and(|node| node.data.kind() == NodeKind::Namespace);
        let valid = handles.iter().all(|&handle| self.contains_handle(handle));
        if valid && self.doc_order_intact {
            handles.sort_by_key(|handle| {
                let index = handle.index();
                if
                // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "The implicit XML slot is permanently Namespace-kind in native Document; safe edits never replace a node kind or reuse slots")]
                index == implicit && implicit_ns {
                    usize::MAX
                } else {
                    index
                }
            });
            true
        } else {
            valid && self.sort_by_order_ranks(handles, implicit_ns)
        }
    }
    fn local_namespace_axis_nodes(&self, c: usize) -> Option<SourceNodes<'_>> {
        self.scope_ns
            .get(&NodeIndex::new(
                u32::try_from(c).expect("source position fits local index"),
            ))
            .map(|nodes| SourceNodes::from_range(nodes.positions()))
    }
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "eliminate per-node dynamic callback dispatch in indexed traversal"
    )]
    fn local_for_each_descendant_with_attribute_count(
        &self,
        n: usize,
        f: &mut dyn FnMut(NodeIndex, usize),
    ) {
        if let (Some(order), Some(counts)) = (&self.child_order, &self.child_attribute_counts) {
            let (start, end) = if n == self.root.index() {
                (0, order.len())
            } else {
                if !matches!(self.storage_kind(n), NodeKind::Document | NodeKind::Element) {
                    return;
                }
                #[cfg(all(test, feature = "std"))]
                campaign_work::record(Work::NativeDescendantRangeSearch);
                let end = self.local_subtree_end(n);
                (
                    order.partition_point(|id| id.get() as usize <= n),
                    order.partition_point(|id| (id.get() as usize) < end),
                )
            };
            for (node, count) in order[start..end].iter().zip(&counts[start..end]) {
                f(*node, *count as usize);
            }
            return;
        }
        crate::dom::source_text::for_each_descendant(self, n, &mut |node| {
            let count = self.storage_attribute_count(node);
            f(
                NodeIndex::new(u32::try_from(node).expect("valid local position")),
                count,
            );
        });
    }
    fn local_for_each_namespace_in_scope(&self, n: usize, f: &mut dyn FnMut(usize)) {
        if let Some(scope) = self.scope_ns.get(&NodeIndex::new(
            u32::try_from(n).expect("source position fits local index"),
        )) {
            for node in scope.positions() {
                f(node);
            }
        } else {
            // One interner owns every prefix, so atom identity matches string equality. An empty
            // prefix names the default namespace, as the string form reports it.
            crate::dom::node_storage::for_each_namespace_in_scope_by(
                self,
                n,
                f,
                Some(Atom::XML),
                |nsnode| {
                    self.local_namespace_binding(nsnode)
                        .and_then(|(prefix, _)| prefix.filter(|&prefix| prefix != Atom::EMPTY))
                },
            );
        }
    }
    fn local_namespaces_in_scope(&self, n: usize) -> Vec<usize> {
        let mut out = Vec::new();
        self.storage_for_each_namespace_in_scope(n, &mut |p| out.push(p));
        out
    }
    fn local_element_by_id(&self, id: &str) -> Option<usize> {
        self.storage_element_by_id_in(self.root.index(), id)
    }
    fn local_element_by_id_in(&self, context: usize, id: &str) -> Option<usize> {
        let mut root = context;
        while let Some(parent) = self.storage_parent(root) {
            // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Dec10 3502e753fffd repeats the same parent lookup indefinitely.")]
            root = parent;
        }
        self.lookup_id_local(
            NodeIndex::new(u32::try_from(root).expect("source position fits local index")),
            id,
        )
        .map(|id| id.get() as usize)
    }
}

impl Document {
    fn local_subtree_end(&self, id: usize) -> usize {
        let mut node = id;
        loop {
            if let Some(next) = self.nodes[node].next {
                return next.get() as usize;
            }
            match self.nodes[node].parent {
                Some(parent) => node = parent.get() as usize,
                None => {
                    return
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "local_subtree_end is private and its terminal value is used only as an exclusive comparison boundary in partition_point over valid node/name indices")]
                self.nodes.len();
                }
            }
        }
    }
    fn local_document_order(&self, a: usize, b: usize) -> Ordering {
        #[cfg(feature = "std")]
        {
            let cached = self
                .order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .filter(|ranks| ranks.len() == self.nodes.len())
                .map(|ranks| ranks.compare(a, b));
            match cached {
                Some(Some(order)) => order,
                // Ranks are rebuilt only for nodes they do not cover, so an unranked node goes
                // straight to the structural comparison without the write lock.
                Some(None) => self.structural_document_order(a, b),
                None => self.rank_and_compare(a, b),
            }
        }
        #[cfg(not(feature = "std"))]
        {
            self.structural_document_order(a, b)
        }
    }

    /// Build the order ranks unless another thread has, then compare `a` and `b` by them.
    ///
    /// Out of line because inlining its wide moves into the caller adds a `vzeroupper` to every
    /// comparison, including those of unedited documents that never build ranks.
    #[cfg(feature = "std")]
    #[inline(never)]
    fn rank_and_compare(&self, a: usize, b: usize) -> Ordering {
        let mut write = self
            .order_ranks
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::NativeRankWrite);
        // Another thread may have rebuilt the ranks since the caller read them.
        write.take_if(|ranks| ranks.len() != self.nodes.len());
        write
            .get_or_insert_with(|| self.local_order_ranks())
            .compare(a, b)
            .expect("a rebuild ranks every node but the implicit `xml` node, which callers order")
    }

    /// Document order from parent links and sibling chains, without allocating.
    ///
    /// Lift the deeper node to the depth of the other, lift both until they share a parent, and
    /// then order the two siblings as [`Self::local_rank_in_parent`] ranks them.
    pub(super) fn structural_document_order(&self, a: usize, b: usize) -> Ordering {
        let depth = |mut node| {
            let mut depth =
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Starting every structural depth at one instead of zero shifts both a_depth and b_depth by the same constant")]
            0_usize;
            while let Some(parent) = self.storage_parent(node) {
                #[cfg(all(test, feature = "std"))]
                campaign_work::record(Work::AncestorParentWalk);
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
                node = parent;
                depth += 1;
            }
            depth
        };
        let ascend = |mut node, steps| {
            for _ in 0..steps {
                node = self
                    .storage_parent(node)
                    .expect("the depth count saw this ancestor");
            }
            node
        };
        let (a_depth, b_depth) = (depth(a), depth(b));
        let mut left = ascend(a, a_depth.saturating_sub(b_depth));
        let mut right = ascend(b, b_depth.saturating_sub(a_depth));
        if left == right {
            return a_depth.cmp(&b_depth);
        }
        loop {
            match (self.storage_parent(left), self.storage_parent(right)) {
                (Some(left_parent), Some(right_parent)) if left_parent != right_parent => {
                    left = left_parent;
                    right = right_parent;
                }
                (parent, _) => return self.sibling_order(parent, left, right),
            }
        }
    }

    /// Order two distinct nodes that share `parent`, or two roots when it is `None`.
    ///
    /// One scan of the namespace, attribute, and child chains meets the earlier node first, so it
    /// agrees with comparing both [`Self::local_rank_in_parent`] ranks at the cost of one of them.
    fn sibling_order(&self, parent: Option<usize>, left: usize, right: usize) -> Ordering {
        let Some(parent) = parent else {
            return left.cmp(&right);
        };
        let index =
            |node| NodeIndex::new(u32::try_from(node).expect("source position fits local index"));
        if let Some(scope) = self.scope_ns.get(&index(parent))
            && (scope.offset_of(index(left)).is_some() || scope.offset_of(index(right)).is_some())
        {
            return self
                .local_rank_in_parent(parent, left)
                .cmp(&self.local_rank_in_parent(parent, right))
                .then_with(|| left.cmp(&right));
        }
        let owner = &self.nodes[parent];
        let first = [owner.first_ns, owner.first_attr, owner.first_child]
            .into_iter()
            .flat_map(|first| successors(first, |id| self.nodes[id.get() as usize].next))
            .map(NodeIndex::get)
            .find(|&id| id as usize == left || id as usize == right)
            .expect("a node with a parent is in one of its parent's chains");
        if first as usize == left {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    }

    /// Compare two nodes with the structural comparator, which `no_std` builds use for every
    /// comparison of an edited document.
    #[cfg(feature = "internal-bench")]
    pub(crate) fn bench_structural_document_order(&self, a: NodeHandle, b: NodeHandle) -> Ordering {
        self.check_provenance(a);
        self.check_provenance(b);
        if a == b {
            return Ordering::Equal;
        }
        self.structural_document_order(a.index(), b.index())
    }

    /// Sort `handles` the way a `no_std` build sorts a node-set of an edited document.
    #[cfg(feature = "internal-bench")]
    pub(crate) fn bench_no_std_sort_document_order(&self, handles: &mut [NodeHandle]) {
        let implicit_ns = self
            .nodes
            .get(IMPLICIT_XML_NS as usize)
            .is_some_and(|node| node.data.kind() == NodeKind::Namespace);
        if !self.sort_by_temporary_ranks(handles, implicit_ns) {
            handles.sort_by(|&a, &b| self.bench_structural_document_order(a, b));
        }
    }

    /// Without the rank cache, rank the arena once for a sort large enough to repay the O(arena)
    /// pass, and decline a smaller one so the caller compares pairwise.
    #[cfg(any(
        test,
        all(not(feature = "std"), feature = "xpath"),
        feature = "internal-bench"
    ))]
    pub(super) fn sort_by_temporary_ranks(
        &self,
        handles: &mut [NodeHandle],
        implicit_ns: bool,
    ) -> bool {
        // Rank the document only when the handles cover at least 1/16 of its nodes; for fewer
        // handles the O(n) ranking pass costs more than a direct sort.
        const NODES_PER_HANDLE: usize = 16;
        handles.len().saturating_mul(NODES_PER_HANDLE) >= self.nodes.len()
            && sort_by_ranks(self.local_order_ranks().as_slice(), handles, implicit_ns)
    }

    /// Sort `handles` by document-order ranks, cached with `std` and temporary without, declining
    /// when any of them is unranked or a `no_std` sort is too small to repay ranking.
    #[cfg(any(test, feature = "xpath"))]
    fn sort_by_order_ranks(&self, handles: &mut [NodeHandle], implicit_ns: bool) -> bool {
        #[cfg(feature = "std")]
        {
            let read = self
                .order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(ranks) = read.as_ref()
                && ranks.len() == self.nodes.len()
            {
                return sort_by_ranks(ranks.as_slice(), handles, implicit_ns);
            }
            drop(read);
            let mut write = self
                .order_ranks
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            // Another thread may have rebuilt the ranks since the read above.
            write.take_if(|ranks| ranks.len() != self.nodes.len());
            sort_by_ranks(
                write
                    .get_or_insert_with(|| self.local_order_ranks())
                    .as_slice(),
                handles,
                implicit_ns,
            )
        }
        #[cfg(not(feature = "std"))]
        {
            self.sort_by_temporary_ranks(handles, implicit_ns)
        }
    }

    /// The category (namespace, attribute, or child) and the position within it of `node`, a node
    /// whose parent is `parent`.
    fn local_rank_in_parent(&self, parent: usize, node: usize) -> (u8, usize) {
        if let Some(scope) = self.scope_ns.get(&NodeIndex::new(
            u32::try_from(parent).expect("source position fits local index"),
        )) && let Some(rank) = scope.offset_of(NodeIndex::new(
            u32::try_from(node).expect("source position fits local index"),
        )) {
            return (0, rank);
        }
        (0_u8..)
            .zip([
                self.nodes[parent].first_ns,
                self.nodes[parent].first_attr,
                self.nodes[parent].first_child,
            ])
            .find_map(|(category, first)| {
                successors(first, |id| self.nodes[id.get() as usize].next)
                    .position(|id| id.get() as usize == node)
                    .map(|rank| (category, rank))
            })
            .expect("a node with a parent is in one of its parent's chains or namespace run")
    }

    /// Preorder ranks of every node reachable from a parentless node through the ordered chains,
    /// with each parentless tree after the one before it and the main tree first.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    pub(super) fn local_order_ranks(&self) -> OrderRanks {
        #[cfg(all(test, feature = "std"))]
        campaign_work::record(Work::NativeRankBuild);
        let mut ranks = OrderRanks::unranked(self.nodes.len());
        // The arena always holds the document node, which roots the main tree.
        let mut work = vec![0];
        let mut children = Vec::new();
        let first = ranks.first();
        let mut next_rank = self.rank_trees(&mut ranks, &mut work, &mut children, first);
        next_rank = ranks.end_main_tree(next_rank);
        work.extend(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Starting at zero only requeues the already-ranked main root, skipped by rank_trees. Starting at two omits only row one, the permanent implicit xml namespace whose parent is row zero, so the parentless-root filter would discard it.")]
            (1..self.nodes.len())
                .rev()
                .filter(|&n| self.nodes[n].parent.is_none()),
        );
        self.rank_trees(&mut ranks, &mut work, &mut children, next_rank);
        ranks
    }

    /// Rank the trees whose roots are on `work`, the last first, from `next_rank` on, and return
    /// the next free rank.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    fn rank_trees(
        &self,
        ranks: &mut OrderRanks,
        work: &mut Vec<usize>,
        children: &mut Vec<usize>,
        mut next_rank: u32,
    ) -> u32 {
        while let Some(node) = work.pop() {
            if node == IMPLICIT_XML_NS as usize || ranks.rank(node).is_some() {
                continue;
            }
            ranks.assign(node, next_rank);
            next_rank = ranks.next(next_rank);
            children.clear();
            self.push_order_children(node, children);
            work.extend(children.iter().rev().copied());
        }
        next_rank
    }

    /// Append the nodes that follow `parent` directly in document order: its namespace nodes, its
    /// attributes, and its children.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured: out-of-line calls for every node made a full rank build 75% dearer"
    )]
    pub(super) fn push_order_children(&self, parent: usize, out: &mut Vec<usize>) {
        self.push_order_members(parent, out);
        self.push_chain(self.nodes[parent].first_child, out);
    }

    /// Append the namespace nodes and then the attributes of `parent`, in document order.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured: out-of-line calls for every node made a full rank build 75% dearer"
    )]
    pub(super) fn push_order_members(&self, parent: usize, out: &mut Vec<usize>) {
        self.push_namespace_segment(parent, out);
        self.push_chain(self.nodes[parent].first_attr, out);
    }

    /// Append the namespace nodes of `parent` in document order.
    ///
    /// Declared namespace nodes and materialized ones share a category, so the two lists merge by
    /// offset and then by arena position, as [`Self::local_rank_in_parent`] orders them.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured: out-of-line calls for every node made a full rank build 75% dearer"
    )]
    pub(super) fn push_namespace_segment(&self, parent: usize, out: &mut Vec<usize>) {
        let index =
            NodeIndex::new(u32::try_from(parent).expect("source position fits local index"));
        let owner = Some(index);
        let owned_declaration = |id: NodeIndex| {
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "Every declaration reached from this parent's namespace chain belongs to that parent: public detach/reparent operations unlink the old chain before changing ownership.")]
            self.nodes[id.get() as usize].parent == owner && id.get() != IMPLICIT_XML_NS
        };
        let mut declared = self.nodes[parent].first_ns;
        if let Some(run) = self.scope_ns.get(&index) {
            let mut declared_index = 0;
            for (scope_index, synthetic) in run.indices().enumerate() {
                while let Some(id) = declared {
                    if declared_index > scope_index
                        || (declared_index == scope_index &&
                        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Declared namespace-chain handles and synthetic NamespaceRun handles are disjoint: materialization appends fresh arena nodes and never reuses declaration identities")]
                        id > synthetic)
                    {
                        // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "This loop must stop rather than repeatedly inspect the same namespace.")]
                        break;
                    }
                    // A namespace run belongs to an element, whose chain holds only its own
                    // declarations; the implicit `xml` node is in the document node's chain.
                    out.push(id.get() as usize);
                    declared = self.nodes[id.get() as usize].next;
                    declared_index += 1;
                }
                out.push(synthetic.get() as usize);
            }
        }
        while let Some(id) = declared {
            if owned_declaration(id) {
                out.push(id.get() as usize);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace walk must advance to terminate.")]
            declared = self.nodes[id.get() as usize].next;
        }
    }

    /// Append the members of the chain starting at `first`, which all have the chain's owner as
    /// their parent.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    #[inline(always)]
    #[expect(
        clippy::inline_always,
        reason = "measured: out-of-line calls for every node made a full rank build 75% dearer"
    )]
    fn push_chain(&self, first: Option<NodeIndex>, out: &mut Vec<usize>) {
        let mut current = first;
        while let Some(id) = current {
            out.push(id.get() as usize);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Without advancing, the output grows without bound.")]
            current = self.nodes[id.get() as usize].next;
        }
    }
}

/// Sort `handles` by `ranks`, where the implicit `xml` namespace node (never ranked) sorts last.
/// Declines without reordering when another node is unranked, which needs the structural order.
#[cfg(any(test, feature = "xpath", feature = "internal-bench"))]
fn sort_by_ranks(ranks: &[u32], handles: &mut [NodeHandle], implicit_ns: bool) -> bool {
    let implicit = IMPLICIT_XML_NS as usize;
    let ranked = handles.iter().all(|handle| {
        ranks[handle.index()] != u32::MAX || (implicit_ns && handle.index() == implicit)
    });
    if ranked {
        handles.sort_by_key(|handle| ranks[handle.index()]);
    }
    ranked
}

#[cfg(test)]
mod campaign_navigation_tests {
    #![expect(clippy::unwrap_used, reason = "regression assertions")]

    use super::*;
    use crate::dom::NodeStorage;
    use alloc::format;
    use core::iter;
    #[cfg(all(feature = "internal-bench", feature = "std"))]
    use std::panic;

    fn parse(xml: &str) -> Document {
        Document::parse(crate::stream::adapters::StringEventReader::from_str(xml)).unwrap()
    }

    #[test]
    fn fast_sorts_never_reorder_foreign_or_unranked_inputs() {
        let foreign = Document::new().unwrap().root_handle().as_node();
        for edited in [false, true] {
            let mut document = parse("<r><a/><b/></r>");
            if edited {
                let first = document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .handle();
                document.detach(first.as_node());
            }
            let root = document.root_handle().as_node();
            let last = document.node_handle(u32::try_from(document.nodes.len() - 1).unwrap());
            let mut handles = [last, foreign, root];
            let before = handles;
            assert!(!NodeStorage::local_sort_document_order(
                &document,
                &mut handles
            ));
            assert_eq!(handles, before);
        }
        let document = parse("<r><a/><b/></r>");
        let mut ranks = vec![u32::MAX; document.nodes.len()];
        ranks[0] = 0;
        ranks[2] = 1;
        let mut handles = [
            document.node_handle(4),
            document.node_handle(2),
            document.node_handle(0),
        ];
        let before = handles;
        assert!(!sort_by_ranks(&ranks, &mut handles, true));
        assert_eq!(handles, before);
        let ranks = document.local_order_ranks();
        let mut handles = [
            document.node_handle(IMPLICIT_XML_NS),
            document.node_handle(2),
        ];
        let before = handles;
        assert!(!sort_by_ranks(ranks.as_slice(), &mut handles, false));
        assert_eq!(handles, before);
    }

    #[test]
    fn dense_forest_ranking_preserves_visited_roots_and_returns_the_next_free_rank() {
        let mut document = parse("<r><a/><b>text</b></r>");
        let detached = document.create_element_handle("detached").unwrap();
        let mut ranks = OrderRanks::dense_for_test(document.nodes.len());
        let mut work = vec![document.root.index()];
        let mut scratch = Vec::new();
        let next = document.rank_trees(&mut ranks, &mut work, &mut scratch, 0);
        let assigned: Vec<_> = ranks
            .as_slice()
            .iter()
            .copied()
            .filter(|&rank| rank != u32::MAX)
            .collect();
        assert_eq!(assigned, (0..next).collect::<Vec<_>>());
        assert_eq!(next as usize, document.nodes.len() - 2);
        let snapshot = ranks.as_slice().to_vec();
        let mut work = vec![detached.index(), document.root.index()];
        let after = document.rank_trees(&mut ranks, &mut work, &mut scratch, next);
        assert_eq!(after, next + 1);
        for (index, previous) in snapshot.into_iter().enumerate() {
            if previous != u32::MAX {
                assert_eq!(
                    ranks.rank(index),
                    Some(previous),
                    "already ranked root changed"
                );
            }
        }
        assert_eq!(ranks.rank(detached.index()), Some(next));
    }

    #[test]
    fn structural_comparison_and_namespace_ranks_agree_with_independent_chain_positions() {
        let document = parse("<r><a><aa><left/></aa></a><b><bb><right/></bb></b></r>");
        let nodes: Vec<_> = iter::once(document.root().as_node())
            .chain(document.root().as_node().descendants())
            .collect();
        for (left_rank, left) in nodes.iter().enumerate() {
            for (right_rank, right) in nodes.iter().enumerate() {
                assert_eq!(
                    document
                        .structural_document_order(left.handle().index(), right.handle().index()),
                    left_rank.cmp(&right_rank)
                );
            }
        }
        let mut document = parse("<r xmlns:p='urn:p' xmlns:q='urn:q' a='1' b='2'><a/><b/></r>");
        let parent = document.document_element().unwrap().as_node().handle();
        let expected_namespaces: Vec<_> = document
            .resolve(parent)
            .unwrap()
            .namespace_nodes()
            .map(|node| node.handle().index())
            .collect();
        let mut actual = Vec::new();
        document.push_namespace_segment(parent.index(), &mut actual);
        assert_eq!(actual, expected_namespaces);
        for (category, chain) in [
            document
                .resolve(parent)
                .unwrap()
                .namespace_nodes()
                .map(crate::dom::NodeRef::handle)
                .collect::<Vec<_>>(),
            document
                .resolve(parent)
                .unwrap()
                .attribute_nodes()
                .map(crate::dom::NodeRef::handle)
                .collect(),
            document.cursor_children(parent).collect(),
        ]
        .into_iter()
        .enumerate()
        {
            for (rank, node) in chain.into_iter().enumerate() {
                assert_eq!(
                    document.local_rank_in_parent(parent.index(), node.index()),
                    (u8::try_from(category).unwrap(), rank)
                );
            }
        }
        document.materialize_namespace_nodes().unwrap();
        let run = document
            .scope_ns
            .get(&NodeIndex::new(u32::try_from(parent.index()).unwrap()))
            .unwrap();
        for (rank, node) in run.indices().enumerate() {
            assert_eq!(
                document.local_rank_in_parent(parent.index(), node.get() as usize),
                (0, rank)
            );
        }
    }

    #[test]
    fn indexed_descendants_exclude_following_siblings_and_keep_exact_attribute_counts() {
        let document = parse("<r><a x='1'><aa/>text</a><b/></r>");
        let a = document
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .as_node();
        let expected: Vec<_> = a.children().map(|node| node.handle().index()).collect();
        let mut actual = Vec::new();
        document.local_for_each_descendant(a.handle().index(), &mut |node| actual.push(node));
        assert_eq!(actual, expected);
        let expected: Vec<_> = document
            .root()
            .as_node()
            .descendants()
            .map(|node| {
                (
                    node.handle().storage_index(),
                    node.attribute_nodes().count(),
                )
            })
            .collect();
        let mut actual = Vec::new();
        #[cfg(feature = "std")]
        let ((), work) = campaign_work::observe(|| {
            document.local_for_each_descendant_with_attribute_count(0, &mut |node, count| {
                actual.push((node, count));
            });
        });
        #[cfg(not(feature = "std"))]
        document.local_for_each_descendant_with_attribute_count(0, &mut |node, count| {
            actual.push((node, count))
        });
        assert_eq!(actual, expected);
        #[cfg(feature = "std")]
        assert_eq!(work.get(&Work::NativeDescendantRangeSearch), None);
    }

    #[test]
    fn native_byte_serialization_keeps_the_optimized_path_for_containers_and_scalars() {
        let document = parse("<r><a>text</a><!--comment--></r>");
        let options = crate::stream::WriterOptions::default().with_write_declaration(false);
        for (node, expected) in [
            (
                document.root().as_node(),
                "<r><a>text</a><!--comment--></r>",
            ),
            (
                document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .next()
                    .unwrap()
                    .as_node(),
                "<a>text</a>",
            ),
            (
                document
                    .document_element()
                    .unwrap()
                    .as_node()
                    .children()
                    .last()
                    .unwrap(),
                "<!--comment-->",
            ),
        ] {
            let actual = document
                .local_to_bytes(node.handle().index(), &options)
                .expect("native writer available")
                .unwrap();
            assert_eq!(actual, expected.as_bytes());
        }
    }

    #[test]
    fn temporary_ranking_admits_the_boundary_but_declines_disproportionate_arena_scans() {
        for (rows, admitted) in [(31, true), (32, true), (33, false)] {
            let document = parse(&format!("<r>{}</r>", "<a/>".repeat(rows - 3)));
            assert_eq!(document.nodes.len(), rows);
            let root = document.root_handle().as_node();
            let last = document.node_handle(u32::try_from(rows - 1).unwrap());
            let mut handles = [last, root];
            assert_eq!(
                document.sort_by_temporary_ranks(&mut handles, true),
                admitted
            );
            assert_eq!(handles, if admitted { [root, last] } else { [last, root] });
        }
    }

    #[test]
    #[cfg(feature = "std")]
    fn intact_and_warm_cached_sorts_avoid_rank_rebuilds_and_exclusive_locks() {
        let mut document = parse("<r><a/><b/></r>");
        let mut handles = [document.node_handle(4), document.node_handle(0)];
        let (sorted, work) = campaign_work::observe(|| {
            NodeStorage::local_sort_document_order(&document, &mut handles)
        });
        assert!(sorted);
        assert_eq!(work.get(&Work::NativeRankBuild), None);
        let detached = document.create_element_handle("detached").unwrap();
        let ranks = document.local_order_ranks();
        *document
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Some(ranks);
        let mut handles = [
            detached,
            document.node_handle(IMPLICIT_XML_NS),
            document.node_handle(0),
        ];
        let (sorted, work) =
            campaign_work::observe(|| document.sort_by_order_ranks(&mut handles, true));
        assert!(sorted);
        assert_eq!(
            handles,
            [
                document.node_handle(0),
                detached,
                document.node_handle(IMPLICIT_XML_NS)
            ]
        );
        assert_eq!(work.get(&Work::NativeRankWrite), None);
        assert_eq!(work.get(&Work::NativeRankBuild), None);
    }

    #[test]
    #[cfg(feature = "std")]
    fn stale_rank_lengths_are_rebuilt_and_main_tree_gap_stays_before_detached_trees() {
        let mut document = parse("<r><a/></r>");
        let old_ranks = document.local_order_ranks();
        let detached = document.create_element_handle("detached").unwrap();
        let appended = document.create_element_handle("appended").unwrap();
        *document
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Some(old_ranks);
        let implicit = document.node_handle(IMPLICIT_XML_NS);
        let mut handles = [implicit, detached, document.node_handle(0)];
        assert!(document.sort_by_order_ranks(&mut handles, true));
        assert_eq!(handles, [document.node_handle(0), detached, implicit]);
        {
            let read = document
                .order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            let ranks = read.as_ref().unwrap();
            assert!(ranks.rank(detached.index()).unwrap() >= ranks.tree_end());
            assert!(ranks.rank(appended.index()).unwrap() >= ranks.tree_end());
            for node in document.root().as_node().descendants() {
                assert!(ranks.rank(node.handle().index()).unwrap() < ranks.tree_end());
            }
        }
        let parent = document.document_element_handle().unwrap().as_node();
        document.append_child(parent, appended);
        let mut handles = [detached, appended, parent];
        assert!(NodeStorage::local_sort_document_order(
            &document,
            &mut handles
        ));
        assert_eq!(handles, [parent, appended, detached]);
        assert_eq!(
            document.structural_document_order(appended.index(), detached.index()),
            Ordering::Less
        );
    }

    #[test]
    #[cfg(feature = "xpath")]
    fn indexed_noncontainers_return_a_complete_empty_result_not_a_fallback_request() {
        let document = parse("<r xmlns:p='urn:p' a='value'><r/></r>");
        let _ = document.element_name_rows();
        let name = document.interner.get("r").unwrap();
        let element = document.document_element().unwrap().as_node();
        for node in element.attribute_nodes().chain(element.namespace_nodes()) {
            let result = document
                .local_descendant_elements_named(node.handle().index(), name, true)
                .expect("native index answers noncontainer queries");
            assert_eq!(result.count(), 0);
        }
    }

    #[test]
    #[cfg(feature = "readonly-dom")]
    fn materialized_namespace_rows_never_become_native_copy_count_hints() {
        let mut document = parse("<r xmlns:p='urn:p'><p:a/><b/></r>");
        assert!(document.local_copy_capacity().is_some());
        document.materialize_namespace_nodes().unwrap();
        assert!(!document.scope_ns.is_empty());
        assert!(document.local_copy_capacity().is_none());
        let copy = crate::dom::ReadOnlyDocument::from_document(&document).unwrap();
        assert_eq!(
            copy.to_xml_string().unwrap(),
            "<r xmlns:p=\"urn:p\"><p:a></p:a><b></b></r>"
        );
    }

    #[test]
    #[cfg(all(feature = "internal-bench", feature = "std"))]
    fn benchmark_ordering_checks_both_owners_and_keeps_implicit_xml_last() {
        let document = parse("<r><a/></r>");
        let foreign = Document::new().unwrap().root_handle().as_node();
        let root = document.root_handle().as_node();
        panic::catch_unwind(panic::AssertUnwindSafe(|| {
            document.bench_structural_document_order(foreign, root);
        }))
        .expect_err("foreign ordering handles must be rejected");
        let element = document.document_element_handle().unwrap().as_node();
        let implicit = document.node_handle(IMPLICIT_XML_NS);
        let mut handles = [implicit, element, root];
        document.bench_no_std_sort_document_order(&mut handles);
        assert_eq!(handles, [root, element, implicit]);
    }
}
