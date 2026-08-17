//! Content-particle occurrence indicators.

/// The occurrence indicator on a content-model particle (`?`, `*`, `+`, or none).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Occurrence {
    /// Exactly one.
    One,
    /// Optional (`?`).
    Optional,
    /// Zero or more (`*`).
    Star,
    /// One or more (`+`).
    Plus,
}
