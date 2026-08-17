use crate::c14n::CanonicalizerError;
use crate::c14n::walk_observer::WalkObserver;
use crate::dom::{ElementRef, Navigator, NodeRef};

/// The observer of a walk that only canonicalizes.
pub(crate) struct Unobserved;

impl<N: Navigator + ?Sized> WalkObserver<N> for Unobserved {
    type Mark = ();

    #[inline]
    fn open(&mut self, _element: ElementRef<'_, N>) -> Result<(), CanonicalizerError> {
        Ok(())
    }

    #[inline]
    fn close(&mut self, (): ()) {}

    #[inline]
    fn leaf(&mut self, _node: NodeRef<'_, N>) -> Result<(), CanonicalizerError> {
        Ok(())
    }
}
