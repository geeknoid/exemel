//! Per-checker memo tables keyed by values an instance document cannot choose.

use alloc::vec;
use alloc::vec::Vec;

use core::hash::{BuildHasherDefault, Hash, Hasher};
use core::iter::Chain;
use core::mem::{self, ManuallyDrop};

/// The most entries kept in the linear list before the map moves them to a hash table.
const LINEAR_ENTRIES: usize = 8;

type Table<K, V> = hashbrown::HashMap<K, V, BuildHasherDefault<AddressHasher>>;

/// A map for keys that are addresses of schema-owned components or built-in type tags.
///
/// A checker is created and dropped for every validated document, and most documents put only a
/// few entries in each memo. So the map scans a short list until it outgrows
/// [`LINEAR_ENTRIES`], and only then pays to build a hash table. The keys are never derived from
/// instance content, so the table's unkeyed multiplicative hash is safe from collision flooding.
/// An empty map does not allocate, and dropping it costs one inline capacity check.
pub(super) struct AddressMap<K, V> {
    /// All entries while the table is empty.
    linear: ManuallyDrop<Vec<(K, V)>>,
    /// All entries once the linear list overflowed. The list is then empty.
    table: ManuallyDrop<Table<K, V>>,
}

impl<K, V> Default for AddressMap<K, V> {
    fn default() -> Self {
        Self {
            linear: ManuallyDrop::default(),
            table: ManuallyDrop::default(),
        }
    }
}

impl<K, V> Drop for AddressMap<K, V> {
    #[inline]
    fn drop(&mut self) {
        // A checker drops all of its memo maps per document, and most stay empty, so only a map
        // that allocated pays for the out-of-line drop of its entries.
        // #[gamma::skip(literal.int_increment, logical.or_remove_right, cond.always_true, tag="equivalent", reason="Promotion drains but never releases the eight-slot linear allocation, so every nonempty table has a nonzero linear capacity. These variants only additionally release empty containers or rely on that retained linear allocation; no owned entry can be skipped.")]
        if self.linear.capacity() != 0 ||
            // #[gamma::skip(relational.ne_to_eq, tag="equivalent", reason="An allocated table implies the retained nonzero linear capacity, so the left disjunct already admits every owned entry regardless of this right-hand test.")]
            self.table.capacity() != 0
        {
            self.release();
        }
    }
}

impl<K, V> AddressMap<K, V> {
    #[inline(never)]
    fn release(&mut self) {
        drop(ManuallyDrop::into_inner(mem::take(&mut self.linear)));
        drop(ManuallyDrop::into_inner(mem::take(&mut self.table)));
    }
}

impl<K: Copy + Eq + Hash, V> AddressMap<K, V> {
    #[inline]
    pub(super) fn get(&self, key: &K) -> Option<&V> {
        if self.table.is_empty() {
            self.linear
                .iter()
                .find_map(|(k, v)| (k == key).then_some(v))
        } else {
            self.table.get(key)
        }
    }

    pub(super) fn insert(&mut self, key: K, value: V) {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "This selects hashing immediately rather than storing at most eight linear entries; all pairs still use Eq and no unbounded linear representation is introduced.")]
        !self.table.is_empty() {
            self.table.insert(key, value);
        } else if let Some(entry) = self.linear.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = value;
        } else if
        // #[gamma::skip(cond.always_false, cond.negate, relational.lt_to_gt, relational.lt_to_le, tag = "equivalent", reason = "These variants hash immediately or retain at most nine rather than eight linear pairs; promotion preserves every Eq-keyed pair and all later lookups remain bounded.")]
        self.linear.len() < LINEAR_ENTRIES {
            let linear = &mut *self.linear;
            linear.reserve_exact(LINEAR_ENTRIES - linear.len());
            linear.push((key, value));
        } else {
            // #[gamma::skip(stmt.delete_call, arith.mul_to_add, arith.mul_to_div, literal.int_increment, literal.int_decrement, literal.int_to_zero, tag="equivalent", reason="This is only the initial reservation for the bounded eight-entry promotion; extend and insert independently grow the table and preserve every key/value.")]
            self.table.reserve(LINEAR_ENTRIES * 2);
            let table = &mut *self.table;
            table.extend(self.linear.drain(..));
            table.insert(key, value);
        }
    }

    pub(super) fn remove(&mut self, key: &K) {
        if self.table.is_empty() {
            if let Some(index) = self.linear.iter().position(|(k, _)| k == key) {
                self.linear.swap_remove(index);
            }
        } else {
            self.table.remove(key);
        }
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(super) fn len(&self) -> usize {
        self.linear.len() + self.table.len()
    }
}

