//! An open element on the result stack.

use super::elem_state::ElemState;
use compact_str::CompactString;

pub(super) struct StackElem {
    pub(super) name: CompactString,
    pub(super) state: ElemState,
    pub(super) default_namespace: bool,
    pub(super) html: bool,
    pub(super) in_cdata: bool,
}
