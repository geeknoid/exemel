//! Arena node storage for the document model.

use crate::dom::node_data::NodeData;
use crate::dom::node_index::NodeIndex;
use core::mem;

/// A node in the arena. Children form a doubly linked sibling list; attributes and
/// namespace nodes hang off their element via separate singly linked chains.
#[derive(Debug)]
pub(crate) struct Node {
    pub(crate) data: NodeData,
    pub(crate) parent: Option<NodeIndex>,
    pub(crate) prev: Option<NodeIndex>,
    pub(crate) next: Option<NodeIndex>,
    pub(crate) first_child: Option<NodeIndex>,
    pub(crate) last_child: Option<NodeIndex>,
    pub(crate) first_attr: Option<NodeIndex>,
    pub(super) first_ns: Option<NodeIndex>,
    pub(crate) attribute_count: u32,
}

impl Node {
    pub(crate) fn new(data: NodeData) -> Self {
        Self {
            data,
            parent: None,
            prev: None,
            next: None,
            first_child: None,
            last_child: None,
            first_attr: None,
            first_ns: None,
            attribute_count: 0,
        }
    }
}

/// Arena links stay compact independently of retained handle layout.
#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Node>() == 56, "Node must stay 56 bytes");
    assert!(size_of::<NodeData>() == 24, "NodeData must stay 24 bytes");
};

/// Dropping a document frees its node arena in one deallocation, without visiting nodes.
const _: () = assert!(!mem::needs_drop::<Node>(), "Node must not need drop");

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::Node;
    use crate::dom::node_data::NodeData;

    #[test]
    fn fresh_nodes_have_no_owned_attributes_or_links() {
        let node = Node::new(NodeData::Document);
        assert_eq!(node.attribute_count, 0);
        assert_eq!(node.parent, None);
        assert_eq!(node.first_attr, None);
        assert_eq!(node.first_ns, None);
    }
}
