//! The configured inclusive prefixes, indexed for membership tests.

use alloc::boxed::Box;
use alloc::string::String;
use core::fmt;
use core::hash::{Hash, Hasher};

/// A sorted, deduplicated prefix list with logarithmic membership lookup.
///
/// Signatures can supply the list, so lookup must not depend on unkeyed hash collisions.
/// Equality, hashing, and `Debug` see only the sorted list.
pub(super) struct PrefixList {
    sorted: Box<[String]>,
}

impl PrefixList {
    pub(super) fn new(prefixes: &[String]) -> Self {
        let mut sorted = prefixes.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let sorted = sorted.into_boxed_slice();
        Self { sorted }
    }

    pub(super) fn contains(&self, prefix: &str) -> bool {
        self.sorted
            .binary_search_by(|listed| listed.as_str().cmp(prefix))
            .is_ok()
    }
}

impl fmt::Debug for PrefixList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.sorted.fmt(f)
    }
}

impl PartialEq for PrefixList {
    // #[gamma::skip(fn_value.bool_true, tag = "equivalent", reason = "this private type is compared only by CanonicalizationEngine after equal configurations have established identical immutable prefix lists; build derives both sorted caches from those lists")]
    fn eq(&self, other: &Self) -> bool {
        self.sorted == other.sorted
    }
}

impl Eq for PrefixList {}

impl Hash for PrefixList {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.sorted.hash(state);
    }
}
