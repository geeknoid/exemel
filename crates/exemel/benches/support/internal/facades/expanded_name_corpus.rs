use crate::{ExpandedName, Interner};
use alloc::{format, vec::Vec};
use core::hint::black_box;

/// Opaque independently interned names for cross-table comparisons.
#[derive(Debug)]
pub struct ExpandedNameCorpus {
    left: Interner,
    right: Interner,
    pairs: Vec<(ExpandedName, ExpandedName)>,
}

impl ExpandedNameCorpus {
    /// Prepare equal expanded names in independently allocated native tables.
    #[must_use]
    pub fn new(count: usize) -> Self {
        let mut left = Interner::new();
        let mut right = Interner::new();
        let pairs = (0..count)
            .map(|index| {
                let namespace = format!("urn:example:{}", index % 20);
                let local = format!("elem{index}");
                (
                    ExpandedName::new(Some(left.intern(&namespace)), left.intern(&local)),
                    ExpandedName::new(Some(right.intern(&namespace)), right.intern(&local)),
                )
            })
            .collect();
        Self { left, right, pairs }
    }

    /// Compare native expanded names across the retained tables.
    #[must_use]
    #[inline]
    pub fn run(self) -> usize {
        black_box(&self.pairs)
            .iter()
            .filter(|(left, right)| left.equals_across(&self.left, *right, &self.right))
            .count()
    }
}
