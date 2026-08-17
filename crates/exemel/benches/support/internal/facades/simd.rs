pub use crate::simd::{
    classify_name_run, find_byte, find_byte2, find_byte3, first_attr_escape, first_text_escape,
    scalar, validate_utf8,
};

/// Count the prefix of valid UTF-8 that is legal literal text in both XML versions.
#[must_use]
pub fn plain_literal_run(bytes: &[u8]) -> usize {
    crate::chars::version_agnostic_plain_literal_run(bytes)
}
