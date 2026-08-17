#[cfg(exemel_seeded_hash)]
use ahash::AHashMap as HashMap;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap as HashMap;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::mem;

/// The ids an assertion references, and their definition slots once compilation links them.
#[derive(Debug)]
pub(crate) struct AttachmentRefs {
    ids: Vec<CompactString>,
    slots: Vec<usize>,
}

impl AttachmentRefs {
    pub(crate) const fn unlinked(ids: Vec<CompactString>) -> Self {
        Self {
            ids,
            slots: Vec::new(),
        }
    }

    /// Links the ids to the slots of their `definitions`, skipping ids without one.
    pub(crate) fn resolve(&mut self, definitions: &HashMap<CompactString, usize>) {
        let ids = mem::take(&mut self.ids);
        self.slots
            .extend(ids.iter().filter_map(|id| definitions.get(id).copied()));
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Only unused capacity of resolved attachment slots changes; the slot sequence is identical.")]
        self.slots.shrink_to_fit();
    }

    pub(crate) fn slots(&self) -> &[usize] {
        &self.slots
    }
}
