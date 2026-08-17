use alloc::vec::Vec;
use compact_str::CompactString;

use crate::reader::secure_collections::Set as SecureSet;

use super::{Pattern, SchLet};

/// A named validation phase: the set of pattern ids that are active when the phase is selected.
#[derive(Debug)]
pub(crate) struct Phase {
    pub(crate) id: CompactString,
    pub(crate) active: SecureSet<CompactString>,
    pub(crate) lets: Vec<SchLet>,
}

pub(crate) struct ActivePhase<'a> {
    pub(crate) active: Option<&'a SecureSet<CompactString>>,
    pub(crate) patterns: &'a [Pattern],
    pub(crate) lets: &'a [SchLet],
}

impl ActivePhase<'_> {
    pub(crate) fn contains(&self, index: usize) -> bool {
        self.active.is_none_or(|active| {
            self.patterns[index]
                .id
                .as_deref()
                .is_some_and(|id| active.contains(id))
        })
    }
}
