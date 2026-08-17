use core::fmt::{self, Debug, Formatter};
use core::iter::FusedIterator;

use crate::dom::NodeHandle;

use super::LegacyNavigator;

/// Iterator over the child nodes of an element (see [`super::LegacyNavigatorExt::cursor_children`]).
///
/// The [`NavigatorExt`](super::NavigatorExt) example counts and selects children of a parsed element.
pub(crate) struct NavigatorChildren<'a, N: ?Sized> {
    nav: &'a N,
    cur: Option<NodeHandle>,
}

impl<'a, N: ?Sized> NavigatorChildren<'a, N> {
    pub(super) fn new(nav: &'a N, cur: Option<NodeHandle>) -> Self {
        Self { nav, cur }
    }
}

impl<N: LegacyNavigator + ?Sized> Iterator for NavigatorChildren<'_, N> {
    type Item = NodeHandle;

    fn next(&mut self) -> Option<NodeHandle> {
        let cur = self.cur?;
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec12 ea3ffbd97d45: recorded OutOfMemory; the iterator repeatedly yields the same child without advancing.")]
        self.cur = self.nav.cursor_next_sibling(cur);
        Some(cur)
    }
}

impl<N: ?Sized> Debug for NavigatorChildren<'_, N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Children")
            .field("cur", &self.cur)
            .finish_non_exhaustive()
    }
}

impl<N: LegacyNavigator + ?Sized> FusedIterator for NavigatorChildren<'_, N> {}
