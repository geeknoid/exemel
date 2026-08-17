//! Compact indices used only inside a document's arena.

use crate::nonmax::NonMaxU32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct NodeIndex(NonMaxU32);

impl NodeIndex {
    pub(crate) fn new(index: u32) -> Self {
        Self(NonMaxU32::from_index(index))
    }

    pub(crate) fn get(self) -> u32 {
        self.0.get()
    }
}

const _: () = {
    assert!(size_of::<NodeIndex>() == 4, "NodeIndex must stay 4 bytes");
    assert!(
        size_of::<Option<NodeIndex>>() == 4,
        "Option<NodeIndex> must use the niche"
    );
};
