use crate::{Interner, QName};
use alloc::{format, vec::Vec};
use core::hint::black_box;

/// Opaque interned qualified names for the formatting benchmark.
#[derive(Debug)]
pub struct QNameDisplayCorpus {
    names: Interner,
    qnames: Vec<QName>,
}

impl QNameDisplayCorpus {
    /// Prepare prefixed names outside the measured operation.
    #[must_use]
    pub fn new(count: usize) -> Self {
        let mut names = Interner::new();
        let qnames = (0..count)
            .map(|index| QName {
                prefix: Some(names.intern(format!("ns{}", index % 10))),
                local: names.intern(format!("local{index}")),
            })
            .collect();
        Self { names, qnames }
    }

    /// Format each native qualified name and release the corpus.
    #[must_use]
    #[inline]
    pub fn run(self) -> usize {
        black_box(&self.qnames)
            .iter()
            .map(|name| name.to_display_string(&self.names).len())
            .sum()
    }
}
