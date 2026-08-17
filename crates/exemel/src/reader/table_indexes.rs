//! Lazily-built lookup indexes over the parser's DTD tables.
//!
//! The DTD tables (`entities`, `notations`, `element_models`, `att_decls`, …) are plain `Vec`s
//! searched with `iter().any(..)` / `iter().find(..)`. That is the right shape for the tiny DTDs
//! that dominate real documents, but it makes every table quadratic in the number of declarations
//! — and, for the entity tables, quadratic in the number of *references* as well. A DTD with a few
//! tens of thousands of declarations took tens of seconds to parse.
//!
//! [`TableIndexes`] fixes that without penalising the common case: tables at or below
//! [`LINEAR_SCAN_LIMIT`] entries keep using the linear scan and allocate nothing at all, and the
//! lookup index is only built (lazily, on first lookup past the threshold) for larger tables.
//!
//! Each index records the table prefix that it covers and adds new entries on the next lookup.
//! A lookup clears its index when the table is shorter than that prefix.
//! Rollback can truncate a table before replay appends the same entries again.
//! Same-length replays must restore those entries in the same order, because the length guard cannot detect a changed prefix.

use crate::Atom;
use alloc::boxed::Box;
#[cfg(any(test, not(exemel_seeded_hash)))]
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
#[cfg(exemel_seeded_hash)]
use core::hash::{BuildHasher, Hasher};
#[cfg(exemel_seeded_hash)]
use hashbrown::{HashTable, hash_map::RawEntryMut, hash_table::Entry};

use crate::reader::secure_collections::{Map as SecureMap, map_with_capacity as index_map};

/// Tables at or below this length are searched linearly. Below this size the scan beats indexing
/// and, more importantly, costs no allocation — which matters for the `no_std` embedded targets
/// this crate supports, where the overwhelming majority of documents have a handful of
/// declarations or none at all.
pub(super) const LINEAR_SCAN_LIMIT: usize = 16;

/// The lookup structure behind a [`NameIndex`]. With a seeded hasher, it holds only table positions
/// and reads each key back from the table, so building it copies no names. Names come from the
/// document, so the hasher keeps its random seed.
#[cfg(exemel_seeded_hash)]
type NameMap = (ahash::RandomState, HashTable<usize>);
#[cfg(not(exemel_seeded_hash))]
type NameMap = SecureMap<Box<str>, usize>;

pub(super) trait NameStorage {
    fn with_capacity(capacity: usize) -> Self;
    fn clear(&mut self);
    fn insert_first<T>(&mut self, items: &[T], index: usize, key: &impl Fn(&T) -> &str);
    fn find<T>(&self, items: &[T], name: &str, key: &impl Fn(&T) -> &str) -> Option<usize>;
    #[cfg(test)]
    fn len(&self) -> usize;
}

#[cfg(exemel_seeded_hash)]
impl NameStorage for NameMap {
    fn with_capacity(capacity: usize) -> Self {
        (
            ahash::RandomState::new(),
            HashTable::with_capacity(capacity),
        )
    }

    fn clear(&mut self) {
        self.1.clear();
    }

    fn insert_first<T>(&mut self, items: &[T], index: usize, key: &impl Fn(&T) -> &str) {
        let (state, map) = self;
        let name = key(&items[index]);
        if let Entry::Vacant(entry) = map.entry(
            hash_name(state, name),
            |&other| key(&items[other]) == name,
            |&other| hash_name(state, key(&items[other])),
        ) {
            let _ = entry.insert(index);
        }
    }

