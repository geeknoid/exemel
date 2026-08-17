use super::*;
impl Document {
    fn local_root_of(&self, mut node: NodeIndex) -> NodeIndex {
        while let Some(parent) = self.nodes[
            // #[gamma::skip(expr.increment, tag="timeout", reason="Dec10 fe1e268ffdcd follows the wrong parent chain indefinitely.")]
            node.get() as usize]
            .parent
        {
            // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Dec10 ee6686c85dd1 never advances toward the root.")]
            node = parent;
        }
        node
    }
    fn local_is_id_attribute(&self, position: usize, ids: &IdMatcher) -> bool {
        let Some(name) = self.storage_expanded_name(position) else {
            return
                // #[gamma::skip(return_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false literal.")]
                false;
        };
        (name.namespace == Some(Atom::XML_NS_URI) && self.interner.resolve(name.local) == "id")
            || ids.declares_global(name)
            || ids.matches_scoped(self, position)
    }
    pub(super) fn lookup_id_local(&self, root: NodeIndex, id: &str) -> Option<NodeIndex> {
        if !self.mutated
            && let Some(index) = self.id_index.as_ref()
        {
            // The index spans the whole arena, which may hold sibling trees (XSLT folds secondary
            // `document()` results into the source arena), so scope the hit to the requested tree.
            // The list is in document order, making the first match the right one.
            return self
                .indexed_id_elements(index, id)
                .find(|&elem| self.local_root_of(elem) == root);
        }
        #[cfg(feature = "std")]
        if let RepairedIdLookup::Ready(result) = self.lookup_repaired_id_local(root, id) {
            return result;
        }
        self.find_id_from_local(root, id)
    }
    #[cfg(feature = "std")]
    pub(super) fn lookup_repaired_id_local(&self, root: NodeIndex, id: &str) -> RepairedIdLookup {
        let revision = self.revision;
        if self.repaired_id_revision.load(AtomicOrdering::Acquire) == revision {
            #[cfg(test)]
            super::super::campaign_work::record(
                super::super::campaign_work::Work::RepairedIdReadLock,
            );
            let repaired = self
                .repaired_id_indexes
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(repaired) = repaired.as_ref()
                && repaired.revision == revision
                && let Some(index) = repaired.roots.get(&root)
            {
                return RepairedIdLookup::Ready(index.get(id).copied());
            }
        }

        let previous = self
            .mutated_id_queries
            .try_update(AtomicOrdering::Relaxed, AtomicOrdering::Relaxed, |count| {
                Some(count.saturating_add(1))
            })
            .unwrap_or(MUTATED_ID_INDEX_THRESHOLD);
        if previous.saturating_add(1) < MUTATED_ID_INDEX_THRESHOLD {
            return RepairedIdLookup::NotReady;
        }

        #[cfg(test)]
        super::super::campaign_work::record(super::super::campaign_work::Work::RepairedIdWriteLock);
        let mut repaired = self
            .repaired_id_indexes
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if repaired
            .as_ref()
            .is_none_or(|index| index.revision != revision)
        {
            *repaired = Some(RepairedIdIndexes {
                revision,
                roots: BTreeMap::new(),
            });
        }
        let repaired = repaired.as_mut().expect("repaired index was initialized");
        let index = repaired
            .roots
            .entry(root)
            .or_insert_with(|| self.build_repaired_id_index_local(root));
        let result = index.get(id).copied();
        self.repaired_id_revision
            .store(revision, AtomicOrdering::Release);
        RepairedIdLookup::Ready(result)
    }
    #[cfg(feature = "std")]
    pub(super) fn build_repaired_id_index_local(
        &self,
        root: NodeIndex,
    ) -> BTreeMap<Box<str>, NodeIndex> {
        let mut index = BTreeMap::new();
        let ids = IdMatcher::new(&self.id_attributes, &self.interner);
        for elem in NodeRef::from_index(self, root)
            .descendants_and_self()
            .filter_map(NodeRef::as_element)
        {
            for attr in elem.attributes() {
                if !self.local_is_id_attribute(attr.as_node().position(), &ids) {
                    continue;
                }
                let value = attr.value();
                if !index.contains_key(value.as_ref()) {
                    let _ = index.insert(Box::from(value.as_ref()), elem.as_node().local_index());
                }
            }
        }
        index
    }
    pub(crate) fn find_id_from_local(&self, root: NodeIndex, id: &str) -> Option<NodeIndex> {
        let ids = IdMatcher::new(&self.id_attributes, &self.interner);
        for elem in NodeRef::from_index(self, root)
            .descendants_and_self()
            .filter_map(NodeRef::as_element)
        {
            for attr in elem.attributes() {
                if self.local_is_id_attribute(attr.as_node().position(), &ids) && attr.value() == id
                {
                    return Some(elem.as_node().local_index());
                }
            }
        }
        None
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;

    #[test]
    fn scoped_id_matching_ignores_nodes_without_an_attribute_owner_or_name() {
        let document = Document::parse(StringEventReader::from_str(
            "<!DOCTYPE r [<!ATTLIST item key ID #IMPLIED>]><r><item key='target'>text</item></r>",
        ))
        .expect("valid ID declaration");
        let root = document.document_element().expect("root").as_node();
        let item = root.child_elements().next().expect("item");
        let attribute = item.attributes().next().expect("ID attribute").as_node();
        let ids = IdMatcher::new(&document.id_attributes, &document.interner);
        let document_position = document.storage_root();
        let text = item.as_node().first_child().expect("text").position();
        assert!(ids.matches_scoped(&document, attribute.position()));
        assert!(!ids.matches_scoped(&document, document_position));
        assert!(!ids.matches_scoped(&document, root.position()));
        assert!(!ids.matches_scoped(&document, text));
        let global = IdAttribute::Global(attribute.raw_expanded_name().expect("attribute name"));
        assert!(
            !IdMatcher::new(&[global], &document.interner)
                .matches_scoped(&document, attribute.position())
        );
        assert!(!document.local_is_id_attribute(document_position, &ids));
        assert!(!document.local_is_id_attribute(text, &ids));
        assert!(document.local_is_id_attribute(attribute.position(), &ids));
        assert_eq!(
            document
                .element_by_id("target")
                .map(|element| element.as_node().handle()),
            Some(item.as_node().handle())
        );
    }
}
