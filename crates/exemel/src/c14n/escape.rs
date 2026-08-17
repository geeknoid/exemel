//! Canonical XML text escaping scans.

use crate::simd::first_text_or_cr_escape;

/// Find the next canonical text escape using the SIMD-backed byte scans.
pub(super) fn first_c14n_text_escape(bytes: &[u8]) -> Option<usize> {
    first_text_or_cr_escape(bytes)
}