    fn find<T>(&self, items: &[T], name: &str, key: &impl Fn(&T) -> &str) -> Option<usize> {
        self.1
            .find(hash_name(&self.0, name), |&index| {
                key(&items[index]) == name
            })
            .copied()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.1.len()
    }
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl NameStorage for BTreeMap<Box<str>, usize> {
    // #[gamma::skip(fn_value.empty_collection, tag = "equivalent", reason = "This ordered-backend constructor already returns an empty BTreeMap; replacing that return with an empty collection preserves the same map.")]
    fn with_capacity(_capacity: usize) -> Self {
        Self::new()
    }

    fn clear(&mut self) {
        Self::clear(self);
    }

    fn insert_first<T>(&mut self, items: &[T], index: usize, key: &impl Fn(&T) -> &str) {
        let name = key(&items[index]);
        if !self.contains_key(name) {
            let _ = self.insert(Box::from(name), index);
        }
    }

    fn find<T>(&self, _items: &[T], name: &str, _key: &impl Fn(&T) -> &str) -> Option<usize> {
        self.get(name).copied()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        Self::len(self)
    }
}

trait FirstEntry<V> {
    fn entry_or_insert_first(&mut self, name: &str, value: impl FnOnce() -> V) -> (&mut V, bool);
}

#[cfg(exemel_seeded_hash)]
impl<V> FirstEntry<V> for SecureMap<Box<str>, V> {
    #[inline]
    fn entry_or_insert_first(&mut self, name: &str, value: impl FnOnce() -> V) -> (&mut V, bool) {
        match self.raw_entry_mut().from_key(name) {
            RawEntryMut::Occupied(entry) => (entry.into_mut(), false),
            RawEntryMut::Vacant(entry) => (entry.insert(Box::from(name), value()).1, true),
        }
    }
}

#[cfg(any(test, not(exemel_seeded_hash)))]
impl<V> FirstEntry<V> for BTreeMap<Box<str>, V> {
    #[inline]
    fn entry_or_insert_first(&mut self, name: &str, value: impl FnOnce() -> V) -> (&mut V, bool) {
        let vacant = !self.contains_key(name);
        if vacant {
            let _ = self.insert(Box::from(name), value());
        }
        (
            self.get_mut(name)
                .expect("first-entry insertion retains its key"),
            vacant,
        )
    }
}

type NameIndex = NameLookup<NameMap>;

/// A `&str`-keyed "first entry wins" index over a table the parser only appends to.
#[derive(Clone, Debug, Default)]
pub(super) struct NameLookup<S> {
    map: Option<S>,
    /// How many leading table entries are already reflected in `map`.
    synced: usize,
}

#[cfg(exemel_seeded_hash)]
fn hash_name(state: &ahash::RandomState, name: &str) -> u64 {
    let mut hasher = state.build_hasher();
    hasher.write(name.as_bytes());
    hasher.finish()
}

impl<S: NameStorage> NameLookup<S> {
    /// Position of the first entry whose key equals `name`, or `None` if there is none.
    pub(super) fn find<T>(
        &mut self,
        items: &[T],
        name: &str,
        key: impl Fn(&T) -> &str,
    ) -> Option<usize> {
        if items.len() <= LINEAR_SCAN_LIMIT {
            return items.iter().position(|item| key(item) == name);
        }
        let map = self
            .map
            .get_or_insert_with(|| S::with_capacity(items.len()));
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Clearing and rebuilding the complete index on every lookup yields exactly the same first-binding entries as extending its synchronized prefix. Campaign: f06e1106fe50.")]
        self.synced.saturating_sub(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:32fe821fac70 The indexed slice has more than sixteen entries, so decrement cannot underflow. The guard still resets after every shrink and additionally resets at equal lengths; rebuilding the same first-binding index changes no lookup result.")]
            items.len(),
        ) != usize::MIN
        {
            map.clear();
            self.synced = usize::MIN;
        }
        for i in self.synced..items.len() {
            map.insert_first(items, i, &key);
        }
        self.synced = items.len();
        map.find(items, name, &key)
    }

    /// How many distinct keys the lookup index holds, or `None` before it is built.
    #[cfg(test)]
    fn indexed_len(&self) -> Option<usize> {
        self.map.as_ref().map(NameStorage::len)
    }

