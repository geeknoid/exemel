use crate::dom::NodeHandle;

/// A pending unit of work for the iterative namespace-scope walk in
/// [`crate::dom::Document::materialize_namespace_nodes`].
pub(super) enum NamespaceWork {
    /// Visit `node`, extending the shared in-scope binding stack.
    Enter(NodeHandle),
    /// Restore the shared binding stack to `mark` after visiting an element subtree.
    Leave(usize),
}
