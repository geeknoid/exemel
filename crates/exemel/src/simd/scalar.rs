//! Scalar versions of the byte-scanning functions.
//!
//! Both sets of functions report the same byte offsets.

/// Find the first occurrence of `b`.
///
/// Scalar reference for [`crate::simd::find_byte`].
#[must_use]
pub fn find_byte(hay: &[u8], b: u8) -> Option<usize> {
    hay.iter().position(|&x| x == b)
}

/// Find the first occurrence of either `b1` or `b2`.
///
/// Scalar reference for [`crate::simd::find_byte2`].
#[must_use]
pub fn find_byte2(hay: &[u8], b1: u8, b2: u8) -> Option<usize> {
    hay.iter().position(|&x| x == b1 || x == b2)
}

/// Find the first occurrence of `b1`, `b2`, or `b3`.
///
/// Scalar reference for [`crate::simd::find_byte3`].
#[must_use]
pub fn find_byte3(hay: &[u8], b1: u8, b2: u8, b3: u8) -> Option<usize> {
    hay.iter().position(|&x| x == b1 || x == b2 || x == b3)
}

/// Find the first XML attribute-escape byte.
///
/// Scalar reference for [`crate::simd::first_attr_escape`].
#[must_use]
pub fn first_attr_escape(text: &[u8]) -> Option<usize> {
    text.iter()
        .position(|&x| matches!(x, b'&' | b'<' | b'>' | b'"' | b'\t' | b'\n' | b'\r'))
}
