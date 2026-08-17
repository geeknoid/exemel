use super::super::secure_collections::{Set, set_with_capacity};
use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

/// Up to 8 enumeration keys stay in a vector and are scanned; larger facets use a hash set.
const SMALL_KEYS: usize = 8;

pub(super) enum EnumerationKeys {
    Single(String),
    Small(Vec<String>),
    Indexed(Set<String>),
}

impl EnumerationKeys {
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    pub(super) fn vector_slack(&self) -> (usize, usize) {
        match self {
            Self::Small(keys) => ((keys.capacity() - keys.len()) * size_of::<String>(), 1),
            _ => (0, 0),
        }
    }

    pub(super) fn contains(&self, value: &str) -> bool {
        match self {
            Self::Single(key) => key == value,
            Self::Small(keys) => keys.iter().any(|key| key == value),
            Self::Indexed(keys) => keys.contains(value),
        }
    }

    fn insert(&mut self, value: String, capacity: usize) {
        match self {
            Self::Single(key) => {
                if key == &value {
                    return;
                }
                let mut keys = Vec::with_capacity(capacity.clamp(2, SMALL_KEYS));
                keys.push(mem::take(key));
                keys.push(value);
                *self = Self::Small(keys);
            }
            Self::Small(keys) => {
                if keys.contains(&value) {
                    return;
                }
                if keys.len() < SMALL_KEYS {
                    keys.push(value);
                } else {
                    let mut indexed = set_with_capacity(capacity.max(
                        // #[gamma::skip(arith.mul_to_div, arith.mul_to_add, expr.decrement, expr.increment, literal.int_increment, literal.int_decrement, literal.int_to_zero, tag="equivalent", reason="At promotion the set inserts exactly the same nine keys and grows as needed; changing the bounded initial reservation cannot change membership.")]
                        SMALL_KEYS * 2,
                    ));
                    indexed.extend(mem::take(keys));
                    indexed.insert(value);
                    *self = Self::Indexed(indexed);
                }
            }
            Self::Indexed(keys) => {
                keys.insert(value);
            }
        }
    }
}

impl FromIterator<String> for EnumerationKeys {
    fn from_iter<T: IntoIterator<Item = String>>(iter: T) -> Self {
        let mut values = iter.into_iter();
        let capacity =
        // #[gamma::skip(fallback.unwrap_or_to_default, tag = "equivalent", reason = "For an unknown upper bound this changes only an initial hint from sixteen to zero: small-vector hints clamp to two through eight and shrink at completion; indexed hints still clamp to at least sixteen. Every value is still inserted.")]
        values.size_hint().1.unwrap_or(
            // #[gamma::skip(arith.mul_to_add, arith.mul_to_div, expr.decrement, expr.increment, literal.int_increment, literal.int_to_zero, literal.int_decrement, tag="equivalent", reason="For iterators without an upper bound this is only an initial capacity hint: small storage clamps and shrinks, and indexed storage grows on insertion.")]
            SMALL_KEYS * 2,
        );
        let mut keys = match values.next() {
            Some(value) => Self::Single(value),
            None => Self::Small(Vec::new()),
        };
        for value in values {
            keys.insert(value, capacity);
        }

        match &mut keys {
            Self::Single(_) => {}
            Self::Small(keys) => {
                // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="Small enumeration storage is bounded by eight keys before this shrink; retaining that fixed capacity preserves membership and a bounded footprint.")]
                keys.shrink_to_fit();
            }
            Self::Indexed(keys) => {
                #[cfg(exemel_seeded_hash)]
                keys.shrink_to_fit();
                #[cfg(not(exemel_seeded_hash))]
                let _ = keys;
            }
        }
        keys
    }
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::panic,
        reason = "unexpected enumeration-storage variants fail the regression"
    )]
    use super::*;
    use alloc::format;

    #[test]
    #[cfg(exemel_seeded_hash)]
    fn campaign_promotion_preserves_the_capacity_hint_at_bucket_boundaries() {
        for capacity in 16..=64 {
            let expected: Set<String> = set_with_capacity(capacity);
            let mut keys = EnumerationKeys::Single(String::from("0"));
            for index in 1..=SMALL_KEYS {
                keys.insert(format!("{index}"), capacity);
            }
            match keys {
                EnumerationKeys::Indexed(actual) => {
                    assert_eq!(actual.capacity(), expected.capacity(), "hint {capacity}");
                }
                _ => panic!("nine distinct keys must promote to indexed storage"),
            }
        }
    }

    #[test]
    fn campaign_enumeration_promotes_only_after_eight_distinct_values() {
        let mut keys = EnumerationKeys::Single(String::from("0"));
        keys.insert(String::from("1"), 8);
        keys.insert(String::from("1"), 8);
        assert!(matches!(&keys, EnumerationKeys::Small(values) if values.len() == 2));
        for index in 2..SMALL_KEYS {
            keys.insert(format!("{index}"), 8);
            assert!(matches!(&keys, EnumerationKeys::Small(values) if values.len() == index + 1));
        }
        keys.insert(String::from("8"), 8);
        assert!(matches!(keys, EnumerationKeys::Indexed(_)));
        for index in 0..=SMALL_KEYS {
            assert!(keys.contains(&format!("{index}")));
        }
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn campaign_enumeration_slack_reports_retained_vector_storage() {
        let mut values = Vec::with_capacity(16);
        values.push(String::from("one"));
        let keys = EnumerationKeys::Small(values);
        let (bytes, allocations) = keys.vector_slack();
        assert!(bytes >= 15 * size_of::<String>());
        assert_eq!(allocations, 1);
    }

    #[test]
    fn latest_insertion_keeps_duplicate_storage_and_capacity_bounded() {
        for (capacity, expected) in [(0, 2), (1, 2), (2, 2), (7, 7), (8, 8), (usize::MAX, 8)] {
            let mut keys = EnumerationKeys::Single(String::from("a"));
            keys.insert(String::from("a"), capacity);
            assert!(matches!(keys, EnumerationKeys::Single(_)));
            keys.insert(String::from("b"), capacity);
            match &keys {
                EnumerationKeys::Small(values) => {
                    assert_eq!(values, &["a", "b"]);
                    assert_eq!(values.capacity(), expected);
                }
                _ => panic!("two distinct keys use bounded vector storage"),
            }
            assert!(keys.contains("a") && keys.contains("b"));
            assert!(!keys.contains("c"));
        }
    }

    #[test]
    fn small_and_indexed_keys_preserve_deduplicated_membership() {
        let small: EnumerationKeys = ["z", "a", "z"].into_iter().map(String::from).collect();
        assert!(small.contains("a"));
        assert!(small.contains("z"));
        assert!(!small.contains("m"));
        let indexed: EnumerationKeys = (0..32)
            .flat_map(|index| [format!("v{index}"), format!("v{index}")])
            .collect();
        for index in 0..32 {
            assert!(indexed.contains(&format!("v{index}")));
        }
        assert!(!indexed.contains("v32"));
    }
}
