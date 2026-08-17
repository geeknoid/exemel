//! Per-element result state.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ElemState {
    Fresh,
    HasChildren,
    HasText,
}
