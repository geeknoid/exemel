#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use alloc::collections::BTreeMap;

#[cfg(not(exemel_seeded_hash))]
pub(crate) use alloc::collections::{BTreeMap as Map, BTreeSet as Set};
#[cfg(exemel_seeded_hash)]
pub(crate) type Map<K, V> = hashbrown::HashMap<K, V, ahash::RandomState>;
#[cfg(exemel_seeded_hash)]
pub(crate) type Set<T> = hashbrown::HashSet<T, ahash::RandomState>;

/// An empty map with room for `capacity` entries when the backing store supports presizing.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "Dec10:beb2d7161244 The default-shadowed capacity affects only map preallocation. Actual inserts grow the same map.")]
pub(crate) fn map_with_capacity<K, V>(capacity: usize) -> Map<K, V> {
    #[cfg(exemel_seeded_hash)]
    {
        Map::with_capacity_and_hasher(capacity, ahash::RandomState::default())
    }
    #[cfg(not(exemel_seeded_hash))]
    {
        let _ = capacity;
        Map::new()
    }
}

/// An empty set with room for `capacity` entries when the backing store supports presizing.
// #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "The default-shadowed capacity affects only set preallocation. Actual inserts grow the same set.")]
pub(crate) fn set_with_capacity<T>(capacity: usize) -> Set<T> {
    #[cfg(exemel_seeded_hash)]
    {
        Set::with_capacity_and_hasher(capacity, ahash::RandomState::default())
    }
    #[cfg(not(exemel_seeded_hash))]
    {
        let _ = capacity;
        Set::new()
    }
}

// Without OS entropy, ahash falls back to fixed seeds, so these targets must keep ordered maps.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
const _: fn(Map<u8, u8>) -> BTreeMap<u8, u8> = |map| map;
