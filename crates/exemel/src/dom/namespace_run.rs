//! One element's materialized namespace nodes, stored as a run of consecutive arena slots.

use core::ops::Range;

use super::node_index::NodeIndex;

/// Consecutive arena slots holding one element's materialized in-scope namespace nodes.
///
/// Materialization allocates each element's namespace nodes together, so a start and a length
/// describe them without a per-element allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NamespaceRun {
    start: u32,
    len: u32,
}

impl NamespaceRun {
    /// The run of `len` slots that begins at `start`.
    pub(crate) fn new(start: NodeIndex, len: u32) -> Self {
        Self {
            start: start.get(),
            len,
        }
    }

    /// The arena positions of the run, in order.
    pub(crate) const fn positions(self) -> Range<usize> {
        self.start as usize..self.start as usize + self.len as usize
    }

    /// The nodes of the run, in order.
    #[cfg(any(feature = "std", test, feature = "xpath", feature = "internal-bench"))]
    pub(crate) fn indices(self) -> impl DoubleEndedIterator<Item = NodeIndex> + ExactSizeIterator {
        (self.start..self.start + self.len).map(NodeIndex::new)
    }

    /// The offset of `node` within the run, if the run holds it.
    pub(super) fn offset_of(self, node: NodeIndex) -> Option<usize> {
        node.get()
            .checked_sub(self.start)
            .filter(|&offset| offset < self.len)
            .map(|offset| offset as usize)
    }

    /// The same run after its document is copied to a new arena offset.
    pub(crate) const fn shifted(self, base: u32) -> Self {
        Self {
            start: self.start + base,
            len: self.len,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn membership_uses_an_exclusive_end_even_for_empty_or_shifted_runs() {
        let run = NamespaceRun::new(NodeIndex::new(4), 2);
        assert_eq!(run.offset_of(NodeIndex::new(3)), None);
        assert_eq!(run.offset_of(NodeIndex::new(4)), Some(0));
        assert_eq!(run.offset_of(NodeIndex::new(5)), Some(1));
        assert_eq!(run.offset_of(NodeIndex::new(6)), None);
        assert_eq!(run.shifted(3).offset_of(NodeIndex::new(9)), None);
        assert_eq!(
            NamespaceRun::new(NodeIndex::new(4), 0).offset_of(NodeIndex::new(4)),
            None
        );
    }
}
