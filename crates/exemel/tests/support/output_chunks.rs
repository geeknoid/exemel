//! Output collection that checks every emitted chunk against its configured limit.
#![expect(
    clippy::unwrap_used,
    reason = "shared assertions used by different processor targets"
)]
#![allow(dead_code, reason = "the lint fires only with some Cargo features")]
use bytesbuf::BytesView;

use std::fmt;
use std::num::NonZeroUsize;

pub(crate) fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

pub(crate) fn collect<E: fmt::Debug>(
    chunks: impl IntoIterator<Item = Result<BytesView, E>>,
    limit: usize,
) -> Vec<u8> {
    let mut output = Vec::new();
    for chunk in chunks {
        let mut chunk = chunk.unwrap();
        assert!(!chunk.is_empty());
        assert!(chunk.len() <= limit, "{} > {limit}", chunk.len());
        chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
    }
    output
}
