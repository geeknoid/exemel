use super::NodeAccessError;

#[derive(Clone, Copy, Debug)]
pub(super) struct DocumentLimits {
    pub(super) nodes: usize,
    pub(super) text_values: usize,
    pub(super) text_bytes: usize,
    pub(super) text_offset: usize,
    pub(super) text_length: usize,
}

impl DocumentLimits {
    pub(super) const MAX: Self = Self {
        nodes: u32::MAX as usize,
        text_values: u32::MAX as usize,
        text_bytes: (u32::MAX as usize).saturating_mul(2),
        text_offset: u32::MAX as usize,
        text_length: u32::MAX as usize,
    };
}

pub(super) fn capacity_error(resource: &'static str) -> NodeAccessError {
    NodeAccessError::CapacityExceeded { resource }
}
