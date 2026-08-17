//! Per-element serialization state.

use compact_str::CompactString;

/// Whether an open element has seen children or text yet (governs indentation).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum ElemState {
    /// No children/text yet.
    #[default]
    Fresh,
    /// Has element-like children and may indent the end tag.
    HasChildren,
    /// Has text content and must not be reformatted.
    HasText,
}

/// An element whose start tag has been emitted but whose end tag has not.
#[derive(Clone, Debug)]
pub(crate) struct OpenElem {
    /// The qualified name as written, so checked-writer diagnostics can name the opener.
    ///
    /// Empty on the prevalidated path, whose matching end event is trusted and whose completion
    /// contract is a debug assertion rather than a recoverable diagnostic.
    pub(crate) name: CompactString,
    pub(super) state: ElemState,
}
