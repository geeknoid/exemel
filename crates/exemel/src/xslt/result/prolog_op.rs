//! One prolog node that a result writer retains until it decides the output method.

use alloc::string::String;
use compact_str::CompactString;

/// A text, comment, or processing-instruction node written before the output method is decided.
pub(super) enum PrologOp {
    /// Character data.
    Text(String),
    /// Character data written with `disable-output-escaping`.
    RawText(String),
    /// A comment, its content already adjusted for §7.4.
    Comment(String),
    /// A processing instruction, its data already adjusted for §7.5.
    Pi(CompactString, String),
}
