use ahash::RandomState;
use alloc::vec::Vec;
use compact_str::CompactString;
use core::hash::{BuildHasher, Hasher};
use hashbrown::HashTable;
use std::sync::OnceLock;

use super::Atom;

/// Atoms below 5 are the interner's built-in names (`BUILTIN_NAMES`), so imported names start here.
const FIRST_DYNAMIC: usize = 5;

pub(super) struct ImportedNames {
    names: Vec<CompactString>,
    index: OnceLock<(RandomState, HashTable<Atom>)>,
    frozen: bool,
}

impl ImportedNames {
    pub(super) fn new() -> Self {
        Self {
            names: Vec::with_capacity(64),
            index: OnceLock::new(),
            frozen: false,
        }
    }

    pub(super) fn is_frozen(&self) -> bool {
        self.frozen
    }

    pub(super) fn prepare_insertion(&self) {
        if self.names.len() >= 32 {
            self.prepare_lookup(true);
        }
    }

    fn prepare_lookup(&self, growing: bool) -> &(RandomState, HashTable<Atom>) {
        self.prepare_lookup_with_hasher(growing, RandomState::new)
    }

    fn prepare_lookup_with_hasher(
        &self,
        growing: bool,
        hasher: impl FnOnce() -> RandomState,
    ) -> &(RandomState, HashTable<Atom>) {
        self.index.get_or_init(|| {
            let hasher = hasher();
            let capacity = if growing {
                self.names.len().max(
                    // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec12:b0f10529516a HashTable rounds requests 63 and 64 to the same 128 buckets (112 usable slots); max(len, hint) is identical for len >= 64 and rounds identically below it.")]
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec12:8f6820b84d5d HashTable rounds requests 64 and 65 to the same 128 buckets (112 usable slots); max(len, hint) is identical for len >= 65 and rounds identically below it.")]
                    64,
                )
            } else {
                self.names.len()
            };
            let mut table = HashTable::with_capacity(capacity);
            for (index, name) in self.names.iter().enumerate() {
                let atom = Atom::from_index(
                    u32::try_from(index + FIRST_DYNAMIC).expect("preflighted atom count fits u32"),
                );
                table.insert_unique(hash(&hasher, name), atom, rehash(&hasher, &self.names));
            }
            (hasher, table)
        })
    }

    pub(super) fn get(&self, name: &str) -> Option<Atom> {
        let index = if self.frozen {
            Some(self.prepare_lookup(false))
        } else {
            self.index.get()
        };
        if let Some((hasher, table)) = index {
            return table
                .find(hash(hasher, name), |atom| self.resolve(*atom) == name)
                .copied();
        }
        self.names
            .iter()
            .position(|stored| stored == name)
            .map(|index| {
                Atom::from_index(
                    u32::try_from(index + FIRST_DYNAMIC).expect("preflighted atom count fits u32"),
                )
            })
    }

    #[inline]
    pub(super) fn resolve(&self, atom: Atom) -> &str {
        &self.names[atom.index() as usize - FIRST_DYNAMIC]
    }

    /// Append a name that the caller proved is absent.
    pub(super) fn insert_unique(&mut self, name: &str, atom: Atom) {
        assert!(!self.frozen, "cannot intern into a frozen interner");
        debug_assert_eq!(
            atom.index() as usize,
            self.names.len() + FIRST_DYNAMIC,
            "a unique name must take the next dynamic atom"
        );
        let prepared_hash = self.index.get_mut().map(|(hasher, table)| {
            // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec12:5636ce717a4f HashTable::insert_unique itself reserves one slot with the same rehash callback when full. Removing this reserve preserves final capacity, hashes, names, and atoms; it only delays identical growth until insertion.")]
            table.reserve(
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "Dec12:4484d538db57 Reserving zero is a no-op; HashTable::insert_unique reserves the required slot with the same name-based rehash callback when full. Existing atoms still resolve identically after the new name is appended.")]
                1,
                rehash(hasher, &self.names),
            );
            hash(hasher, name)
        });
        self.names.push(CompactString::new(name));
        if let (Some((hasher, table)), Some(hash_value)) = (self.index.get_mut(), prepared_hash) {
            table.insert_unique(hash_value, atom, rehash(hasher, &self.names));
        }
    }

    pub(super) fn freeze(&mut self) {
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec12:5f1c6177ba54 After freeze no names can be appended. Both shrink operations are idempotent; an index created later by frozen get already has capacity for exactly the unchanged name count. Repeating freeze therefore preserves all state and capacity.")]
        if self.frozen {
            return;
        }
        if let Some((hasher, table)) = self.index.get_mut() {
            table.shrink_to_fit(rehash(hasher, &self.names));
        }
        self.names.shrink_to_fit();
        self.frozen = true;
    }
}

