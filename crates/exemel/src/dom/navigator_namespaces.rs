use core::fmt::{self, Debug, Formatter};
use core::iter::FusedIterator;

use crate::dom::NodeHandle;

use super::LegacyNavigator;

/// Namespace nodes declared on an element, from [`super::LegacyNavigatorExt::cursor_namespaces`].
pub(crate) struct NavigatorNamespaces<'a, N: ?Sized> {
    nav: &'a N,
    cur: Option<NodeHandle>,
}

impl<'a, N: ?Sized> NavigatorNamespaces<'a, N> {
    pub(super) fn new(nav: &'a N, cur: Option<NodeHandle>) -> Self {
        Self { nav, cur }
    }
}

impl<N: LegacyNavigator + ?Sized> Iterator for NavigatorNamespaces<'_, N> {
    type Item = NodeHandle;

    fn next(&mut self) -> Option<NodeHandle> {
        let cur = self.cur?;
        // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The iterator repeatedly yields the same namespace without advancing.")]
        self.cur = self.nav.cursor_next_namespace(cur);
        Some(cur)
    }
}

impl<N: ?Sized> Debug for NavigatorNamespaces<'_, N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Namespaces")
            .field("cur", &self.cur)
            .finish_non_exhaustive()
    }
}

impl<N: LegacyNavigator + ?Sized> FusedIterator for NavigatorNamespaces<'_, N> {}
