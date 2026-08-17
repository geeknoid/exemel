#[cfg(test)]
use super::NodeHandle;
#[cfg(any(test, feature = "readwrite-dom", feature = "readonly-dom"))]
use super::node_index::NodeIndex;
use core::iter::FusedIterator;
use core::marker::PhantomData;
use core::ops::Range;
#[cfg(any(
    test,
    feature = "xpath",
    feature = "readwrite-dom",
    feature = "readonly-dom"
))]
use core::slice;

#[derive(Clone, Debug)]
enum Positions<'a> {
    #[cfg(any(test, feature = "xpath"))]
    External(slice::Iter<'a, usize>),
    Contiguous(Range<usize>, PhantomData<&'a ()>),
    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    Counted(slice::Iter<'a, (NodeIndex, u32)>),
    #[cfg(test)]
    Retained(slice::Iter<'a, NodeHandle>),
    #[cfg(any(test, feature = "readwrite-dom"))]
    Indexed(slice::Iter<'a, NodeIndex>),
}

/// Borrowed source-storage positions returned by an optional navigation index.
///
/// Independent providers construct this from their stored positions. Ordinary
/// consumers use reference iterators instead.
#[derive(Clone, Debug)]
pub(crate) struct SourceNodes<'a> {
    positions: Positions<'a>,
}

impl SourceNodes<'_> {
    /// Yield a run of consecutive positions.
    pub(super) const fn from_range(positions: Range<usize>) -> Self {
        Self {
            positions: Positions::Contiguous(positions, PhantomData),
        }
    }
}

#[cfg(any(
    test,
    feature = "xpath",
    feature = "readwrite-dom",
    feature = "readonly-dom"
))]
impl<'a> SourceNodes<'a> {
    /// Borrow positions from an independently implemented source's index.
    #[cfg(any(test, feature = "xpath"))]
    #[must_use]
    pub(crate) fn from_positions(positions: &'a [usize]) -> Self {
        Self {
            positions: Positions::External(positions.iter()),
        }
    }
    #[cfg(test)]
    fn from_handles(positions: &'a [NodeHandle]) -> Self {
        Self {
            positions: Positions::Retained(positions.iter()),
        }
    }
    #[cfg(any(test, feature = "readwrite-dom"))]
    pub(super) fn from_indices(positions: &'a [NodeIndex]) -> Self {
        Self {
            positions: Positions::Indexed(positions.iter()),
        }
    }
    #[cfg(any(
        feature = "readonly-dom",
        all(feature = "xinclude", feature = "readwrite-dom")
    ))]
    pub(super) fn from_counted_indices(positions: &'a [(NodeIndex, u32)]) -> Self {
        Self {
            positions: Positions::Counted(positions.iter()),
        }
    }
}

impl Iterator for SourceNodes<'_> {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        match &mut self.positions {
            #[cfg(any(test, feature = "xpath"))]
            Positions::External(nodes) => nodes.next().copied(),
            Positions::Contiguous(nodes, _) => nodes.next(),
            #[cfg(any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            ))]
            Positions::Counted(nodes) => nodes.next().map(|(id, _)| id.get() as usize),
            #[cfg(test)]
            Positions::Retained(nodes) => nodes.next().map(|id| id.index()),
            #[cfg(any(test, feature = "readwrite-dom"))]
            Positions::Indexed(nodes) => nodes.next().map(|id| id.get() as usize),
        }
    }

    #[inline]
    fn fold<B, F>(self, init: B, f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        match self.positions {
            #[cfg(any(test, feature = "xpath"))]
            Positions::External(nodes) => nodes.copied().fold(init, f),
            Positions::Contiguous(nodes, _) => nodes.fold(init, f),
            #[cfg(any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            ))]
            Positions::Counted(nodes) => nodes.map(|(id, _)| id.get() as usize).fold(init, f),
            #[cfg(test)]
            Positions::Retained(nodes) => nodes.map(|id| id.index()).fold(init, f),
            #[cfg(any(test, feature = "readwrite-dom"))]
            Positions::Indexed(nodes) => nodes.map(|id| id.get() as usize).fold(init, f),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl DoubleEndedIterator for SourceNodes<'_> {
    fn next_back(&mut self) -> Option<usize> {
        match &mut self.positions {
            #[cfg(any(test, feature = "xpath"))]
            Positions::External(nodes) => nodes.next_back().copied(),
            Positions::Contiguous(nodes, _) => nodes.next_back(),
            #[cfg(any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            ))]
            Positions::Counted(nodes) => nodes.next_back().map(|(id, _)| id.get() as usize),
            #[cfg(test)]
            Positions::Retained(nodes) => nodes.next_back().map(|id| id.index()),
            #[cfg(any(test, feature = "readwrite-dom"))]
            Positions::Indexed(nodes) => nodes.next_back().map(|id| id.get() as usize),
        }
    }
}

impl ExactSizeIterator for SourceNodes<'_> {
    fn len(&self) -> usize {
        match &self.positions {
            #[cfg(any(test, feature = "xpath"))]
            Positions::External(nodes) => nodes.len(),
            Positions::Contiguous(nodes, _) => nodes.len(),
            #[cfg(any(
                feature = "readonly-dom",
                all(feature = "xinclude", feature = "readwrite-dom")
            ))]
            Positions::Counted(nodes) => nodes.len(),
            #[cfg(test)]
            Positions::Retained(nodes) => nodes.len(),
            #[cfg(any(test, feature = "readwrite-dom"))]
            Positions::Indexed(nodes) => nodes.len(),
        }
    }
}

impl FusedIterator for SourceNodes<'_> {}

#[cfg(test)]
mod tests {
    use super::SourceNodes;
    use crate::dom::DocumentIdentity;

    fn check(mut nodes: SourceNodes<'_>, expected: [usize; 3]) {
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes.size_hint(), (3, Some(3)));
        assert_eq!(nodes.next_back(), Some(expected[2]));
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes.next(), Some(expected[0]));
        assert_eq!(nodes.next_back(), Some(expected[1]));
        assert_eq!(nodes.len(), 0);
        assert_eq!(nodes.next(), None);
        assert_eq!(nodes.next_back(), None);
    }

    #[test]
    fn every_position_representation_supports_mixed_forward_and_reverse_iteration() {
        check(SourceNodes::from_positions(&[2, 4, 6]), [2, 4, 6]);
        check(SourceNodes::from_range(2..5), [2, 3, 4]);
        let identity = DocumentIdentity::new().expect("source identity");
        let handles = [
            identity.handle(2).expect("position"),
            identity.handle(4).expect("position"),
            identity.handle(6).expect("position"),
        ];
        check(SourceNodes::from_handles(&handles), [2, 4, 6]);
        let indices = [
            super::NodeIndex::new(2),
            super::NodeIndex::new(4),
            super::NodeIndex::new(6),
        ];
        check(SourceNodes::from_indices(&indices), [2, 4, 6]);
        #[cfg(any(
            feature = "readonly-dom",
            all(feature = "xinclude", feature = "readwrite-dom")
        ))]
        {
            use super::NodeIndex;
            let counted = [
                (NodeIndex::new(2), 1),
                (NodeIndex::new(4), 3),
                (NodeIndex::new(6), 8),
            ];
            check(SourceNodes::from_counted_indices(&counted), [2, 4, 6]);
        }
    }
}
