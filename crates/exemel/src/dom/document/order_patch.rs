use super::order_ranks::Pack;
use super::*;

#[cfg(all(test, feature = "std"))]
mod campaign_tests {
    #![expect(clippy::unwrap_used, reason = "regression assertions")]

    use super::*;

    fn parse() -> Document {
        Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/></r>",
        ))
        .unwrap()
    }

    fn warm(doc: &mut Document) {
        let ranks = doc.local_order_ranks();
        *doc.order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Some(ranks);
    }

    fn cached(doc: &Document, node: NodeHandle) -> Option<u32> {
        doc.order_ranks
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|ranks| ranks.rank(node.index()))
    }

    #[test]
    fn the_namespace_tail_of_a_leaf_is_followed_by_its_actual_sibling() {
        let doc = parse();
        let root = doc.document_element_handle().unwrap().as_node();
        let first = doc.cursor_first_child(root).unwrap();
        let second = doc.cursor_next_sibling(first).unwrap();
        assert!(
            matches!(doc.following_namespaces(first.index()), Following::Node(next) if next == second.index())
        );
    }

    #[test]
    fn prepending_before_an_unranked_fragment_child_drops_the_cache() {
        let mut doc = parse();
        let fragment = doc.create_element_handle("fragment").unwrap();
        let first = doc.create_element_handle("first").unwrap();
        warm(&mut doc);
        doc.append_child(fragment, first);
        assert_eq!(cached(&doc, first), None);
        let before = doc.create_element_handle("before").unwrap();
        doc.prepend_child(fragment, before);
        assert!(
            doc.order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        assert_eq!(doc.document_order(before, first), Ordering::Less);
    }

    #[test]
    fn new_attached_nodes_outside_the_subtree_require_a_rebuild() {
        let mut doc = parse();
        let root = doc.document_element_handle().unwrap().as_node();
        let mut snapshot = doc.local_order_ranks();
        let a = doc.create_element_handle("new_a").unwrap();
        let b = doc.create_element_handle("new_b").unwrap();
        doc.append_child(root, a);
        doc.prepend_child(root, b);
        assert!(!doc.rank_subtree(&mut snapshot, b.index(), Pack::Low));
    }

    #[test]
    fn attaching_to_an_unranked_parent_unranks_the_whole_child_subtree() {
        let mut doc = parse();
        let root = doc.document_element_handle().unwrap().as_node();
        let parent = doc.cursor_children(root).next().unwrap();
        let child = doc.create_element_handle("new").unwrap();
        warm(&mut doc);
        assert!(cached(&doc, child).is_some());
        doc.detach(parent);
        assert!(cached(&doc, parent).is_none());
        doc.append_child(parent, child);
        assert!(
            doc.order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
        );
        assert_eq!(cached(&doc, child), None);
        assert!(cached(&doc, root).is_some());
    }

    #[test]
    fn fragment_tail_is_unranked_and_an_unranked_predecessor_drops_the_cache() {
        let mut doc = parse();
        let fragment = doc.create_element_handle("fragment").unwrap();
        let first = doc.create_element_handle("first").unwrap();
        warm(&mut doc);
        assert!(cached(&doc, fragment).is_some());
        doc.append_child(fragment, first);
        assert!(
            doc.order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_some()
        );
        assert_eq!(cached(&doc, first), None);
        let second = doc.create_element_handle("second").unwrap();
        doc.append_child(fragment, second);
        assert!(
            doc.order_ranks
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .is_none()
        );
        assert_eq!(doc.document_order(first, second), Ordering::Less);
    }

    #[test]
    fn repeated_insertions_retain_the_gapped_cache() {
        let mut doc = parse();
        let root = doc.document_element_handle().unwrap().as_node();
        let b = doc.cursor_children(root).nth(1).unwrap();
        warm(&mut doc);
        for _ in 0..12 {
            let new = doc.create_element_handle("new").unwrap();
            doc.insert_before(b, new);
            assert!(
                doc.order_ranks
                    .read()
                    .unwrap_or_else(PoisonError::into_inner)
                    .is_some()
            );
            assert_eq!(doc.document_order(new, b), Ordering::Less);
        }
    }

    #[test]
    fn subtree_tail_descends_past_a_members_attributes_to_its_last_child() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a><leaf attr='v'><deep/></leaf></a><b/></r>",
        ))
        .unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        let a = document.cursor_first_child(root).unwrap();
        let leaf = document.cursor_first_child(a).unwrap();
        let deep = document.cursor_first_child(leaf).unwrap();
        assert_eq!(document.subtree_last(a.index()), deep.index());
    }

    #[test]
    fn namespace_ranking_fills_missing_slots_and_preserves_sibling_boundaries() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p'><a/><b/></r>",
        ))
        .unwrap();
        document.materialize_namespace_nodes().unwrap();
        let mut ranks = document.local_order_ranks();
        let mut namespace_slots = Vec::new();
        for &element in document.scope_ns.keys() {
            document.push_namespace_segment(element.get() as usize, &mut namespace_slots);
        }
        for &namespace in &namespace_slots {
            ranks.unrank(namespace);
        }
        assert!(document.rank_namespace_segments(&mut ranks));
        for namespace in namespace_slots {
            assert!(ranks.rank(namespace).is_some());
        }
        document.assert_ranks_match_rebuild(&ranks);
    }

    #[test]
    fn namespace_ranking_reports_crowding_and_unranks_members_of_incomplete_scopes() {
        let mut document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r xmlns:p='urn:p' a='v'/>",
        ))
        .unwrap();
        document.materialize_namespace_nodes().unwrap();
        let root = document.document_element_handle().unwrap().as_node();
        let attribute = document.nodes[root.index()].first_attr.unwrap().get() as usize;
        let mut crowded = OrderRanks::dense_for_test(document.nodes.len());
        crowded.assign(root.index(), 100);
        crowded.assign(attribute, 101);
        assert!(!document.rank_namespace_segments(&mut crowded));

        for missing in [root.index(), attribute] {
            let mut ranks = document.local_order_ranks();
            ranks.unrank(missing);
            assert!(document.rank_namespace_segments(&mut ranks));
            let mut segment = Vec::new();
            document.push_namespace_segment(root.index(), &mut segment);
            assert_eq!(segment.len(), 3);
            for namespace in segment {
                assert_eq!(ranks.rank(namespace), None);
            }
        }
    }
}

