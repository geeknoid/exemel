//! One node-construction step recorded while building a result-tree fragment.

use alloc::string::String;
use alloc::vec::Vec;
use compact_str::CompactString;

/// A node to build, recorded by [`ResultWriter`](super::ResultWriter) instead of markup.
///
/// Names use their rendered form (`prefix:local`), with namespace declarations represented as
/// ordinary `xmlns` attributes.
pub(crate) enum RtfOp {
    /// Open an element. `attrs` is `(rendered name, value)`, `xmlns` declarations included.
    Start {
        name: CompactString,
        attrs: Vec<(CompactString, CompactString)>,
    },
    /// Close the innermost open element.
    End,
    /// Character data.
    Text(String),
    /// Character data written with `disable-output-escaping`. See
    /// [`DOE_MARKER`](crate::xslt::helpers::DOE_MARKER).
    RawText(String),
    /// A comment, its content already adjusted for §7.4.
    Comment(String),
    /// A processing instruction, its data already adjusted for §7.5.
    Pi(CompactString, String),
}
