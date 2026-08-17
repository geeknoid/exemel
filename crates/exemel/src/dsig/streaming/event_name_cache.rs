use alloc::vec::Vec;
use core::num::NonZeroUsize;

use crate::{Atom, Interner};

/// Source atoms past this index are not cached, which caps the table at 4096 entries; lookups
/// for later atoms only fall back to interning.
const MAX_SLOTS: usize = 4096;

#[derive(Debug, Default)]
pub(super) struct EventNameCache {
    provenance: Option<(NonZeroUsize, NonZeroUsize)>,
    entries: Vec<Option<Atom>>,
}

impl EventNameCache {
    pub(super) fn begin(&mut self, source: &Interner, destination: &Interner) {
        let provenance = source.identity().zip(destination.identity());
        if
        // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "The cache starts empty and insert refuses absent provenance. Changing Some to None clears via unequal provenance, so repeated None provenance can only clear an already empty vector.")]
        provenance.is_none() || self.provenance != provenance {
            self.entries.clear();
        }
        self.provenance = provenance;
    }

    pub(super) fn get(&self, source: Atom) -> Option<Atom> {
        self.entries.get(source.index() as usize).copied().flatten()
    }

    pub(super) fn insert(&mut self, source: Atom, destination: Atom) {
        let index = source.index() as usize;
        if self.provenance.is_none() || index >= MAX_SLOTS {
            return;
        }
        if
        // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, relational.eq_to_ne, literal.int_increment, tag="equivalent", reason="This condition controls only a speculative Vec reservation; resize below still creates every required cache slot.")]
        self.entries.capacity() == 0 {
            // #[gamma::skip(stmt.delete_call, literal.int_increment, literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="The private growable cache still resizes to index+1 below; its initial reservation does not affect mappings or the slot limit.")]
            self.entries.reserve(64);
        }
        if self.entries.len() <= index {
            self.entries.resize(index + 1, None);
        }
        self.entries[index] = Some(destination);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn replacing_an_earlier_mapping_does_not_discard_later_cached_names() {
        let mut source = Interner::new();
        let first = source.intern("first");
        let last = source.intern("last");
        let mut destination = Interner::new();
        let original = destination.intern("original");
        let replacement = destination.intern("replacement");
        let mut cache = EventNameCache::default();
        cache.begin(&source, &destination);
        cache.insert(first, original);
        cache.insert(last, original);
        cache.insert(first, replacement);
        assert_eq!(cache.get(first), Some(replacement));
        assert_eq!(cache.get(last), Some(original));
    }
    fn atom(index: u32) -> Atom {
        let mut names = Interner::new();
        let mut atoms: Vec<_> = ["", "xml", "xmlns", crate::XML_NS_URI, crate::XMLNS_NS_URI]
            .map(|name| names.get(name).expect("predefined name"))
            .into();
        while atoms.len() <= index as usize {
            atoms.push(names.intern(format!("atom{}", atoms.len())));
        }
        atoms[index as usize]
    }

    #[test]
    fn a_matching_provenance_preserves_cached_mappings_but_a_new_source_clears_them() {
        let mut source = Interner::new();
        let mut destination = Interner::new();
        let from = source.intern("source-only");
        let to = destination.intern("destination-only");
        let mut cache = EventNameCache::default();
        cache.begin(&source, &destination);
        cache.insert(from, to);
        cache.begin(&source, &destination);
        assert_eq!(cache.get(from), Some(to));
        let other_source = Interner::new();
        cache.begin(&other_source, &destination);
        assert_eq!(cache.get(from), None);
    }

    #[test]
    fn cache_insertions_stop_at_the_slot_limit_and_require_both_identities() {
        let source = Interner::new();
        let destination = Interner::new();
        let value = atom(0);
        let mut cache = EventNameCache::default();
        cache.begin(&source, &destination);
        let last = atom(u32::try_from(MAX_SLOTS - 1).expect("small cache"));
        let outside = atom(u32::try_from(MAX_SLOTS).expect("small cache"));
        cache.insert(last, value);
        assert_eq!(cache.get(last), Some(value));
        cache.insert(outside, value);
        assert_eq!(cache.get(outside), None);
        assert_eq!(cache.entries.len(), MAX_SLOTS);

        for missing_source in [false, true] {
            let source = if missing_source {
                Interner::new().without_identity()
            } else {
                Interner::new()
            };
            let destination = if missing_source {
                Interner::new()
            } else {
                Interner::new().without_identity()
            };
            cache.begin(&source, &destination);
            cache.insert(value, value);
            assert_eq!(cache.get(value), None);
            assert_eq!(cache.entries, []);
        }
    }
}
