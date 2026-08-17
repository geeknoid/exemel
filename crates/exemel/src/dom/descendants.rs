//! Iterate over descendants in document order, with parents before children.

use core::iter::FusedIterator;

use crate::dom::node_index::NodeIndex;
use crate::dom::{Document, NodeHandle};

/// Lazily iterates the descendants of a node in document order.
///
/// Obtain one from [`Document::descendants`](crate::dom::Document::descendants).
/// The [`Chain`](super::Chain) example shows how to use DOM navigation iterators.
///
/// This visits parents before children and excludes the starting node, attributes, and namespaces.
/// It uses a compact index of the parsed tree when available.
/// After changes to the tree structure, it follows node links instead.
#[derive(Debug)]
pub(crate) struct Descendants<'a> {
    doc: &'a Document,
    mode: Mode<'a>,
}

#[derive(Debug)]
enum Mode<'a> {
    Indexed {
        nodes: &'a [NodeIndex],
        next: usize,
    },
    Linked {
        root: NodeHandle,
        cur: Option<NodeHandle>,
    },
}

impl<'a> Descendants<'a> {
    pub(crate) fn indexed(doc: &'a Document, nodes: &'a [NodeIndex]) -> Self {
        Self {
            doc,
            mode: Mode::Indexed { nodes, next: 0 },
        }
    }

    pub(crate) fn linked(doc: &'a Document, root: NodeHandle) -> Self {
        let cur = doc.cursor_first_child(root);
        Self {
            doc,
            mode: Mode::Linked { root, cur },
        }
    }
}

impl Iterator for Descendants<'_> {
    type Item = NodeHandle;

    #[inline]
    fn next(&mut self) -> Option<NodeHandle> {
        match &mut self.mode {
            Mode::Indexed { nodes, next } => {
                let node = nodes.get(*next).copied()?;
                *next += 1;
                Some(self.doc.handle_from_index(node))
            }
            Mode::Linked { root, cur } => {
                let node = (*cur)?;
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "Dec12 6278eda93519: recorded OutOfMemory; the iterator repeatedly yields the same node without advancing.")]
                *cur = if let Some(child) = self.doc.cursor_first_child(node) {
                    Some(child)
                } else {
                    let mut n = node;
                    loop {
                        if let Some(sib) = self.doc.cursor_next_sibling(n) {
                            break Some(sib);
                        }
                        match self.doc.cursor_parent(n) {
                            Some(p) if p != *root => n = p,
                            _ =>
                            // #[gamma::skip(loop.break_value_default, tag = "equivalent", reason = "Dec12 f9aa306b5640: the typed default of Option<NodeHandle> is precisely None.")]
                            {
                                break None;
                            }
                        }
                    }
                };
                Some(node)
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self.mode {
            Mode::Indexed { nodes, next } => {
                let remaining = nodes.len() - next;
                (remaining, Some(remaining))
            }
            Mode::Linked { .. } => (0, None),
        }
    }
}

/// The descendant pre-order walk terminates once exhausted (fused).
impl FusedIterator for Descendants<'_> {}

#[cfg(test)]
mod runtime_regressions {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn linked_walk_climbs_to_the_next_branch_without_leaving_its_root() {
        let doc = Document::parse(crate::stream::adapters::StringEventReader::from_str(
            "<outer><r><a><leaf/></a><b/></r><outside/></outer>",
        ))
        .expect("document");
        let outer = doc.document_element_handle().expect("outer").as_node();
        let root = doc.cursor_first_child(outer).expect("r");
        let names: Vec<_> = Descendants::linked(&doc, root)
            .map(|node| doc.local_name(node).expect("element"))
            .collect();
        assert_eq!(names, ["a", "leaf", "b"]);
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::vec::Vec;

    #[test]
    fn linked_descendants_do_not_escape_the_requested_subtree() {
        let mut document = Document::parse(StringEventReader::from_str(
            "<root><selected><leaf/></selected><outside/></root>",
        ))
        .unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let selected = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let outside = document
            .child_elements(root)
            .map(|element| element.as_node().handle())
            .nth(1)
            .unwrap();
        let appended = document.create_element_handle("appended").unwrap();
        document.append_child(selected, appended);

        let descendants: Vec<_> = document.cursor_descendants(selected).collect();
        assert_eq!(descendants.len(), 2);
        assert!(descendants.contains(&appended));
        assert!(!descendants.contains(&outside));
        assert_eq!(document.cursor_descendants(selected).last(), Some(appended));
    }

    #[test]
    fn size_hint_is_exact_only_for_indexed_descendants() {
        let document =
            Document::parse(StringEventReader::from_str("<root><a/><b><c/></b></root>")).unwrap();
        let root = document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let mut indexed = document.cursor_descendants(root);
        assert_eq!(indexed.size_hint(), (3, Some(3)));
        assert_eq!(indexed.next(), document.cursor_first_child(root));
        assert_eq!(indexed.size_hint(), (2, Some(2)));
        assert_eq!(indexed.by_ref().count(), 2);
        assert_eq!(indexed.size_hint(), (0, Some(0)));

        let mut linked_document = document.clone_deep().unwrap();
        let linked_root = linked_document
            .document_element_handle()
            .map(crate::dom::ElementHandle::as_node)
            .unwrap();
        let extra = linked_document.create_element_handle("extra").unwrap();
        linked_document.append_child(linked_root, extra);
        let mut linked = linked_document.cursor_descendants(linked_root);
        assert_eq!(linked.size_hint(), (0, None));
        assert!(linked.next().is_some());
        assert_eq!(linked.size_hint(), (0, None));
    }
}
