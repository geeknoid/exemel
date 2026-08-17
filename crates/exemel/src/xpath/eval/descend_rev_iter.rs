//! Reverse-document-order descendant traversal, the mirror of `NavigatorExt::cursor_descendants`.

use core::fmt::{self, Debug, Formatter};
use core::iter::FusedIterator;

use crate::dom::{Navigator, NodeRef};

/// An iterator that visits descendants in reverse document order, excluding the node itself.
/// It finds each descendant only when requested.
///
/// This is the exact reverse of `NavigatorExt::cursor_descendants`.
/// The `preceding` axis needs this order: each preceding sibling's subtree must start with its deepest last node.
/// The forward iterator cannot provide that order.
/// Collecting a subtree into a `Vec` to walk backward stores a full subtree per sibling.
/// That storage cost has no bound independent of document size.
///
/// The traversal costs O(1) per node on average over the full traversal.
/// [`Navigator`](crate::dom::Navigator) has no `last_child` operation.
/// To find a node's last child, the iterator walks its sibling chain.
/// It walks each chain at most once because it descends into each parent exactly once.
pub(super) struct DescendRevIter<'a, N: Navigator + ?Sized> {
    root: NodeRef<'a, N>,
    cur: Option<NodeRef<'a, N>>,
}

impl<'a, N: Navigator + ?Sized> DescendRevIter<'a, N> {
    /// The descendants of `root` in reverse document order.
    ///
    /// Reverse document order starts at the subtree's last node in document order.
    /// Following the last-child chain to its end reaches that node.
    pub(super) fn new(root: NodeRef<'a, N>) -> Self {
        Self {
            root,
            cur: deepest_last_descendant(root),
        }
    }
}

/// The last child of `n`, found by walking its sibling chain to the end.
fn last_child<N: Navigator + ?Sized>(n: NodeRef<'_, N>) -> Option<NodeRef<'_, N>> {
    let mut cur = n.first_child()?;
    while let Some(next) = cur.next_sibling() {
        // #[gamma::skip(stmt.delete_assign, tag="timeout", reason="Recorded gamma timeout: the sibling cursor remains on the same node.")]
        cur = next;
    }
    Some(cur)
}

/// The last node of `n`'s subtree in document order, which is the first in reverse document order.
fn deepest_last_descendant<N: Navigator + ?Sized>(n: NodeRef<'_, N>) -> Option<NodeRef<'_, N>> {
    let mut cur = last_child(n)?;
    while let Some(child) = last_child(cur) {
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The descendant walk must move to the child.")]
        cur = child;
    }
    Some(cur)
}

impl<'a, N: Navigator + ?Sized> Iterator for DescendRevIter<'a, N> {
    type Item = NodeRef<'a, N>;

    fn next(&mut self) -> Option<Self::Item> {
        let node = self.cur?;
        // The predecessor in document order, without leaving the subtree rooted at `root`: the
        // previous sibling's deepest last descendant if there is one, else the previous sibling
        // itself, else the parent — which terminates the walk when it is `root`.
        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The iterator must advance before yielding another node.")]
        self.cur = match node.prev_sibling() {
            Some(prev) => Some(deepest_last_descendant(prev).unwrap_or(prev)),
            None => node.parent().filter(|&p| p != self.root),
        };
        Some(node)
    }
}

impl<N: Navigator + ?Sized> FusedIterator for DescendRevIter<'_, N> {}

impl<N: Navigator + ?Sized> Debug for DescendRevIter<'_, N> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("DescendRevIter")
            .field("root", &self.root)
            .field("cur", &self.cur)
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(
        clippy::unwrap_used,
        reason = "test assertions unwrap known-good inputs"
    )]

    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;

    use crate::dom::Document;

    use super::DescendRevIter;
    use crate::stream::adapters::StringEventReader;

    #[test]
    fn debug_output_exposes_the_traversal_boundary_and_cursor() {
        let doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
        let root = doc
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let debug = format!(
            "{:?}",
            DescendRevIter::new(crate::dom::NodeRef::new(&doc, root))
        );

        assert!(debug.starts_with("DescendRevIter { root:"));
        assert!(debug.contains("cur: Some("));
        assert!(debug.ends_with(", .. }"));
    }

    /// The iterator's whole contract is that it is the exact reverse of the forward walk, so the
    /// forward walk is the oracle: no hand-written expected sequence can be wrong in the same
    /// direction the implementation is.
    ///
    /// The shapes cover what the traversal branches on: a leaf (no descendants at all), a flat
    /// sibling run (the `prev_sibling` arm only), a single deep chain (the climb-to-parent arm
    /// only), and mixed trees where both arms interleave — plus attributes and comments, which are
    /// nodes the walk must treat exactly as the forward walk does.
    #[test]
    fn reverse_walk_is_the_exact_reverse_of_the_forward_walk() {
        let shapes = [
            "<r/>",
            "<r>text</r>",
            "<r><a/><b/><c/></r>",
            "<r><a><b><c><d/></c></b></a></r>",
            "<r><a><b/><c/></a><d><e><f/></e></d><g/></r>",
            "<r a='1' b='2'><x p='9'>t</x><!--c--><?pi d?><y/></r>",
            "<r><a/>tail<b><c/>inner</b></r>",
        ];

        for shape in shapes {
            let doc = Document::parse(StringEventReader::from_str(shape)).unwrap();
            // Every node is used as a root in turn, so subtree-boundary handling is exercised at
            // each depth rather than only at the document root.
            let mut roots = vec![doc.root_handle().as_node()];
            roots.extend(doc.cursor_descendants(doc.root_handle().as_node()));

            for root in roots {
                let mut forward: Vec<_> = doc.cursor_descendants(root).collect();
                forward.reverse();
                let reverse: Vec<_> = DescendRevIter::new(crate::dom::NodeRef::new(&doc, root))
                    .map(crate::dom::NodeRef::handle)
                    .collect();
                assert_eq!(
                    reverse, forward,
                    "reverse walk diverged from the reversed forward walk on {shape} at {root:?}"
                );
            }
        }
    }

    /// A leaf has no descendants, which is the case that decides whether the iterator starts at
    /// `None` or wrongly yields the root itself.
    #[test]
    fn a_leaf_yields_nothing_and_never_yields_its_own_root() {
        let doc = Document::parse(StringEventReader::from_str("<r><leaf/></r>")).unwrap();
        let leaf = doc
            .cursor_descendants(doc.root_handle().as_node())
            .nth(1)
            .unwrap();
        assert_eq!(
            DescendRevIter::new(crate::dom::NodeRef::new(&doc, leaf)).count(),
            0
        );
        assert!(!DescendRevIter::new(doc.root().as_node()).any(|n| n == doc.root().as_node()));
    }
}
