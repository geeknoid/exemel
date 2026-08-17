use super::{Navigator, NodeRef, SourceNodes};
use crate::dom::NodeSource;
use core::{fmt, iter::FusedIterator};

pub(super) enum NodeDescendants<'a, S: Navigator + ?Sized> {
    Indexed {
        root: NodeRef<'a, S>,
        nodes: SourceNodes<'a>,
        trusted: bool,
    },
    Walk {
        root: NodeRef<'a, S>,
        next: Option<NodeRef<'a, S>>,
    },
}

impl<'a, S: Navigator + ?Sized> NodeDescendants<'a, S> {
    pub(super) fn new(root: NodeRef<'a, S>) -> Self {
        if let Some(nodes) = root.document().storage_descendant_nodes(root.position()) {
            Self::Indexed {
                root,
                nodes,
                trusted: root.document().storage_has_checked_names(),
            }
        } else {
            Self::Walk {
                root,
                next: root.first_child(),
            }
        }
    }
}

impl<S: Navigator + ?Sized> fmt::Debug for NodeDescendants<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (root, next, remaining) = match self {
            Self::Indexed { root, nodes, .. } => (root, None, Some(nodes.len())),
            Self::Walk { root, next } => (root, next.as_ref(), None),
        };
        f.debug_struct("NodeDescendants")
            .field("root", root)
            .field("next", &next)
            .field("indexed_remaining", &remaining)
            .finish()
    }
}

impl<'a, S: Navigator + ?Sized> Iterator for NodeDescendants<'a, S> {
    type Item = NodeRef<'a, S>;
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Indexed {
                root,
                nodes,
                trusted,
            } => {
                let source = root.document();
                nodes.next().map(|position| {
                    if
                    // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "This Boolean only selects NodeRef::from_trusted_position versus from_position; both yield the identical validated node for storage_descendants positions.")]
                    *trusted {
                        NodeRef::from_trusted_position(source, position)
                    } else {
                        NodeRef::from_position(source, position)
                    }
                })
            }
            Self::Walk { root, next } => {
                let result = (*next)?;
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Without updating the cursor, the iterator yields the same descendant indefinitely.")]
                *next = result.first_child().or_else(|| {
                    let mut node = result;
                    loop {
                        if let Some(next) = node.next_sibling() {
                            return Some(next);
                        }
                        // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "When no sibling remains, the search must move to the parent.")]
                        node = node.parent()?;
                        if node.position() == root.position() {
                            return None;
                        }
                    }
                });
                Some(result)
            }
        }
    }

    #[inline]
    fn fold<B, F>(self, init: B, mut f: F) -> B
    where
        F: FnMut(B, Self::Item) -> B,
    {
        match self {
            Self::Indexed {
                root,
                nodes,
                trusted,
            } => {
                let source = root.document();
                if
                // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "This Boolean only selects NodeRef::from_trusted_position versus from_position; both yield the identical validated node for storage_descendants positions.")]
                trusted {
                    nodes.fold(init, |value, position| {
                        f(value, NodeRef::from_trusted_position(source, position))
                    })
                } else {
                    nodes.fold(init, |value, position| {
                        f(value, NodeRef::from_position(source, position))
                    })
                }
            }
            walk @ Self::Walk { .. } => {
                let mut value = init;
                for node in walk {
                    value = f(value, node);
                }
                value
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Self::Indexed { nodes, .. } => nodes.size_hint(),
            Self::Walk { .. } => (0, None),
        }
    }
}

impl<S: Navigator + ?Sized> FusedIterator for NodeDescendants<'_, S> {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NodeKind;
    use crate::dom::node_storage::NodeStorage;
    use crate::dom::{NodeAccessError, NodeHandle};
    use crate::interner::{Atom, Interner};
    use crate::name::{ExpandedName, QName};
    use alloc::borrow::Cow;
    use alloc::vec::Vec;
    use core::cmp::Ordering;

    struct OrphanChildNav {
        owner: NodeHandle,
        interner: Interner,
        broken_parent: bool,
    }

    impl NodeStorage for OrphanChildNav {
        fn local_len(&self) -> usize {
            4
        }
        fn local_resolve(&self, handle: NodeHandle) -> Result<usize, NodeAccessError> {
            Ok(handle.index())
        }
        #[expect(clippy::cast_possible_truncation, reason = "test fixture has 4 nodes")]
        fn local_handle(&self, position: usize) -> NodeHandle {
            self.owner.with_index(position as u32)
        }
        #[cfg(feature = "readwrite-dom")]
        fn local_same_node(&self, a: usize, b: usize) -> bool {
            a == b
        }
        fn local_namespace_node_name(&self, _c: usize) -> Option<&str> {
            None
        }
        fn local_root(&self) -> usize {
            0
        }
        fn local_kind(&self, c: usize) -> NodeKind {
            if c == 0 {
                NodeKind::Document
            } else {
                NodeKind::Element
            }
        }
        fn local_parent(&self, c: usize) -> Option<usize> {
            if self.broken_parent || c == 0 {
                None
            } else if c == 2 {
                Some(1)
            } else {
                Some(0)
            }
        }
        fn local_first_child(&self, c: usize) -> Option<usize> {
            match c {
                0 => Some(1),
                1 => Some(2),
                _ => None,
            }
        }
        fn local_next_sibling(&self, c: usize) -> Option<usize> {
            (c == 1).then_some(3)
        }
        fn local_prev_sibling(&self, _c: usize) -> Option<usize> {
            None
        }
        fn local_first_attribute(&self, _c: usize) -> Option<usize> {
            None
        }
        fn local_next_attribute(&self, _c: usize) -> Option<usize> {
            None
        }
        fn local_first_namespace(&self, _c: usize) -> Option<usize> {
            None
        }
        fn local_next_namespace(&self, _c: usize) -> Option<usize> {
            None
        }
        fn local_document_order(&self, a: usize, b: usize) -> Ordering {
            a.cmp(&b)
        }
        fn local_expanded_name(&self, _c: usize) -> Option<ExpandedName> {
            None
        }
        fn local_qname(&self, _c: usize) -> Option<QName> {
            None
        }
        fn local_string_value(&self, _c: usize) -> Cow<'_, str> {
            Cow::Borrowed("")
        }
        fn local_interner(&self) -> &Interner {
            &self.interner
        }
        fn local_pi_target(&self, _c: usize) -> Option<&str> {
            None
        }
        fn local_namespace_binding(&self, _c: usize) -> Option<(Option<Atom>, Atom)> {
            None
        }
    }

    #[test]
    fn walk_descendants_handles_missing_parent_and_accumulates_fold() {
        let broken = OrphanChildNav {
            owner: NodeHandle::fresh_owner().expect("owner"),
            interner: Interner::new(),
            broken_parent: true,
        };
        let visited: Vec<usize> = NodeDescendants::new(NodeRef::from_position(&broken, 0))
            .take(5)
            .map(NodeRef::position)
            .collect();
        assert_eq!(visited, [1, 2]);
        let folded = NodeDescendants::new(NodeRef::from_position(&broken, 0))
            .take(5)
            .fold(0usize, |acc, node| acc + node.position());
        assert_eq!(folded, 3);

        let intact = OrphanChildNav {
            owner: NodeHandle::fresh_owner().expect("owner"),
            interner: Interner::new(),
            broken_parent: false,
        };
        let sum = NodeDescendants::new(NodeRef::from_position(&intact, 0))
            .fold(0usize, |acc, node| acc + node.position());
        assert_eq!(sum, 6);
    }
}