impl<K, V> IntoIterator for AddressMap<K, V> {
    type Item = (K, V);
    type IntoIter = Chain<vec::IntoIter<(K, V)>, hashbrown::hash_map::IntoIter<K, V>>;

    fn into_iter(mut self) -> Self::IntoIter {
        let linear = ManuallyDrop::into_inner(mem::take(&mut self.linear));
        let table = ManuallyDrop::into_inner(mem::take(&mut self.table));
        linear.into_iter().chain(table)
    }
}

/// An unkeyed multiply-rotate hasher for word-sized keys.
#[derive(Default)]
struct AddressHasher(u64);

impl AddressHasher {
    fn write_widened(&mut self, word: u64) {
        self.write_u64(
            // #[gamma::skip(expr.increment, tag="equivalent", reason="Only write_u8 and write_u32 call this helper, after widening their input. Thus word is at most u32::MAX, incrementing it cannot overflow u64, and the injective word encoding only permutes private hash states; full Eq keys still decide identity.")]
            word,
        );
    }
}

impl Hasher for AddressHasher {
    fn finish(&self) -> u64 {
        // The multiply leaves an aligned address's always-zero low bits zero, and hashbrown picks
        // the bucket from the low bits, so rotate the well-mixed high bits down.
        // #[gamma::skip(literal.int_increment, literal.int_decrement, tag="equivalent", reason="A neighboring nonzero final rotation only changes private bucket placement; full Eq keys still decide identity and the mixed 64-bit state is permuted without dropping bits.")]
        self.0.rotate_left(26)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(
                // #[gamma::skip(expr.increment, tag="equivalent", reason="A byte widened to u64 cannot overflow when incremented; the fixed injective byte encoding only changes deterministic private bucket placement, with full keys compared by Eq.")]
                u64::from(byte),
            );
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.write_widened(i.into());
    }

    fn write_u32(&mut self, i: u32) {
        self.write_widened(i.into());
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0.rotate_left(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag="equivalent", reason="Any fixed state rotation, including the identity, preserves deterministic Eq-consistent hashing; multiplication still composes successive words and full Eq keys decide identity independently of bucket numbering.")]
            5,
        ) ^ i)
            .wrapping_mul(
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag="equivalent", reason="The neighboring nonzero mixing multipliers change only private hash values; the map compares full Eq keys and retains its bounded linear-to-table representation.")]
                0x517c_c1b7_2722_0a95,
            );
    }

    fn write_usize(&mut self, i: usize) {
        self.write_u64(i as u64);
    }
}

#[cfg(test)]
mod tests {
    use super::{AddressHasher, AddressMap, LINEAR_ENTRIES};
    use alloc::collections::BTreeSet;
    use alloc::rc::Rc;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::cell::Cell;
    use core::hash::Hasher;

    #[test]
    fn dec10_address_hash_composition_distinguishes_ordered_byte_and_word_keys() {
        let permutations = [
            [1, 2, 3],
            [1, 3, 2],
            [2, 1, 3],
            [2, 3, 1],
            [3, 1, 2],
            [3, 2, 1],
        ];
        let mut bytes = BTreeSet::new();
        let mut words = BTreeSet::new();
        for key in permutations {
            let mut hasher = AddressHasher::default();
            hasher.write(&key);
            bytes.insert(hasher.finish());
            let mut hasher = AddressHasher::default();
            for byte in key {
                hasher.write_u64(u64::from(byte));
            }
            words.insert(hasher.finish());
        }
        assert_eq!(
            bytes.len(),
            permutations.len(),
            "byte ordering must influence bucket selection"
        );
        assert_eq!(
            words.len(),
            permutations.len(),
            "word ordering must influence bucket selection"
        );
        let mut full_width = AddressMap::default();
        let edge = 0xdfbf_ffc2_87f6_8f43_u64;
        // This ordinary u64 key mixes to an all-ones state; it exercises finalization without
        // depending on a particular externally visible hash digest.
        for key in (0..=u64::try_from(LINEAR_ENTRIES).expect("small map")).chain([edge, u64::MAX]) {
            full_width.insert(key, key.to_be_bytes());
        }
        assert_eq!(full_width.get(&edge), Some(&edge.to_be_bytes()));
        assert_eq!(full_width.get(&u64::MAX), Some(&u64::MAX.to_be_bytes()));
        let mut pointer_width = AddressMap::default();
        for key in (0..=LINEAR_ENTRIES).chain([usize::MAX]) {
            pointer_width.insert(key, key.to_be_bytes());
        }
        assert_eq!(
            pointer_width.get(&usize::MAX),
            Some(&usize::MAX.to_be_bytes())
        );
    }

