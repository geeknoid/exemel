use crate::c14n::CanonicalizerError;
use crate::dom::{ElementRef, Navigator, NodeRef};

/// Receives every node that a subtree canonicalization walk visits, in document order, whether
/// or not the node renders any output.
pub(crate) trait WalkObserver<N: Navigator + ?Sized> {
    /// State that [`close`](Self::close) needs to leave an element.
    type Mark: Send;

    /// The walk enters `element`, before any of its children.
    fn open(&mut self, element: ElementRef<'_, N>) -> Result<Self::Mark, CanonicalizerError>;

    /// The walk leaves the element whose [`open`](Self::open) returned `mark`.
    fn close(&mut self, mark: Self::Mark);

    /// The walk visits a node that is not an element.
    fn leaf(&mut self, node: NodeRef<'_, N>) -> Result<(), CanonicalizerError>;
}

impl<N: Navigator + ?Sized, O: WalkObserver<N>> WalkObserver<N> for &mut O {
    type Mark = O::Mark;

    #[inline]
    fn open(&mut self, element: ElementRef<'_, N>) -> Result<Self::Mark, CanonicalizerError> {
        (**self).open(element)
    }

    #[inline]
    fn close(&mut self, mark: Self::Mark) {
        (**self).close(mark);
    }

    #[inline]
    fn leaf(&mut self, node: NodeRef<'_, N>) -> Result<(), CanonicalizerError> {
        (**self).leaf(node)
    }
}
