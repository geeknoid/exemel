use alloc::sync::Arc;
use alloc::vec::Vec;

/// An index from each source node to the templates whose match pattern selects it, in ascending template order.
/// `find_template` relies on this order to break ties by document order.
///
/// Dense ordinal slots make the common miss a bounds check and load.
///
/// Each node's slot refers indirectly to a candidate list instead of storing the list itself.
/// A slot is one `u32`, so dense indexing costs 4 bytes per arena node, against 56 for its `Node`.
/// A `Vec` per slot costs 24 bytes and increased measured peak heap use by 29% for a transform.
/// This memory cost exceeds the benefit of fewer instructions.
#[derive(Clone, Default)]
pub(crate) struct NodeIndex {
    /// Indexed by arena ordinal: the position in `lists` of that node's candidates, or
    /// [`Self::NONE`] for the majority of nodes that no template matches. Grown on demand, since
    /// `document()` folds can extend the arena after the index is first built.
    slots: Arc<Vec<u32>>,
    /// The candidate lists, referenced by `slots`. Never empty once allocated.
    lists: Arc<Vec<Vec<u32>>>,
}

impl NodeIndex {
    /// The slot value for a node no template matches.
    const NONE: u32 = u32::MAX;

    /// The candidate templates for a node, or `None` when none match.
    pub(super) fn get(&self, ordinal: usize) -> Option<&Vec<u32>> {
        match self.slots.get(ordinal).copied() {
            None | Some(Self::NONE) => None,
            Some(at) => self.lists.get(at as usize),
        }
    }

    /// The candidate list for a node, creating it (and extending the index, if the arena has grown
    /// past it) on first use.
    ///
    /// # Panics
    /// Panics if the index outgrows `u32`.
    /// This is unreachable because there is at most one list per arena node.
    /// The arena rejects growth beyond `u32::MAX` nodes before this index can overflow.
    pub(crate) fn entry(&mut self, ordinal: usize) -> &mut Vec<u32> {
        let slots = Arc::make_mut(&mut self.slots);
        if ordinal >= slots.len() {
            slots.resize(ordinal + 1, Self::NONE);
        }
        if slots[ordinal] == Self::NONE {
            let fresh = u32::try_from(self.lists.len()).expect("template index overflow");
            Arc::make_mut(&mut self.lists).push(Vec::new());
            slots[ordinal] = fresh;
        }
        &mut Arc::make_mut(&mut self.lists)[slots[ordinal] as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_campaign_sparse_growth_packs_only_addressed_dense_slots_and_preserves_clones() {
        let mut index = NodeIndex::default();
        index.entry(0).push(3);
        let original = index.clone();
        index.entry(4096).extend([7, 9]);
        assert_eq!(index.slots.len(), 4097);
        assert_eq!(index.get(0).map(Vec::as_slice), Some([3].as_slice()));
        assert_eq!(index.get(4096).map(Vec::as_slice), Some([7, 9].as_slice()));
        assert!(index.get(4095).is_none());
        assert!(original.get(4096).is_none());
        assert_eq!(original.slots.len(), 1);
    }
}
