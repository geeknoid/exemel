//! The canonical keys of a list type's `enumeration` facet.

use alloc::string::String;
use alloc::vec::Vec;

/// The distinct canonical item sequences of a list type's enumeration values.
///
/// A key is every canonical item followed by a NUL. XML text cannot contain NUL, so the encoding
/// is injective. All keys share one buffer, so the set costs two allocations rather than one per
/// item and one per value, which matters most when a compiled schema is dropped.
#[derive(Debug, Default)]
pub(super) struct ListEnumerationKeys {
    text: String,
    /// The byte range of each key in `text`, sorted by key and without duplicates once sealed.
    ranges: Vec<(usize, usize)>,
}

impl ListEnumerationKeys {
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    pub(super) fn vector_slack(&self) -> (usize, usize) {
        (
            (self.ranges.capacity() - self.ranges.len()) * size_of::<(usize, usize)>(),
            1,
        )
    }

    /// Append one canonical item to `key` in the encoding [`Self::contains`] expects.
    pub(super) fn push_item(key: &mut String, item: &str) {
        key.push_str(item);
        Self::end_item(key);
    }

    /// End an item that the caller wrote into `key` directly.
    pub(super) fn end_item(key: &mut String) {
        key.push('\0');
    }

    /// Add a key built with [`Self::push_item`].
    pub(super) fn push_key(&mut self, key: &str) {
        let start = self.text.len();
        self.text.push_str(key);
        self.ranges.push((start, self.text.len()));
    }

    /// Sort and deduplicate the finished keys so [`Self::contains`] can search them.
    pub(super) fn seal(mut self) -> Self {
        let text = self.text.as_str();
        self.ranges
            .sort_unstable_by(|&(a0, a1), &(b0, b1)| text[a0..a1].cmp(&text[b0..b1]));
        self.ranges
            .dedup_by(|&mut (a0, a1), &mut (b0, b1)| text[a0..a1] == text[b0..b1]);
        self.ranges.shrink_to_fit();
        self.text.shrink_to_fit();
        self
    }

    /// Whether `key`, built with [`Self::push_item`], is one of the enumerated values.
    pub(super) fn contains(&self, key: &str) -> bool {
        self.ranges
            .binary_search_by(|&(start, end)| self.text[start..end].cmp(key))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::ListEnumerationKeys;
    use alloc::string::String;

    #[test]
    fn campaign_sealed_list_keys_deduplicate_and_release_builder_slack() {
        let mut keys = ListEnumerationKeys::default();
        keys.text.reserve(2048);
        keys.ranges.reserve(128);
        for items in [&["a"][..], &["a"], &[], &["b", "c"], &["a"]] {
            keys.push_key(&key(items));
        }
        let keys = keys.seal();
        assert_eq!(keys.ranges.len(), 3);
        assert_eq!(keys.ranges.capacity(), 3);
        assert_eq!(keys.text.capacity(), keys.text.len());
        assert!(keys.contains(&key(&[])));
        assert!(keys.contains(&key(&["a"])));
        assert!(!keys.contains(&key(&["a", ""])));
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn campaign_list_key_slack_reports_retained_vector_storage() {
        let mut keys = ListEnumerationKeys::default();
        keys.ranges.reserve(16);
        keys.push_key("a\0");
        let (bytes, allocations) = keys.vector_slack();
        assert!(bytes >= 15 * size_of::<(usize, usize)>());
        assert_eq!(allocations, 1);
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn dec10_sealed_list_keys_contribute_one_vector_but_no_unused_model_bytes() {
        let mut keys = ListEnumerationKeys::default();
        keys.push_key("a\0");
        keys.push_key("b\0");
        let keys = keys.seal();
        assert!(keys.contains("a\0"));
        assert!(keys.contains("b\0"));
        assert!(!keys.contains("c\0"));
        let mut schema = super::super::super::schema::Schema::new();
        schema.preparation.list_enumerations.insert(1, keys);
        assert_eq!(
            super::super::model_diagnostics::model_vector_slack(&schema),
            [0, 0, 0, 0, 3, 0, 0]
        );
    }

    fn key(items: &[&str]) -> String {
        let mut key = String::new();
        for item in items {
            ListEnumerationKeys::push_item(&mut key, item);
        }
        key
    }

    #[test]
    fn keys_match_whole_item_sequences_only() {
        let mut keys = ListEnumerationKeys::default();
        for value in [&["2", "3"][..], &["1"], &[], &["1"], &["12"]] {
            keys.push_key(&key(value));
        }
        let keys = keys.seal();
        assert_eq!(keys.ranges.len(), 4);
        for present in [&["2", "3"][..], &["1"], &[], &["12"]] {
            assert!(keys.contains(&key(present)), "{present:?}");
        }
        for absent in [
            &["2"][..],
            &["3"],
            &["1", "2"],
            &["23"],
            &[""],
            &["2", "3", ""],
        ] {
            assert!(!keys.contains(&key(absent)), "{absent:?}");
        }
    }
}
