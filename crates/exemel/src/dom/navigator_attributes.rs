use core::fmt::{self, Debug, Formatter};
use core::iter::FusedIterator;

use crate::dom::NodeHandle;

use super::LegacyNavigator;

/// Iterator over the attribute nodes of an element (see [`super::LegacyNavigatorExt::cursor_attributes`]).
///
/// The [`NavigatorExt`](super::NavigatorExt) example counts attributes on a parsed element.
pub(crate) struct NavigatorAttributes<'a, N: ?Sized> {
    nav: &'a N,
    cur: Option<NodeHandle>,
}

impl<'a, N: ?Sized> NavigatorAttributes<'a, N> {
    pub(super) fn new(nav: &'a N, cur: Option<NodeHandle>) -> Self {
        Self { nav, cur }
    }
}

impl<N: LegacyNavigator + ?Sized> Iterator for NavigatorAttributes<'_, N> {
    type Item = NodeHandle;

    #[inline]
    fn next(&mut self) -> Option<NodeHandle> {
        let cur = self.cur?;
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec12 5e060255995f: recorded OutOfMemory; the iterator repeatedly yields the same attribute without advancing.")]
        self.cur = self.nav.cursor_next_attribute(cur);
        Some(cur)
    }
}

impl<N: ?Sized> Debug for NavigatorAttributes<'_, N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attributes")
            .field("cur", &self.cur)
            .finish_non_exhaustive()
    }
}

impl<N: LegacyNavigator + ?Sized> FusedIterator for NavigatorAttributes<'_, N> {}
