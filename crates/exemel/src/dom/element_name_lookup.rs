use alloc::vec::Vec;
use core::ops::Range;

use crate::Atom;
use crate::dom::node_index::NodeIndex;

pub(super) struct ElementNameLookup {
    pub(super) names: Vec<(Atom, Range<usize>)>,
    pub(super) nodes: Vec<NodeIndex>,
}

impl ElementNameLookup {
    #[cfg(any(test, feature = "xpath"))]
    pub(super) fn named(&self, name: Atom) -> &[NodeIndex] {
        self.names
            .binary_search_by_key(&name, |(name, _)| *name)
            .map_or(&[][..], |position| {
                &self.nodes[self.names[position].1.clone()]
            })
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.names.shrink_to_fit();
        self.nodes.shrink_to_fit();
    }
}