    /// Whether any entry has the key `name`.
    pub(super) fn contains<T>(
        &mut self,
        items: &[T],
        name: &str,
        key: impl Fn(&T) -> &str,
    ) -> bool {
        self.find(items, name, key).is_some()
    }
}

/// An [`Atom`]-keyed "first entry wins" index over a table the parser only appends to.
#[derive(Clone, Debug, Default)]
pub(super) struct AtomIndex {
    map: Option<SecureMap<Atom, usize>>,
    synced: usize,
}

impl AtomIndex {
    /// Position of the first entry whose key equals `name`, or `None` if there is none.
    pub(super) fn find<T>(
        &mut self,
        items: &[T],
        name: Atom,
        key: impl Fn(&T) -> Atom,
    ) -> Option<usize> {
        if items.len() <= LINEAR_SCAN_LIMIT {
            return items.iter().position(|item| key(item) == name);
        }
        let map = self.map.get_or_insert_with(|| {
            index_map(
                // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "The table has more than sixteen entries here; adding or subtracting one from its initial map capacity changes no entries or lookup results. Campaign: 641f6f74727a 643fdf40f12e.")]
                items.len(),
            )
        });
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Clearing and rebuilding the complete index on every lookup yields exactly the same first-binding entries as extending its synchronized prefix. Campaign: 07f78332874d.")]
        self.synced.saturating_sub(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:0600d16b6fcd The indexed slice has more than sixteen entries, so decrement cannot underflow. The guard still resets after every shrink and additionally resets at equal lengths; rebuilding the same first-binding index changes no lookup result.")]
            items.len(),
        ) != usize::MIN
        {
            map.clear();
            self.synced = usize::MIN;
        }
        for (i, item) in items.iter().enumerate().skip(self.synced) {
            let _ = map.entry(key(item)).or_insert(i);
        }
        self.synced = items.len();
        map.get(&name).copied()
    }
}

/// The attribute declarations for one element type, as positions into `Parser::att_decls`.
#[derive(Clone, Debug, Default)]
pub(super) struct ElementAttDecls {
    /// Positions of every declaration for this element, in declaration order. Validation walks
    /// these to enforce the required/`#FIXED` constraints, which are reported in the order the
    /// declarations appear, so the ordering here must mirror the table (declarations are
    /// deduplicated per attribute at parse time, so each attribute occurs at most once).
    pub(super) all: Vec<usize>,
    /// Positions of declarations for this element that carry a default value.
    pub(super) defaults: Vec<usize>,
    /// The sum of [`AttDecl::default_cost`](crate::reader::att_decl::AttDecl::default_cost) over
    /// `defaults`, saturating like each term. Each start tag that applies the defaults charges
    /// it, so it is summed once here.
    pub(super) default_cost: usize,
    /// Positions of declarations for this element of type `ID`.
    pub(super) ids: Vec<usize>,
    /// Positions of the binding (first) declaration of each attribute of this element whose type
    /// is tokenized, so its value is normalized beyond line endings (XML §3.3.3).
    pub(super) tokenized: Vec<usize>,
    /// First declaration position for each attribute name (XML §3.3: first declaration binds).
    pub(super) by_attribute: SecureMap<Box<str>, usize>,
}

/// An index of `Parser::att_decls` grouped by declared element type.
///
/// Attribute declarations are consulted for *every* start tag — to inject defaults, to normalise
/// tokenized values, and to type namespace declarations — so an unindexed table makes parsing
/// cost `O(|att_decls| x |elements|)`.
#[derive(Clone, Debug, Default)]
pub(super) struct AttDeclIndex {
    map: Option<SecureMap<Box<str>, ElementAttDecls>>,
    synced: usize,
    /// Returned for element types that have no declarations at all, so callers can treat the
    /// result uniformly without an `Option` inside an `Option`.
    empty: Option<ElementAttDecls>,
}

impl AttDeclIndex {
    /// The declarations for `element`, or `None` when the table is short enough that the caller
    /// should just scan it (which keeps the no-DTD and small-DTD cases allocation-free).
    #[inline]
    pub(super) fn get(
        &mut self,
        decls: &[crate::reader::att_decl::AttDecl],
        element: &str,
    ) -> Option<&ElementAttDecls> {
        if decls.len() <= LINEAR_SCAN_LIMIT {
            return None;
        }
        if
        // #[gamma::skip(cond.always_true, logical.or_remove_right, option.is_none_to_is_some, tag = "equivalent", reason = "decls.len() exceeds LINEAR_SCAN_LIMIT (nonzero), so before the first sync self.synced (0) != decls.len() already triggers sync; once initialized self.map is never cleared to None, and calling sync when already synced is a no-op.")]
        self.synced != decls.len() || self.map.is_none() {
            self.sync(decls);
        }
        let map = self.map.as_ref().expect("synced above");
        Some(match map.get(element) {
            Some(entry) => entry,
            None => self.empty.get_or_insert_with(ElementAttDecls::default),
        })
    }

