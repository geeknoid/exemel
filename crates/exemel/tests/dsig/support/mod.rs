//! Helpers shared by several `dsig` test files.

pub(crate) mod algorithms;
pub(crate) mod events;
pub(crate) mod fixture;
pub(crate) mod hmac_sha1;
pub(crate) mod loading;
pub(crate) mod mock_crypto;

use exemel::stream::{DtdPolicy, ReaderOptions};
use std::hash::{DefaultHasher, Hash, Hasher};

pub(crate) fn hash(value: &impl Hash) -> u64 {
    let mut state = DefaultHasher::new();
    value.hash(&mut state);
    state.finish()
}

pub(crate) fn reader_options() -> ReaderOptions {
    ReaderOptions::default().with_dtd(DtdPolicy::Prohibit)
}