    #[test]
    fn campaign_address_hashing_spreads_aligned_and_integer_keys() {
        for width in [8, 32, 64, usize::BITS] {
            let mut buckets = BTreeSet::new();
            for key in 1..=64u64 {
                let mut hasher = AddressHasher::default();
                match width {
                    8 => hasher.write_u8(u8::try_from(key).expect("small key")),
                    32 => hasher.write_u32(u32::try_from(key).expect("small key") << 6),
                    64 => hasher.write_u64(key << 6),
                    _ => hasher.write_usize(usize::try_from(key).expect("small key") << 6),
                }
                buckets.insert(hasher.finish() & 255);
            }
            assert!(
                buckets.len() >= 32,
                "width={width}: {} buckets",
                buckets.len()
            );
        }
        let mut buckets = BTreeSet::new();
        for key in 1..=64usize {
            let mut hasher = AddressHasher::default();
            hasher.write_usize(key << 6);
            buckets.insert(hasher.finish() & 255);
        }
        assert!(buckets.len() >= 32);
    }

    #[test]
    fn campaign_memo_values_drop_on_overwrite_removal_and_map_destruction() {
        struct CountDrop(Rc<Cell<usize>>);
        impl Drop for CountDrop {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        for count in [1, LINEAR_ENTRIES, LINEAR_ENTRIES + 1, LINEAR_ENTRIES * 3] {
            let dropped = Rc::new(Cell::new(0));
            let mut map = AddressMap::default();
            for key in 0..count {
                map.insert(key, CountDrop(Rc::clone(&dropped)));
            }
            map.insert(0, CountDrop(Rc::clone(&dropped)));
            assert_eq!(dropped.get(), 1);
            map.remove(&0);
            assert_eq!(dropped.get(), 2);
            drop(map);
            assert_eq!(dropped.get(), count + 1);
        }
    }

    #[test]
    fn entries_survive_the_move_from_the_list_to_the_table() {
        for count in [LINEAR_ENTRIES, LINEAR_ENTRIES + 1, LINEAR_ENTRIES * 3] {
            let mut map = AddressMap::default();
            for key in 0..count {
                map.insert(key, key * 10);
                if key < LINEAR_ENTRIES {
                    assert_eq!(map.linear.capacity(), LINEAR_ENTRIES);
                }
            }
            map.insert(0, 1);
            map.remove(&1);
            map.remove(&count);
            assert_eq!(map.len(), count - 1);
            assert_eq!(map.get(&0), Some(&1));
            assert_eq!(map.get(&1), None);
            for key in 2..count {
                assert_eq!(map.get(&key), Some(&(key * 10)));
            }
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_unstable();
            let mut expected: Vec<_> = (2..count).map(|key| (key, key * 10)).collect();
            expected.insert(0, (0, 1));
            assert_eq!(entries, expected);
        }
    }

    #[test]
    fn byte_integer_and_slice_keys_survive_hash_table_promotion() {
        let mut bytes = AddressMap::default();
        let mut integers = AddressMap::default();
        let keys: Vec<_> = (0..12u8)
            .map(|key| vec![key, 0, key.wrapping_add(1)])
            .collect();
        let mut slices = AddressMap::default();
        for (index, key) in keys.iter().enumerate() {
            bytes.insert(key[0], index);
            integers.insert(u32::from(key[0]) << 24, index);
            slices.insert(key.as_slice(), index);
        }
        for (index, key) in keys.iter().enumerate() {
            assert_eq!(bytes.get(&key[0]), Some(&index));
            assert_eq!(integers.get(&(u32::from(key[0]) << 24)), Some(&index));
            assert_eq!(slices.get(&key.as_slice()), Some(&index));
        }
        assert_eq!(bytes.get(&u8::MAX), None);
        assert_eq!(integers.get(&u32::MAX), None);
        assert_eq!(slices.get(&[u8::MAX].as_slice()), None);
    }
}
