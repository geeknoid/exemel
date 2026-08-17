//! XSLT type `KeyDecl`.

use crate::dom::NodeHandle;
use alloc::boxed::Box;
use compact_str::CompactString;

#[derive(Clone, Debug)]
pub(super) struct KeyDecl {
    pub(super) name: CompactString,
    pub(super) match_pattern: Box<str>,
    pub(super) use_expr: Box<str>,
    pub(super) use_slot: Option<usize>,
    pub(super) node: NodeHandle,
}
