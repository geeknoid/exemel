//! XSLT type `SortKey`.

use crate::xslt::sort_value::SortValue;

#[derive(Clone)]
pub(super) struct SortKey {
    pub(super) value: SortValue,
    pub(super) descending: bool,
    pub(super) upper_first: bool,
}
