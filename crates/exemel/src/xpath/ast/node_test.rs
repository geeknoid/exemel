//! Node tests within a step.

use compact_str::CompactString;

/// A node test within a step.
///
/// [`Step`](super::Step) uses this to select nodes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum NodeTest {
    /// A name test: optional prefix, and a local name (`None` = `*` wildcard).
    Name {
        /// The namespace prefix, if any.
        prefix: Option<CompactString>,
        /// The local name, or `None` for a `*` wildcard.
        local: Option<CompactString>,
    },
    /// `node()`.
    AnyNode,
    /// `text()`.
    Text,
    /// `comment()`.
    Comment,
    /// `processing-instruction()` with an optional target literal.
    Pi(Option<CompactString>),
}
