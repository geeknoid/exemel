//! Hash-flood-resistant point-lookup collections with a deterministic ordered fallback.

#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeMap;
#[cfg(not(exemel_seeded_hash))]
use alloc::collections::BTreeSet;

#[cfg(not(exemel_seeded_hash))]
pub(super) type Map<K, V> = BTreeMap<K, V>;
#[cfg(exemel_seeded_hash)]
pub(super) type Map<K, V> = ahash::AHashMap<K, V>;
#[cfg(not(exemel_seeded_hash))]
pub(super) type Set<T> = BTreeSet<T>;
#[cfg(exemel_seeded_hash)]
pub(super) type Set<T> = ahash::AHashSet<T>;

/// An empty set with room for `capacity` entries when the backing store supports presizing.
pub(super) fn set_with_capacity<T>(capacity: usize) -> Set<T> {
    #[cfg(exemel_seeded_hash)]
    {
        Set::with_capacity(capacity)
    }
    #[cfg(not(exemel_seeded_hash))]
    {
        let _ = capacity;
        Set::new()
    }
}
