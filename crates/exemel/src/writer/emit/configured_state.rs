use alloc::vec::Vec;

use super::elem_state::{ElemState, OpenElem};

#[derive(Debug, Default)]
pub(crate) struct ConfiguredState {
    pub(super) open: Vec<OpenElem>,
    /// The state of the top level, which acts as the parent of the nodes outside all elements.
    pub(super) top: ElemState,
    pub(super) started: bool,
}
