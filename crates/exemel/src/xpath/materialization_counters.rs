use crate::UsizeCell;

#[derive(Clone, Debug)]
pub(super) struct MaterializationCounters {
    pub(super) remaining: UsizeCell,
    pub(super) evaluation_depth: UsizeCell,
}
