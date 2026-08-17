use crate::dom::node_index::NodeIndex;

/// A pending unit of work for the iterative serialization walk in [`crate::dom::Document::write_to`].
pub(super) enum WriteWork<'a> {
    /// Emit `node` (and, if it is an element or the document, schedule its children then its end).
    Open(NodeIndex),
    /// Emit a deferred element end tag and pop the namespace declarations it opened.
    CloseElement {
        prefix: Option<&'a str>,
        local: &'a str,
        pushed: usize,
    },
    /// Emit the deferred document end.
    CloseDocument,
}