/// Where the document-order walk past a subtree ends.
enum Following {
    /// The first node after the subtree.
    Node(usize),
    /// Nothing follows the subtree in the tree rooted at this node.
    End(usize),
}

impl Document {
    /// Take the order ranks out of the cache ahead of an edit whose invalidation would drop them,
    /// first detaching the materialized namespace nodes, which leaves those unranked.
    pub(super) fn take_order_ranks(&mut self) -> Option<OrderRanks> {
        self.clear_namespace_nodes();
        self.order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Put `ranks` back after `node` has been detached, leaving its subtree unranked.
    pub(super) fn restore_detached_ranks(&mut self, ranks: Option<OrderRanks>, node: NodeIndex) {
        let Some(mut ranks) = ranks else {
            return;
        };
        for member in self.order_subtree(node.get() as usize) {
            ranks.unrank(member);
        }
        self.store_order_ranks(ranks);
    }

    /// Rank the subtree just linked at `node` between its neighbours, packing it toward `pack`, or
    /// drop the ranks when there is no room or a neighbour is unranked.
    pub(super) fn rank_linked_subtree(&mut self, node: NodeIndex, pack: Pack) {
        let Some(mut ranks) = self
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        else {
            return;
        };
        if self.rank_subtree(&mut ranks, node.get() as usize, pack) {
            self.store_order_ranks(ranks);
        }
    }

    fn store_order_ranks(&mut self, ranks: OrderRanks) {
        #[cfg(test)]
        self.assert_ranks_match_rebuild(&ranks);
        *self
            .order_ranks
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = Some(ranks);
    }

    fn rank_subtree(&self, ranks: &mut OrderRanks, node: usize, pack: Pack) -> bool {
        let subtree = self.order_subtree(node);
        // Nodes allocated since the ranks were built are unranked from here on. That is right for
        // the moved subtree, which is ranked below, and for detached nodes, but any other attached
        // one would stay unranked until the next rebuild, so rebuild instead.
        let known = ranks.len();
        let new_in_subtree = subtree.iter().filter(|&&member| member >= known).count();
        let new_attached = self.nodes[known.min(self.nodes.len())..]
            .iter()
            .filter(|added| added.parent.is_some())
            .count();
        if new_in_subtree != new_attached {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This complete return block evaluates only false, which is the boolean default.")]
            {
                false
            };
        }
        ranks.extend_to(self.nodes.len());
        let parent = self.nodes[node]
            .parent
            .expect("a subtree is ranked right after it is linked under a parent")
            .get() as usize;
        if ranks.rank(parent).is_none() {
            for &member in &subtree {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Every public link first detaches and unranks the entire moved subtree, or links newly allocated nodes beyond the cached extent. Thus every subtree member here is already unranked; repeating unrank changes no rank.")]
                ranks.unrank(member);
            }
            return true;
        }
        let Some(after) = ranks.rank(self.order_predecessor(node, parent)) else {
            return
            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "This complete return block evaluates only false, which is the boolean default.")]
            {
                false
            };
        };
        let before = match self.following(node) {
            Following::Node(next) => match ranks.rank(next) {
                Some(rank) => rank,
                None => {
                    return
                    // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                    false;
                }
            },
            Following::End(0) => ranks.tree_end(),
            // The tail of another tree is bounded by the next tree's ranks, which are not worth
            // finding for a detached fragment.
            Following::End(_) => {
                for &member in &subtree {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "In the Following::End(nonzero) branch every subtree member has already been unranked by detach_local/take_order_ranks before a public link, or is newly allocated beyond the rank extent and initialized UNRANKED by extend_to")]
                    ranks.unrank(member);
                }
                return true;
            }
        };
        ranks.place(&subtree, after, before, pack)
    }

    /// Rank the namespace nodes of every element with materialized ones between the element and
    /// what follows them, or return `false` when one does not fit.
    pub(super) fn rank_namespace_segments(&self, ranks: &mut OrderRanks) -> bool {
        ranks.extend_to(self.nodes.len());
        let mut segment = Vec::new();
        for &element in self.scope_ns.keys() {
            let element = element.get() as usize;
            segment.clear();
            self.push_namespace_segment(element, &mut segment);
            let bounds = ranks.rank(element).and_then(|after| {
                let before = match self.following_namespaces(element) {
                    Following::Node(next) => ranks.rank(next)?,
                    Following::End(0) => ranks.tree_end(),
                    Following::End(_) => return None,
                };
                Some((after, before))
            });
            match bounds {
                Some((after, before)) => {
                    if !ranks.place(&segment, after, before, Pack::Adjacent) {
                        return
                            // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                            false;
                    }
                }
                None => {
                    for &node in &segment {
                        ranks.unrank(node);
                    }
                }
            }
        }
        #[cfg(test)]
        self.assert_ranks_match_rebuild(ranks);
        true
    }

    /// `node` and every node below it, in document order.
    fn order_subtree(&self, node: usize) -> Vec<usize> {
        let mut subtree = Vec::new();
        let mut work = vec![node];
        let mut children = Vec::new();
        while let Some(member) = work.pop() {
            subtree.push(member);
            // #[gamma::skip(stmt.delete_call, tag = "outofmem", reason = "Retaining completed children repeatedly expands traversal work.")]
            children.clear();
            self.push_order_children(member, &mut children);
            work.extend(children.iter().rev());
        }
        subtree
    }

    /// The last node before the child-list node `node` of `parent` in document order.
    fn order_predecessor(&self, node: usize, parent: usize) -> usize {
        if let Some(sibling) = self.nodes[node].prev {
            return self.subtree_last(sibling.get() as usize);
        }
        let mut members = Vec::new();
        self.push_order_members(parent, &mut members);
        members
            .last()
            .map_or(parent, |&member| self.subtree_last(member))
    }

    /// The last node of the subtree of `node` in document order.
    fn subtree_last(&self, mut node: usize) -> usize {
        let mut members = Vec::new();
        loop {
            if let Some(child) = self.nodes[node].last_child {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The descendant walk must advance to terminate.")]
                node =
                // #[gamma::skip(assign_value.default, tag = "timeout", reason = "Resetting to the root repeats the descendant walk indefinitely.")]
                    child.get() as usize;
                continue;
            }
            // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Completed member lists must not be revisited.")]
            members.clear();
            self.push_order_members(
                // #[gamma::skip(expr.decrement, tag = "timeout", reason = "Reading an adjacent node can trap traversal in a cycle.")]
                node,
                &mut members,
            );
            match members.last() {
                Some(&member) => node = member,
                None => return node,
            }
        }
    }

    /// The first node after the namespace nodes of `element` in document order.
    fn following_namespaces(&self, element: usize) -> Following {
        match self.nodes[element]
            .first_attr
            .or(self.nodes[element].first_child)
        {
            Some(next) => Following::Node(next.get() as usize),
            None => self.following(element),
        }
    }

    /// The first node after the subtree of `node`, a child-list node, in document order.
    fn following(&self, mut node: usize) -> Following {
        loop {
            let Some(parent) = self.nodes[node].parent else {
                return Following::End(node);
            };
            if let Some(next) = self.nodes[node].next {
                return Following::Node(next.get() as usize);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The ancestor walk must advance to terminate.")]
            node = parent.get() as usize;
        }
    }

    /// Check that `ranks` order every node they rank as a rebuild would, and rank only nodes a
    /// rebuild ranks.
    #[cfg(test)]
    fn assert_ranks_match_rebuild(&self, ranks: &OrderRanks) {
        let rebuilt = self.local_order_ranks();
        let mut ranked: Vec<_> = (0..self.nodes.len())
            .filter_map(|node| Some((ranks.rank(node)?, node)))
            .collect();
        ranked.sort_unstable();
        let mut previous = None;
        for (_, node) in ranked {
            let rank = rebuilt
                .rank(node)
                .expect("a node ranked in place is ranked by a rebuild");
            assert!(
                previous.is_none_or(|(_, before)| before < rank),
                "node {node} is out of order after node {:?}",
                previous.map(|(node, _)| node)
            );
            previous = Some((node, rank));
        }
    }
}