    #[cold]
    fn sync(&mut self, decls: &[crate::reader::att_decl::AttDecl]) {
        let map = self.map.get_or_insert_with(|| {
            index_map(
                // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "The nonempty declaration count is only the allocation capacity; index entries still come from the full declaration slice.")]
                decls.len(),
            )
        });
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Clearing and rebuilding from the complete declaration slice yields the same index as retaining and extending its synchronized prefix.")]
        self.synced.saturating_sub(
            // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec10:60ef1fbc0f70 The indexed slice has more than sixteen entries, so decrement cannot underflow. The guard still resets after every shrink and additionally resets at equal lengths; rebuilding the same first-binding index changes no lookup result.")]
            decls.len(),
        ) != usize::MIN
        {
            map.clear();
            self.synced = usize::MIN;
        }
        for (i, decl) in decls.iter().enumerate().skip(self.synced) {
            let element = decl.element_full.as_ref();
            let (entry, _) = map.entry_or_insert_first(element, ElementAttDecls::default);
            entry.all.push(i);
            if decl.value.is_some() {
                entry.defaults.push(i);
                entry.default_cost = entry.default_cost.saturating_add(decl.default_cost());
            }
            if decl.att_type.as_ref() == "ID" {
                entry.ids.push(i);
            }
            let attribute = decl.attribute_full.as_ref();
            let (_, binding) = entry.by_attribute.entry_or_insert_first(attribute, || i);
            if binding && decl.tokenized {
                entry.tokenized.push(i);
            }
        }
        self.synced = decls.len();
    }

    /// Position of the first declaration of `attribute` on `element`, if any. Falls back to a
    /// linear scan for small tables.
    pub(super) fn find(
        &mut self,
        decls: &[crate::reader::att_decl::AttDecl],
        element: &str,
        attribute: &str,
    ) -> Option<usize> {
        match self.get(decls, element) {
            Some(entry) => entry.by_attribute.get(attribute).copied(),
            None => decls.iter().position(|d| {
                d.element_full.as_ref() == element && d.attribute_full.as_ref() == attribute
            }),
        }
    }
}

/// The full set of DTD-table indexes owned by the parser.
#[derive(Clone, Debug, Default)]
pub(super) struct TableIndexes {
    pub(super) entities: NameIndex,
    pub(super) param_entities: NameIndex,
    pub(super) external_entities: NameIndex,
    pub(super) unparsed_entities: NameIndex,
    pub(super) external_param_entities: NameIndex,
    pub(super) external_general_entities: NameIndex,
    pub(super) notations: NameIndex,
    pub(super) element_models: AtomIndex,
    /// `att_decls` positions grouped by declared element type.
    pub(super) att_decls: AttDeclIndex,
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use alloc::vec;

    #[test]
    fn zero_campaign_ordered_name_indexes_keep_first_bindings_across_append_and_rollback() {
        use super::{BTreeMap, NameLookup};

        let mut items: Vec<String> = (0..20).map(|index| format!("n{}", index % 7)).collect();
        let mut index = NameLookup::<BTreeMap<Box<str>, usize>>::default();
        for item in &items {
            assert_eq!(
                index.find(&items, item, String::as_str),
                items.iter().position(|candidate| candidate == item),
            );
        }
        items.push(String::from("tail"));
        assert_eq!(index.find(&items, "tail", String::as_str), Some(20));
        items.truncate(17);
        assert_eq!(index.find(&items, "tail", String::as_str), None);
        items.push(String::from("after-rollback"));
        assert_eq!(
            index.find(&items, "after-rollback", String::as_str),
            Some(17),
        );
        assert_eq!(index.find(&items, "n0", String::as_str), Some(0));
        assert_eq!(index.find(&items, "absent", String::as_str), None);
        assert_eq!(index.indexed_len(), Some(8));
    }

