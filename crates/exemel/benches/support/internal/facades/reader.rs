pub use crate::reader::bench_corpus::Corpus;
/// Decode XML bytes for the standalone transcode-and-parse benchmark.
pub fn decode(bytes: &[u8]) -> crate::Result<Cow<'_, str>> {
    crate::reader::encoding::decode(bytes)
}

pub use crate::reader::bench_push::resource_event_count;
pub use crate::reader::bench_raw::{
    checked_attribute_count, raw_attribute_value_bytes, raw_incremental_start_count,
    raw_start_count, raw_start_with_attribute_count, resolved_attribute_uri_and_value_bytes,
    resolved_element_count, resolved_element_uri_bytes,
};
use alloc::borrow::Cow;