/// Hashes a stored atom by its name, for moving it within the table.
fn rehash<'a>(hasher: &'a RandomState, names: &'a [CompactString]) -> impl Fn(&Atom) -> u64 + 'a {
    move |atom| hash(hasher, &names[atom.index() as usize - FIRST_DYNAMIC])
}

#[inline]
fn hash(hasher: &RandomState, name: &str) -> u64 {
    let mut state = hasher.build_hasher();
    state.write(name.as_bytes());
    state.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeSet;
    use alloc::format;
    use alloc::string::String;
    use std::sync::Barrier;
    use std::thread;

    fn append(names: &mut ImportedNames) -> (String, Atom) {
        let name = format!("imported-{}-é", names.names.len());
        let atom = Atom::from_index(
            u32::try_from(names.names.len() + FIRST_DYNAMIC).expect("fixture atom"),
        );
        names.insert_unique(&name, atom);
        (name, atom)
    }

    fn unindexed(count: usize) -> ImportedNames {
        let mut names = ImportedNames::new();
        for _ in 0..count {
            append(&mut names);
        }
        assert_eq!(names.names.len(), count);
        assert!(names.index.get().is_none());
        names
    }

    #[test]
    fn concurrent_frozen_imports_publish_complete_lookup_indexes() {
        let mut names = unindexed(64);
        names.freeze();
        assert!(names.index.get().is_none());
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for worker in 0..8 {
                let names = &names;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for iteration in 0..256 {
                        let index = (worker * 17 + iteration) % 64;
                        let name = format!("imported-{index}-é");
                        let atom = Atom::from_index(
                            u32::try_from(index + FIRST_DYNAMIC).expect("fixture atom"),
                        );
                        assert_eq!(names.get(&name), Some(atom));
                        assert_eq!(names.resolve(atom), name);
                        assert_eq!(names.get("not imported"), None);
                    }
                });
            }
        });
        assert_eq!(names.index.get().expect("published index").1.len(), 64);
    }

    #[test]
    fn gamma_imported_names_preallocate_exactly_the_small_import_budget() {
        let names = ImportedNames::new();
        assert_eq!(names.names, [] as [CompactString; 0]);
        assert_eq!(names.names.capacity(), 64);
        assert!(names.index.get().is_none());
        assert!(!names.is_frozen());
    }

    #[test]
    fn gamma_import_index_is_built_at_exactly_thirty_two_names() {
        for count in [0, 1, 30, 31, 32, 33, 65] {
            let names = unindexed(count);
            names.prepare_insertion();
            assert_eq!(names.index.get().is_some(), count >= 32, "{count}");
            if count == 32 {
                let (_, table) = names.index.get().expect("prepared index");
                assert!(table.capacity() >= 64);
                assert_eq!(table.len(), 32);
            }
        }
    }

    #[test]
    fn gamma_import_lookup_initializes_only_when_frozen_and_uses_compact_capacity() {
        let mut names = unindexed(4);
        let name = names.names[2].clone();
        assert_eq!(names.get(&name), Some(Atom::from_index(7)));
        assert_eq!(names.get("not imported"), None);
        assert!(names.index.get().is_none(), "live lookup stays linear");
        names.freeze();
        assert!(
            names.index.get().is_none(),
            "freeze must not build the index"
        );
        assert!(names.is_frozen());
        assert_eq!(names.get(&name), Some(Atom::from_index(7)));
        let (_, table) = names.index.get().expect("frozen lookup built the index");
        assert_eq!(table.len(), 4);
        assert!(
            table.capacity() < 64,
            "read-only lookup needs no growth reserve"
        );
        assert_eq!(names.get("not imported"), None);
        for (index, name) in names.names.iter().enumerate() {
            let atom = Atom::from_index(u32::try_from(index + FIRST_DYNAMIC).expect("atom"));
            assert_eq!(names.get(name), Some(atom));
            assert_eq!(names.resolve(atom), name.as_str());
        }
    }

    #[test]
    fn clustered_import_indexes_find_every_name_before_and_after_freezing() {
        let hasher = RandomState::with_seeds(1, 2, 3, 4);
        let mut names = ImportedNames::new();
        let mut candidate = 0;
        while names.names.len() < 32 {
            let name = format!("clustered-{candidate}");
            candidate += 1;
            // Fill multiple probe groups from the same bucket in the initial 128-bucket table.
            if hash(&hasher, &name).trailing_zeros() >= 7 {
                let atom = Atom::from_index(
                    u32::try_from(names.names.len() + FIRST_DYNAMIC).expect("fixture atom"),
                );
                names.insert_unique(&name, atom);
            }
        }
        names.prepare_lookup_with_hasher(true, || hasher);
        for frozen in [false, true] {
            if frozen {
                names.freeze();
            }
            for (index, name) in names.names.iter().enumerate() {
                let expected =
                    Atom::from_index(u32::try_from(index + FIRST_DYNAMIC).expect("fixture atom"));
                assert_eq!(names.get(name), Some(expected), "{name}, frozen={frozen}");
            }
            assert_eq!(names.get("not imported"), None);
        }
    }

    #[test]
    fn gamma_import_index_preserves_all_atoms_while_growing_with_one_free_slot() {
        let mut names = unindexed(32);
        names.prepare_insertion();
        let capacity = names.index.get().expect("prepared index").1.capacity();
        assert!(capacity >= 64);
        while names.names.len() + 1 < capacity {
            append(&mut names);
        }
        assert_eq!(names.names.len(), capacity - 1);
        assert_eq!(names.index.get().expect("index").1.capacity(), capacity);
        let (last_name, last_atom) = append(&mut names);
        assert_eq!(names.index.get().expect("index").1.capacity(), capacity);
        assert_eq!(names.get(&last_name), Some(last_atom));
        append(&mut names);
        assert!(names.index.get().expect("index").1.capacity() > capacity);
        for (index, name) in names.names.iter().enumerate() {
            assert_eq!(
                names.get(name),
                Some(Atom::from_index(
                    u32::try_from(index + FIRST_DYNAMIC).expect("atom")
                ))
            );
        }
    }

    #[test]
    fn gamma_freeze_shrinks_both_allocations_and_preserves_every_lookup() {
        let mut names = unindexed(32);
        names.prepare_insertion();
        let names_before = names.names.capacity();
        let index_before = names.index.get().expect("index").1.capacity();
        assert!(names_before > names.names.len());
        assert!(index_before > 2 * names.names.len());
        names.freeze();
        assert!(names.is_frozen());
        assert_eq!(names.names.capacity(), names.names.len());
        let index_after = names.index.get().expect("index").1.capacity();
        assert!(index_after < index_before);
        assert!(index_after >= names.names.len());
        names.freeze();
        assert_eq!(names.index.get().expect("index").1.capacity(), index_after);
        for (index, name) in names.names.iter().enumerate() {
            assert_eq!(
                names.get(name),
                Some(Atom::from_index(
                    u32::try_from(index + FIRST_DYNAMIC).expect("atom")
                ))
            );
        }
    }

    #[test]
    fn gamma_import_hash_feeds_the_exact_utf8_bytes_into_the_supplied_hasher() {
        let hasher = RandomState::with_seeds(1, 2, 3, 4);
        let mut distinct = BTreeSet::new();
        for name in ["", "a", "b", "é", "imported-32-名前"] {
            let mut reference = hasher.build_hasher();
            reference.write(name.as_bytes());
            let expected = reference.finish();
            assert_eq!(hash(&hasher, name), expected, "{name}");
            distinct.insert(expected);
        }
        assert_eq!(distinct.len(), 5);
    }
}
