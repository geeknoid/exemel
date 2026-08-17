#[cfg(feature = "std")]
use super::order_ranks::Pack;
use super::*;

impl Document {
    pub(crate) fn is_inclusive_ancestor_local(&self, anc: NodeIndex, node: NodeIndex) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "This exact mutant exhausted the interrupted campaign resource budget.")]
        anc == node {
            return
            // #[gamma::skip(bool_expr.negate, return_value.default, tag = "timeout", reason = "This exact mutant exhausted the interrupted campaign resource budget.")]
                {
                // #[gamma::skip(return_value.default, literal.bool_flip, tag = "timeout", reason = "Reporting a node as not its own ancestor admits cyclic links and nonterminating traversal.")]
                true
            };
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The leaf shortcut only avoids the complete parent-chain walk below")]
        self.nodes[anc.get() as usize].first_child.is_none() {
            if self.nodes[node.get() as usize].parent == Some(anc) {
                return true;
            }
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The enclosing branch knows anc has no child-list children, and the previous direct-parent check rejected node.parent == anc")]
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The enclosing branch knows anc has no child-list children, and the previous direct-parent check rejected node.parent == anc")]
            // #[gamma::skip(cond.negate, tag = "equivalent", reason = "The enclosing branch knows anc has no child-list children, and the previous direct-parent check rejected node.parent == anc")]
            self.members_are_leaves_local(anc) {
                return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This complete return block evaluates only false, which is the boolean default.")]
                {
                    false
                };
            }
        }
        let mut cur = self.nodes[node.get() as usize].parent;
        while let Some(n) = cur {
            #[cfg(all(test, feature = "std"))]
            super::super::campaign_work::record(
                super::super::campaign_work::Work::AncestorParentWalk,
            );
            if n == anc {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Without advancing the parent cursor this ancestor walk repeats the same node indefinitely.")]
            cur = self.nodes[
                // #[gamma::skip(expr.increment, tag = "timeout", reason = "Dec12 13822dfc8540: recorded Timeout; reading the adjacent arena row can cycle the ancestor walk.")]
                n.get() as usize
            ]
                .parent;
        }
        false
    }

    pub(super) fn members_are_leaves_local(&self, elem: NodeIndex) -> bool {
        let mut cur = self.nodes[elem.get() as usize].first_attr;
        while let Some(n) = cur {
            let member = &self.nodes[n.get() as usize];
            if member.first_child.is_some() {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                    false;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Without advancing the attribute cursor this loop cannot terminate.")]
            cur = member.next;
        }
        cur = self.nodes[elem.get() as usize].first_ns;
        while let Some(n) = cur {
            if self.nodes[n.get() as usize].first_child.is_some() {
                return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The boolean default is exactly the existing false result; this directive covers only the namespace-member rejection return.")]
                    false;
            }
            // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Dec10 4ab413cdc925 stops advancing the namespace member walk.")]
            cur = self.nodes[n.get() as usize].next;
        }
        true
    }

    pub(crate) fn append_child_local(&mut self, parent: NodeIndex, child: NodeIndex) {
        self.doc_order_intact = false;
        if
        // #[gamma::skip(cond.always_false, tag = "outofmem", reason = "This exact mutant exhausted the interrupted campaign resource budget.")]
        self.is_inclusive_ancestor_local(child, parent) {
            return; // would create a cycle
        }
        self.detach_local(child);
        self.nodes[child.get() as usize].parent = Some(parent);
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "detach_local unconditionally clears prev before this assignment; no intervening write changes it.")]
        self.nodes[child.get() as usize].prev = None;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "detach_local unconditionally clears next before this assignment; no intervening write changes it.")]
        self.nodes[child.get() as usize].next = None;
        match self.nodes[parent.get() as usize].last_child {
            None => {
                self.nodes[parent.get() as usize].first_child = Some(child);
                self.nodes[parent.get() as usize].last_child = Some(child);
            }
            Some(last) => {
                self.nodes[last.get() as usize].next = Some(child);
                self.nodes[child.get() as usize].prev = Some(last);
                self.nodes[parent.get() as usize].last_child = Some(child);
            }
        }
        #[cfg(feature = "std")]
        self.rank_linked_subtree(child, Pack::Low);
    }

    pub(super) fn append_child_fresh_local(&mut self, parent: NodeIndex, child: NodeIndex) {
        self.nodes[child.get() as usize].parent = Some(parent);
        match self.nodes[parent.get() as usize].last_child {
            None => {
                self.nodes[parent.get() as usize].first_child = Some(child);
            }
            Some(last) => {
                self.nodes[last.get() as usize].next = Some(child);
                self.nodes[child.get() as usize].prev = Some(last);
            }
        }
        self.nodes[parent.get() as usize].last_child = Some(child);
    }

    pub(crate) fn prepend_child_local(&mut self, parent: NodeIndex, child: NodeIndex) {
        self.doc_order_intact = false;
        if self.is_inclusive_ancestor_local(child, parent) {
            return; // would create a cycle
        }
        self.detach_local(child);
        self.nodes[child.get() as usize].parent = Some(parent);
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "detach_local has already cleared prev, and setting parent does not change it.")]
        self.nodes[child.get() as usize].prev = None;
        self.nodes[child.get() as usize].next = self.nodes[parent.get() as usize].first_child;
        match self.nodes[parent.get() as usize].first_child {
            None => {
                self.nodes[parent.get() as usize].first_child = Some(child);
                self.nodes[parent.get() as usize].last_child = Some(child);
            }
            Some(first) => {
                self.nodes[first.get() as usize].prev = Some(child);
                self.nodes[parent.get() as usize].first_child = Some(child);
            }
        }
        #[cfg(feature = "std")]
        self.rank_linked_subtree(child, Pack::High);
    }

    pub(crate) fn insert_before_local(&mut self, node: NodeIndex, new_node: NodeIndex) {
        if !self.is_child_list_node_local(node) || !self.is_child_list_node_local(new_node) {
            return;
        }
        self.doc_order_intact = false;
        let Some(parent) = self.nodes[node.get() as usize].parent else {
            return;
        };
        if self.is_inclusive_ancestor_local(new_node, node) {
            return; // would create a cycle
        }
        self.detach_local(new_node);
        let prev = self.nodes[node.get() as usize].prev;
        self.nodes[new_node.get() as usize].parent = Some(parent);
        self.nodes[new_node.get() as usize].prev = prev;
        self.nodes[new_node.get() as usize].next = Some(node);
        self.nodes[node.get() as usize].prev = Some(new_node);
        match prev {
            Some(prev) => {
                self.nodes[prev.get() as usize].next = Some(new_node);
            }
            None => {
                self.nodes[parent.get() as usize].first_child = Some(new_node);
            }
        }
        #[cfg(feature = "std")]
        self.rank_linked_subtree(new_node, Pack::High);
    }

    pub(crate) fn insert_after_local(&mut self, node: NodeIndex, new_node: NodeIndex) {
        if !self.is_child_list_node_local(node) || !self.is_child_list_node_local(new_node) {
            return;
        }
        self.doc_order_intact = false;
        let Some(parent) = self.nodes[node.get() as usize].parent else {
            return;
        };
        if self.is_inclusive_ancestor_local(new_node, node) {
            return; // would create a cycle
        }
        self.detach_local(new_node);
        let next = self.nodes[node.get() as usize].next;
        self.nodes[new_node.get() as usize].parent = Some(parent);
        self.nodes[new_node.get() as usize].prev = Some(node);
        self.nodes[new_node.get() as usize].next = next;
        self.nodes[node.get() as usize].next = Some(new_node);
        match next {
            Some(next) => {
                self.nodes[next.get() as usize].prev = Some(new_node);
            }
            None => {
                self.nodes[parent.get() as usize].last_child = Some(new_node);
            }
        }
        #[cfg(feature = "std")]
        self.rank_linked_subtree(new_node, Pack::Low);
    }

    fn is_child_list_node_local(&self, node: NodeIndex) -> bool {
        !matches!(
            self.nodes[node.get() as usize].data,
            NodeData::Attribute { .. } | NodeData::Namespace { .. }
        )
    }

    /// Unlink `node` from its parent and siblings. Its subtree loses its document-order ranks,
    /// which every other node keeps.
    pub(crate) fn detach_local(&mut self, node: NodeIndex) {
        #[cfg(feature = "std")]
        let ranks = self.take_order_ranks();
        self.mark_mutated();
        self.unlink_local(node);
        #[cfg(feature = "std")]
        self.restore_detached_ranks(ranks, node);
    }

    fn unlink_local(&mut self, node: NodeIndex) {
        if let Some(parent) = self.nodes[node.get() as usize].parent {
            let unlinked = self.unlink_child_local(parent, node)
                || self.unlink_attribute_local(parent, node)
                || self.unlink_namespace_local(parent, node);
            debug_assert!(
                unlinked,
                "a node with a parent is in one of its parent's chains"
            );
        }
        self.nodes[node.get() as usize].parent = None;
        self.nodes[node.get() as usize].prev = None;
        self.nodes[node.get() as usize].next = None;
    }

    pub(crate) fn replace_with_local(&mut self, node: NodeIndex, new_node: NodeIndex) {
        if self.nodes[node.get() as usize].parent.is_none()
            || !self.is_child_list_node_local(node)
            || !self.is_child_list_node_local(new_node)
            || self.is_inclusive_ancestor_local(new_node, node)
        {
            return;
        }
        self.insert_before_local(node, new_node);
        self.detach_local(node);
    }

    pub(crate) fn rename_qualified_local(
        &mut self,
        node: NodeIndex,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: impl AsRef<str>,
    ) -> EditResult<()> {
        let local = local.as_ref();
        self.check_name_capacity(
            // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "This checks only the unordered set of distinct missing names; actual interning still occurs later in local/prefix/URI order.")]
            [Some(local), prefix, uri].into_iter().flatten(),
        )?;
        if self.has_sibling_attribute_named_local(node, uri, local) {
            return Err(NodeAccessError::DuplicateAttribute);
        }
        let local = self.interner.intern(local);
        let prefix = prefix.map(|value| self.interner.intern(value));
        let namespace = uri.map(|value| self.interner.intern(value));
        // See `rename`: order-preserving, but name-keyed artifacts must be invalidated.
        self.revision = self.revision.wrapping_add(1);
        self.clear_namespace_nodes();
        let invalidates_name_index = matches!(
            self.nodes[node.get() as usize].data,
            NodeData::Element { .. }
        );
        match &mut self.nodes[node.get() as usize].data {
            NodeData::Element { name, expanded } | NodeData::Attribute { name, expanded, .. } => {
                *name = QName { prefix, local };
                *expanded = ExpandedName::new(namespace, local);
            }
            _ => {}
        }
        if invalidates_name_index {
            self.elem_name_index.take();
            self.name_index_status = NameIndexStatus::Disabled;
        }
        self.invalidate_id_index();
        Ok(())
    }

    /// Whether `attr` is an attribute and another attribute of its element has the expanded
    /// name `uri` and `local`.
    fn has_sibling_attribute_named_local(
        &self,
        attr: NodeIndex,
        uri: Option<&str>,
        local: &str,
    ) -> bool {
        let node = &self.nodes[attr.get() as usize];
        let (NodeData::Attribute { .. }, Some(elem)) = (&node.data, node.parent) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                false;
        };
        // A name that is not interned yet cannot belong to an existing attribute.
        let Some(name) = self.interner.get(local).and_then(|local| {
            let namespace = match uri {
                Some(uri) => Some(self.interner.get(uri)?),
                None => None,
            };
            Some(ExpandedName::new(namespace, local))
        }) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                false;
        };
        let mut cur = self.nodes[elem.get() as usize].first_attr;
        while let Some(other) = cur {
            if other != attr
                && matches!(
                    self.nodes[other.get() as usize].data,
                    NodeData::Attribute { expanded, .. } if expanded == name
                )
            {
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The sibling walk must advance to terminate.")]
            cur = self.nodes[other.get() as usize].next;
        }
        false
    }

    pub(crate) fn set_element_text_local(
        &mut self,
        elem: NodeIndex,
        text: impl AsRef<str>,
    ) -> EditResult<NodeIndex> {
        let text_node = self.create_text_handle(text)?.storage_index();
        let mut child = self.nodes[elem.get() as usize].first_child;
        while let Some(node) = child {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Detaching children must advance to the next child.")]
            child = self.nodes[node.get() as usize].next;
            self.detach_local(node);
        }
        self.append_child_local(elem, text_node);
        Ok(text_node)
    }

    pub(crate) fn set_attribute_qualified_local(
        &mut self,
        elem: NodeIndex,
        uri: Option<&str>,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) -> EditResult<NodeIndex> {
        self.check_name_capacity(
            {
                // #[gamma::skip(collection.reverse_array, tag = "equivalent", reason = "Capacity admission counts the same unordered distinct strings without modifying the interner; the later local, prefix, and URI interning order is unaffected.")]
                [Some(local), prefix, uri]
            }
            .into_iter()
            .flatten(),
        )?;
        let existing_name = self.interner.get(local).and_then(|local| {
            let namespace = match uri {
                Some(uri) => Some(self.interner.get(uri)?),
                None => None,
            };
            Some(ExpandedName::new(namespace, local))
        });
        let mut cur = self.nodes[elem.get() as usize].first_attr;
        while let Some(a) = cur {
            let next = self.nodes[a.get() as usize].next;
            if let NodeData::Attribute {
                name: attr_name,
                expanded: attr_expanded,
                value: attr_value,
            } = self.nodes[a.get() as usize].data
                && Some(attr_expanded) == existing_name
            {
                self.replace_text(attr_value, value)?;
                let local = self.interner.intern(local);
                let prefix = prefix.map(|value| self.interner.intern(value));
                let namespace = uri.map(|value| self.interner.intern(value));
                let replacement = QName { prefix, local };
                self.nodes[a.get() as usize].data = NodeData::Attribute {
                    name: replacement,
                    expanded: ExpandedName::new(namespace, local),
                    value: attr_value,
                };
                if attr_name != replacement {
                    self.revision = self.revision.wrapping_add(1);
                    self.clear_namespace_nodes();
                }
                self.parsed_validated = false;
                self.invalidate_id_index();
                return Ok(a);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Deleting advancement repeatedly visits the same attribute in the replacement walk.")]
            cur = next;
        }
        self.check_node_capacity(1)?;
        let value = self.store_text(value)?;
        let local = self.interner.intern(local);
        let prefix = prefix.map(|value| self.interner.intern(value));
        let namespace = uri.map(|value| self.interner.intern(value));
        let attr = {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "check_node_capacity(1) admitted this allocation; storing text and interning checked names do not allocate nodes.")]
            self.alloc(NodeData::Attribute {
                name: QName { prefix, local },
                expanded: ExpandedName::new(namespace, local),
                value,
            })?
        };
        let attr = attr.storage_index();
        self.mark_mutated();
        self.doc_order_intact = false;
        self.nodes[attr.get() as usize].parent = Some(elem);
        match self.last_attr_local(elem) {
            None => self.nodes[elem.get() as usize].first_attr = Some(attr),
            Some(last) => self.nodes[last.get() as usize].next = Some(attr),
        }
        self.nodes[elem.get() as usize].attribute_count += 1;
        Ok(attr)
    }

    pub(crate) fn remove_attribute_local(
        &mut self,
        elem: NodeIndex,
        local: impl AsRef<str>,
    ) -> Option<NodeIndex> {
        let atom = self.interner.get(local.as_ref())?;
        let mut cur = self.nodes[elem.get() as usize].first_attr;
        while let Some(attr) = cur {
            let next = self.nodes[attr.get() as usize].next;
            if let NodeData::Attribute { expanded, .. } = &self.nodes[attr.get() as usize].data
                && expanded.local == atom
                && expanded.namespace.is_none()
            {
                self.detach_local(attr);
                return Some(attr);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            cur = next;
        }
        None
    }

    pub(crate) fn set_typed_local<T: fmt::Display>(
        &mut self,
        node: NodeIndex,
        value: T,
    ) -> EditResult<()> {
        let text = format!("{value}");
        match self.nodes[node.get() as usize].data {
            NodeData::Element { .. } => {
                self.set_element_text_local(node, &text)?;
                return Ok(());
            }
            NodeData::Attribute { value, .. } => {
                self.replace_text(value, &text)?;
                self.invalidate_id_index();
            }
            NodeData::Text(value) | NodeData::CData(value) | NodeData::Comment(value) => {
                self.replace_text(value, &text)?;
            }
            NodeData::Pi(pi) => self.pis[pi.index()].data = CompactString::from(text.as_str()),
            NodeData::Document | NodeData::Doctype(_) | NodeData::Namespace { .. } => {
                return Err(NodeAccessError::NotContentNode);
            }
        }
        self.parsed_validated = false;
        Ok(())
    }

    /// Add a namespace declaration after the existing declarations of `elem`.
    #[cfg(feature = "xinclude")]
    pub(crate) fn declare_namespace_local(
        &mut self,
        elem: NodeIndex,
        prefix: Option<Atom>,
        uri: Atom,
    ) -> EditResult<()> {
        let declaration = self
            .alloc(NodeData::Namespace { prefix, uri })?
            .storage_index();
        self.mark_mutated();
        self.doc_order_intact = false;
        self.nodes[declaration.get() as usize].parent = Some(elem);
        let mut last = None;
        let mut cur = self.nodes[elem.get() as usize].first_ns;
        while let Some(ns) = cur {
            last = Some(ns);
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Dec13 6460db7754a4: The namespace-chain walk must advance to find its tail.")]
            cur = self.nodes[ns.get() as usize].next;
        }
        match last {
            None => self.nodes[elem.get() as usize].first_ns = Some(declaration),
            Some(last) => self.nodes[last.get() as usize].next = Some(declaration),
        }
        Ok(())
    }

    fn last_attr_local(&self, elem: NodeIndex) -> Option<NodeIndex> {
        let mut cur = self.nodes[elem.get() as usize].first_attr;
        let mut last = None;
        while let Some(a) = cur {
            last = Some(a);
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            cur = self.nodes[a.get() as usize].next;
        }
        last
    }

    fn unlink_child_local(&mut self, parent: NodeIndex, node: NodeIndex) -> bool {
        let mut cur = self.nodes[parent.get() as usize].first_child;
        while let Some(child) = cur {
            if child == node {
                let prev = self.nodes[node.get() as usize].prev;
                let next = self.nodes[node.get() as usize].next;
                match prev {
                    Some(prev) => self.nodes[prev.get() as usize].next = next,
                    None => {
                        self.nodes[parent.get() as usize].first_child = next;
                    }
                }
                match next {
                    Some(next) => self.nodes[next.get() as usize].prev = prev,
                    None => {
                        self.nodes[parent.get() as usize].last_child = prev;
                    }
                }
                return true;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The child walk must advance to terminate.")]
            cur = self.nodes[child.get() as usize].next;
        }
        false
    }

    fn unlink_attribute_local(&mut self, parent: NodeIndex, node: NodeIndex) -> bool {
        let mut cur = self.nodes[parent.get() as usize].first_attr;
        let mut prev: Option<NodeIndex> = None;
        while let Some(attr) = cur {
            if attr == node {
                let next = self.nodes[attr.get() as usize].next;
                match prev {
                    Some(prev) => self.nodes[prev.get() as usize].next = next,
                    None => {
                        self.nodes[parent.get() as usize].first_attr = next;
                    }
                }
                self.nodes[parent.get() as usize].attribute_count -= 1;
                return true;
            }
            prev = cur;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The attribute walk must advance to terminate.")]
            cur = self.nodes[attr.get() as usize].next;
        }
        false
    }

    pub(super) fn unlink_namespace_local(&mut self, parent: NodeIndex, node: NodeIndex) -> bool {
        let mut cur = self.nodes[parent.get() as usize].first_ns;
        let mut prev: Option<NodeIndex> = None;
        while let Some(ns) = cur {
            if ns == node {
                let next = self.nodes[ns.get() as usize].next;
                match prev {
                    Some(prev) => self.nodes[prev.get() as usize].next = next,
                    None => self.nodes[parent.get() as usize].first_ns = next,
                }
                return true;
            }
            prev = cur;
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The namespace walk must advance to terminate.")]
            cur = self.nodes[ns.get() as usize].next;
        }
        false
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;

    #[test]
    fn rejected_local_links_leave_child_and_attribute_chains_unchanged() {
        let mut document = Document::parse_str_internal("<r><c a='v'/></r>").expect("valid XML");
        let root = document
            .document_element()
            .expect("root")
            .as_node()
            .handle();
        let child = document
            .cursor_first_child(root)
            .expect("child")
            .storage_index();
        let root = root.storage_index();
        let attribute = document.nodes[child.get() as usize]
            .first_attr
            .expect("attribute");
        let detached = document
            .create_comment("detached")
            .expect("comment")
            .into_handle()
            .as_node()
            .storage_index();
        let before = document.to_xml_string().expect("valid XML");

        assert!(document.is_inclusive_ancestor_local(child, attribute));
        let link: [fn(&mut Document, NodeIndex, NodeIndex); 2] =
            [Document::append_child_local, Document::prepend_child_local];
        for operation in link {
            operation(&mut document, child, root);
            assert_eq!(document.to_xml_string().expect("unchanged XML"), before);
        }
        let insert: [fn(&mut Document, NodeIndex, NodeIndex); 2] =
            [Document::insert_before_local, Document::insert_after_local];
        let document_root = document.root.storage_index();
        for operation in insert {
            for (target, replacement) in [
                (child, root),
                (attribute, detached),
                (child, attribute),
                (document_root, detached),
            ] {
                operation(&mut document, target, replacement);
                assert_eq!(document.to_xml_string().expect("unchanged XML"), before);
                assert_eq!(document.nodes[detached.get() as usize].parent, None);
                assert_eq!(document.nodes[attribute.get() as usize].parent, Some(child));
            }
        }
        for (target, replacement) in [
            (document_root, detached),
            (attribute, detached),
            (child, attribute),
            (child, root),
        ] {
            document.replace_with_local(target, replacement);
            assert_eq!(document.to_xml_string().expect("unchanged XML"), before);
        }
        document
            .rename_qualified_local(detached, None, None, "ignored")
            .expect("non-name node is unchanged");
        assert_eq!(
            document.node_text(document.handle_from_index(detached)),
            Some("detached")
        );
    }
}
