use crate::{Atom, Interner};
use alloc::{format, vec::Vec};
use core::{hint::black_box, num::NonZeroUsize};

/// Opaque native atoms for the already-interned lookup benchmark.
#[derive(Debug)]
pub struct AtomResolutionCorpus {
    names: Interner,
    atoms: Vec<Atom>,
}

impl AtomResolutionCorpus {
    /// Prepare atom lookups with the specified repeated-name cardinality.
    #[must_use]
    pub fn new(count: usize, distinct: NonZeroUsize) -> Self {
        let mut names = Interner::new();
        let atoms = (0..count)
            .map(|index| names.intern(format!("name{}", index % distinct)))
            .collect();
        Self { names, atoms }
    }

    /// Resolve each retained atom and release the corpus.
    #[must_use]
    #[inline]
    pub fn run(self) -> usize {
        black_box(&self.atoms)
            .iter()
            .map(|&atom| self.names.resolve(atom).len())
            .sum()
    }
}
