use core::fmt::{self, Debug, Formatter};
use core::iter::FusedIterator;

use crate::dom::NodeHandle;

use super::node_descendants::NodeDescendants;
use super::{LegacyNavigator, NodeRef};

/// Lazy pre-order (document-order) iterator over the descendants of a node
/// (see [`super::LegacyNavigatorExt::cursor_descendants`]).
///
/// The [`NavigatorExt`](super::NavigatorExt) example counts descendants in a parsed tree.
pub(crate) struct NavigatorDescendants<'a, N: LegacyNavigator + ?Sized> {
    nodes: NodeDescendants<'a, N>,
}

impl<'a, N: LegacyNavigator + ?Sized> NavigatorDescendants<'a, N> {
    pub(super) fn new(nav: &'a N, root: NodeHandle) -> Self {
        Self {
            nodes: NodeDescendants::new(NodeRef::new(nav, root)),
        }
    }
}

impl<N: LegacyNavigator + ?Sized> Iterator for NavigatorDescendants<'_, N> {
    type Item = NodeHandle;

    #[inline]
    fn next(&mut self) -> Option<NodeHandle> {
        self.nodes.next().map(NodeRef::handle)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.nodes.size_hint()
    }
}

impl<N: LegacyNavigator + ?Sized> Debug for NavigatorDescendants<'_, N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Descendants")
            .field("nodes", &self.nodes)
            .finish_non_exhaustive()
    }
}

impl<N: LegacyNavigator + ?Sized> FusedIterator for NavigatorDescendants<'_, N> {}

#[cfg(all(test, feature = "readwrite-dom"))]
mod runtime_regressions {
    use super::*;
    use crate::dom::Document;
    use alloc::vec::Vec;

    #[test]
    fn indexed_descendant_collection_retains_exact_reservation_after_advancing() {
        let document = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<r><a/><b/><c/><d/><e/><f/></r>",
        ))
        .expect("document");
        let root = document.document_element_handle().expect("root").as_node();
        let mut descendants = NavigatorDescendants::new(&document, root);
        assert_eq!(
            document.local_name(descendants.next().expect("first")),
            Some("a")
        );
        let remaining: Vec<_> = descendants.collect();
        assert_eq!(
            remaining
                .iter()
                .map(|&node| document.local_name(node).expect("element"))
                .collect::<Vec<_>>(),
            ["b", "c", "d", "e", "f"]
        );
        assert_eq!(
            remaining.capacity(),
            remaining.len(),
            "indexed traversal must retain its exact remaining-size reservation"
        );
    }
}