    #[test]
    fn zero_campaign_ordered_declaration_entries_preserve_the_binding_and_mutations() {
        use super::{BTreeMap, FirstEntry};

        let mut entries = BTreeMap::<Box<str>, Vec<usize>>::new();
        let (entry, binding) = entries.entry_or_insert_first("element", || vec![2]);
        assert!(binding);
        entry.push(5);
        let mut repeated_factory_calls = 0;
        let (entry, binding) = entries.entry_or_insert_first("element", || {
            repeated_factory_calls += 1;
            vec![99]
        });
        assert!(!binding);
        assert_eq!(*entry, [2, 5]);
        assert_eq!(repeated_factory_calls, 0);
        let (other, binding) = entries.entry_or_insert_first("other", || vec![7]);
        assert!(binding);
        other.push(9);
        assert_eq!(entries["element"], [2, 5]);
        assert_eq!(entries["other"], [7, 9]);
    }

    use super::{AtomIndex, AttDeclIndex, NameIndex};

    #[test]
    fn ordered_name_storage_has_no_phantom_empty_key() {
        use super::{BTreeMap, Box, NameStorage};

        let mut storage = <BTreeMap<Box<str>, usize> as NameStorage>::with_capacity(3);
        let items = ["other", "", ""];
        assert_eq!(
            NameStorage::find(&storage, &items, "", &|value: &&str| *value),
            None
        );
        for index in 0..items.len() {
            storage.insert_first(&items, index, &|value: &&str| *value);
        }
        assert_eq!(
            NameStorage::find(&storage, &items, "", &|value: &&str| *value),
            Some(1)
        );
        assert_eq!(
            NameStorage::find(&storage, &items, "other", &|value: &&str| *value),
            Some(0)
        );
    }
    use crate::Atom;
    use crate::Interner;
    use crate::reader::att_decl::AttDecl;
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::string::String;
    use alloc::vec::Vec;

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("n{i}")).collect()
    }

    #[test]
    fn dec10_first_lookup_after_rollback_rejects_removed_names_and_atoms() {
        let owned = names(30);
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();
        let mut interner = Interner::new();
        let atoms: Vec<_> = owned.iter().map(|name| interner.intern(name)).collect();
        for remaining in [18, 29] {
            let mut names = NameIndex::default();
            assert_eq!(names.find(&items, "n29", |s: &&str| *s), Some(29));
            assert_eq!(names.find(&items[..remaining], "n29", |s: &&str| *s), None);
            assert_eq!(
                names.find(&items[..remaining], "n17", |s: &&str| *s),
                Some(17)
            );
            let mut index = AtomIndex::default();
            assert_eq!(index.find(&atoms, atoms[29], |atom| *atom), Some(29));
            assert_eq!(
                index.find(&atoms[..remaining], atoms[29], |atom| *atom),
                None
            );
            assert_eq!(
                index.find(&atoms[..remaining], atoms[17], |atom| *atom),
                Some(17)
            );
        }
    }

    #[test]
    fn dec10_first_declaration_lookup_after_rollback_rejects_removed_elements() {
        let declarations: Vec<_> = (0..30)
            .map(|index| att_decl(&format!("e{index}"), "a"))
            .collect();
        for remaining in [18, 29] {
            let mut index = AttDeclIndex::default();
            assert_eq!(index.find(&declarations, "e29", "a"), Some(29));
            assert_eq!(index.find(&declarations[..remaining], "e29", "a"), None);
            assert_eq!(index.find(&declarations[..remaining], "e17", "a"), Some(17));
        }
    }

    #[test]
    fn name_index_keeps_tables_at_the_linear_scan_limit_unindexed() {
        let mut index = NameIndex::default();
        let owned = names(super::LINEAR_SCAN_LIMIT);
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();

        assert_eq!(index.find(&items, "n15", |s: &&str| *s), Some(15));
        assert_eq!(index.synced, usize::MIN);
        assert_eq!(index.indexed_len(), None);

        let owned = names(super::LINEAR_SCAN_LIMIT + 1);
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();
        assert_eq!(index.find(&items, "n16", |s: &&str| *s), Some(16));
        assert_eq!(index.synced, items.len());
        assert_eq!(index.indexed_len(), Some(items.len()));
    }

    #[test]
    fn name_index_keeps_the_first_duplicate_as_the_table_grows() {
        let mut index = NameIndex::default();
        let mut owned = names(20);
        owned.push(String::from("n3"));
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();

        assert_eq!(index.find(&items, "n3", |s: &&str| *s), Some(3));
        assert_eq!(index.indexed_len(), Some(20));

        owned.push(String::from("late"));
        owned.push(String::from("n7"));
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();
        assert_eq!(index.find(&items, "late", |s: &&str| *s), Some(21));
        assert_eq!(index.find(&items, "n7", |s: &&str| *s), Some(7));
        assert_eq!(index.find(&items, "absent", |s: &&str| *s), None);
        assert_eq!(index.indexed_len(), Some(21));
    }

    #[test]
    fn name_index_resyncs_when_the_table_shrinks_below_the_last_synced_length() {
        let mut index = NameIndex::default();
        let owned = names(30);
        let items: Vec<&str> = owned.iter().map(String::as_str).collect();

        // Past `LINEAR_SCAN_LIMIT`: builds the lookup index, syncing all 30 entries.
        assert_eq!(index.find(&items, "n17", |s: &&str| *s), Some(17));

        // The table "shrank" (a `NeedMore` rollback truncated it) to fewer entries than were
        // synced, but still past the linear-scan threshold: the stale index must be dropped and
        // rebuilt from scratch, not searched with out-of-range positions.
        let shrunk = &items[..18];
        assert_eq!(index.find(shrunk, "n17", |s: &&str| *s), Some(17));
        assert_eq!(index.find(shrunk, "n5", |s: &&str| *s), Some(5));
        assert_eq!(index.find(shrunk, "n25", |s: &&str| *s), None);
        assert!(index.contains(shrunk, "n5", |s: &&str| *s));
    }

    #[test]
    fn atom_index_resyncs_when_the_table_shrinks_below_the_last_synced_length() {
        let mut interner = Interner::new();
        let atoms: Vec<_> = (0..30).map(|i| interner.intern(format!("n{i}"))).collect();
        let mut index = AtomIndex::default();
        let key = |a: &Atom| *a;
        assert_eq!(index.find(&atoms, atoms[17], key), Some(17));

        let shrunk = &atoms[..18];
        assert_eq!(index.find(shrunk, atoms[17], key), Some(17));
        assert_eq!(index.find(shrunk, atoms[5], key), Some(5));
        assert_eq!(index.find(shrunk, atoms[25], key), None);
    }

    #[test]
    fn atom_index_keeps_tables_at_the_linear_scan_limit_unindexed() {
        let mut interner = Interner::new();
        let atoms: Vec<_> = (0..=super::LINEAR_SCAN_LIMIT)
            .map(|i| interner.intern(format!("n{i}")))
            .collect();
        let mut index = AtomIndex::default();
        let key = |a: &Atom| *a;

        assert_eq!(
            index.find(&atoms[..super::LINEAR_SCAN_LIMIT], atoms[15], key),
            Some(15)
        );
        assert_eq!(index.synced, usize::MIN);
        assert!(index.map.is_none());

        assert_eq!(index.find(&atoms, atoms[16], key), Some(16));
        assert_eq!(index.synced, atoms.len());
        assert_eq!(index.map.as_ref().unwrap().len(), atoms.len());
    }

    fn att_decl(element: &str, attribute: &str) -> AttDecl {
        let mut interner = Interner::new();
        AttDecl {
            element_full: Box::from(element),
            element_qname: interner.intern(element),
            element: interner.intern(element),
            attribute_full: Box::from(attribute),
            attribute_qname: interner.intern(attribute),
            attribute: interner.intern(attribute),
            value: None,
            value_offset: None,
            fixed: false,
            is_id: false,
            tokenized: false,
            att_type: AttDecl::type_name("CDATA"),
            required: false,
            external: false,
        }
    }

    #[test]
    fn att_decl_index_resyncs_when_the_table_shrinks_below_the_last_synced_length() {
        let decls: Vec<AttDecl> = (0..30).map(|i| att_decl(&format!("e{i}"), "a")).collect();
        let mut index = AttDeclIndex::default();

        assert!(index.get(&decls, "e17").is_some());
        assert_eq!(index.find(&decls, "e17", "a"), Some(17));

        let shrunk = &decls[..18];
        assert_eq!(index.find(shrunk, "e17", "a"), Some(17));
        assert_eq!(index.find(shrunk, "e5", "a"), Some(5));
        assert_eq!(index.find(shrunk, "e25", "a"), None);
        assert_eq!(index.get(shrunk, "e25").unwrap().all, [] as [usize; 0]);
        assert_eq!(index.get(shrunk, "e17").unwrap().all, [17]);
    }

    #[test]
    fn att_decl_index_keeps_tables_at_the_linear_scan_limit_unindexed() {
        let decls: Vec<AttDecl> = (0..=super::LINEAR_SCAN_LIMIT)
            .map(|i| att_decl(&format!("e{i}"), "a"))
            .collect();
        let mut index = AttDeclIndex::default();

        assert!(
            index
                .get(&decls[..super::LINEAR_SCAN_LIMIT], "e15")
                .is_none()
        );
        assert_eq!(index.synced, usize::MIN);
        assert!(index.map.is_none());
        assert!(index.empty.is_none());

        assert!(index.get(&decls, "e16").is_some());
        assert_eq!(index.synced, decls.len());
        assert_eq!(index.map.as_ref().unwrap().len(), decls.len());
    }

    #[test]
    fn att_decl_index_retains_first_duplicate_binding_when_tokenized_entries_arrive() {
        let mut declarations: Vec<_> = (0..20)
            .map(|index| att_decl("shared", &format!("a{index}")))
            .collect();
        let mut duplicate = att_decl("shared", "a0");
        duplicate.tokenized = true;
        duplicate.att_type = AttDecl::type_name("NMTOKENS");
        declarations.push(duplicate);
        let mut index = AttDeclIndex::default();
        let no_tokenized_declarations: &[usize] = &[];
        assert_eq!(
            index
                .get(&declarations, "shared")
                .unwrap()
                .tokenized
                .as_slice(),
            no_tokenized_declarations
        );
        assert_eq!(index.find(&declarations, "shared", "a0"), Some(0));
        let mut fresh = att_decl("shared", "new");
        fresh.tokenized = true;
        fresh.att_type = AttDecl::type_name("NMTOKENS");
        declarations.push(fresh);
        assert_eq!(index.get(&declarations, "shared").unwrap().tokenized, [21]);
        assert_eq!(index.find(&declarations, "shared", "new"), Some(21));
        assert_eq!(index.find(&declarations, "shared", "a0"), Some(0));
        assert_eq!(index.find(&declarations, "other", "a0"), None);
    }

    #[test]
    fn att_decl_index_records_only_declarations_with_defaults() {
        let mut decls: Vec<AttDecl> = (0..20)
            .map(|i| att_decl("shared", &format!("a{i}")))
            .collect();
        decls[3].value = Some(Box::from("three"));
        decls[14].value = Some(Box::from("fourteen"));

        let mut index = AttDeclIndex::default();
        let entry = index.get(&decls, "shared").unwrap();

        assert_eq!(entry.defaults, [3, 14]);
        assert_eq!(
            entry.default_cost,
            decls[3].default_cost() + decls[14].default_cost()
        );
    }

    #[test]
    fn att_decl_index_records_only_id_typed_declarations() {
        let mut decls: Vec<AttDecl> = (0..20)
            .map(|i| att_decl("shared", &format!("a{i}")))
            .collect();
        decls[3].att_type = AttDecl::type_name("ID");
        decls[14].att_type = AttDecl::type_name("ID");
        decls[19].att_type = AttDecl::type_name("IDREF");

        let mut index = AttDeclIndex::default();
        let entry = index.get(&decls, "shared").unwrap();

        assert_eq!(entry.ids, [3, 14]);
    }

    #[test]
    fn att_decl_index_groups_all_declarations_of_an_element_in_table_order() {
        // One element carries several attributes interleaved with other elements' declarations;
        // `all` must list exactly that element's positions, ascending, so validation reports the
        // required/`#FIXED` errors in declaration order.
        let mut decls: Vec<AttDecl> = Vec::new();
        for i in 0..20 {
            decls.push(att_decl("shared", &format!("a{i}")));
            decls.push(att_decl(&format!("other{i}"), "x"));
        }
        let mut index = AttDeclIndex::default();
        let entry = index.get(&decls, "shared").unwrap();
        let expected: Vec<usize> = (0..20).map(|i| i * 2).collect();
        assert_eq!(entry.all, expected);
    }
}
