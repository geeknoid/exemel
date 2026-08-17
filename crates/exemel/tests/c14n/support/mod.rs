#![expect(clippy::unwrap_used, reason = "test code")]
//! Helpers shared by the `c14n` integration tests.

use bytesbuf::BytesView;
use bytesbuf::mem::GlobalPool;
use exemel::c14n::CanonicalizerError;
use std::sync::OnceLock;

use crate::c14n_collected::CollectCanonicalization as _;
use core::str;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

pub(crate) fn memory() -> &'static GlobalPool {
    static MEMORY: OnceLock<GlobalPool> = OnceLock::new();
    MEMORY.get_or_init(GlobalPool::new)
}

pub(crate) fn c14n(xml: &str) -> String {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    CanonicalizationEngine::builder()
        .build()
        .collect_document(&doc)
}

pub(crate) fn collect(
    chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
) -> Vec<u8> {
    let mut output = Vec::new();
    for chunk in chunks {
        chunk
            .unwrap()
            .consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    output
}

/// Drains `operation` into `output` three bytes at a time, asserting that every chunk is
/// non-empty, at most 64 KiB, and valid UTF-8.
pub(crate) fn drain_operation(
    operation: &mut impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
    output: &mut Vec<u8>,
) -> Option<BytesView> {
    loop {
        {
            let mut bytes = operation.next().transpose().unwrap()?;
            assert!(!bytes.is_empty());
            assert!(bytes.len() <= 65_536, "serialized chunk: {}", bytes.len());
            let start = output.len();
            while !bytes.is_empty() {
                let count = bytes.first_slice().len().min(3);
                output.extend_from_slice(&bytes.first_slice()[..count]);
                bytes.advance(count);
            }
            str::from_utf8(&output[start..]).unwrap();
        }
    }
}

pub(crate) fn complete(
    mut operation: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    assert_eq!(drain_operation(&mut operation, &mut bytes), None);
    assert_eq!(operation.next().transpose().unwrap(), None);
    bytes
}
