//! A set of node positions within one navigator.

use alloc::collections::BTreeSet;
use alloc::vec;
use alloc::vec::Vec;

use crate::dom::{Navigator, NodeAccessError, NodeHandle, NodeSource};
use core::slice;

#[cfg(feature = "dsig")]
use super::CanonicalizerError;

const WORD_BITS: usize = u64::BITS as usize;
const MIN_SPARSE_THRESHOLD: usize = 64;

enum Storage {
    Sparse(BTreeSet<usize>),
    Dense(Vec<u64>),
}

/// A set of node positions in one navigator.
///
/// Small subsets stay in a sparse sorted set so subset canonicalization over a large document does
/// not allocate or scan a whole-document bitset per reference. Once a set grows beyond
/// `max(64, capacity / 64)` entries it promotes to a dense bitset whose allocation and scan cost
/// are proportional to the set size.
pub(super) struct PositionSet {
    storage: Storage,
    capacity: usize,
    len: usize,
}

impl PositionSet {
    /// An empty set that can hold every position in `doc`.
    pub(super) fn new(doc: &(impl Navigator + ?Sized)) -> Self {
        Self {
            storage: Storage::Sparse(BTreeSet::new()),
            capacity: doc.storage_len(),
            len: 0,
        }
    }

    /// An empty set that starts in dense bitset storage when `expected_len` already exceeds the
    /// sparse threshold, avoiding throwaway `BTreeSet` node allocations before promotion.
    pub(super) fn with_capacity_hint(doc: &(impl Navigator + ?Sized), expected_len: usize) -> Self {
        let capacity = doc.storage_len();
        let storage = if expected_len > Self::sparse_threshold_for(capacity) {
            Storage::Dense(vec![0; capacity.div_ceil(WORD_BITS)])
        } else {
            Storage::Sparse(BTreeSet::new())
        };
        Self {
            storage,
            capacity,
            len: 0,
        }
    }

    /// Resolve each handle in `doc` and collect the positions.
    pub(super) fn resolve(
        doc: &(impl Navigator + ?Sized),
        handles: impl IntoIterator<Item = NodeHandle>,
    ) -> Result<Self, NodeAccessError> {
        let iter = handles.into_iter();
        let mut set = Self::with_capacity_hint(doc, iter.size_hint().0);
        for handle in iter {
            set.insert(doc.storage_resolve(handle)?);
        }
        Ok(set)
    }

    /// Resolve each handle in `doc`, debiting `charge` for every handle visited.
    #[cfg(feature = "dsig")]
    pub(super) fn resolve_metered(
        doc: &(impl Navigator + ?Sized),
        handles: impl IntoIterator<Item = NodeHandle>,
        charge: &(dyn Fn(u64) -> crate::Result<()> + Send + Sync),
    ) -> Result<Self, CanonicalizerError> {
        let iter = handles.into_iter();
        let mut set = Self::with_capacity_hint(doc, iter.size_hint().0);
        for handle in iter {
            charge(1)?;
            set.insert(doc.storage_resolve(handle).map_err(crate::Error::from)?);
        }
        Ok(set)
    }

    pub(super) const fn is_dense(&self) -> bool {
        matches!(self.storage, Storage::Dense(_))
    }

    /// Switch to dense storage immediately if currently sparse.
    pub(super) fn ensure_dense(&mut self) {
        self.promote_to_dense();
    }

    /// Add `position`, and return whether it was absent.
    pub(super) fn insert(&mut self, position: usize) -> bool {
        let absent = match &mut self.storage {
            Storage::Sparse(sparse) => {
                if !sparse.insert(position) {
                    return false;
                }
                if sparse.len() > self.sparse_threshold() {
                    self.promote_to_dense();
                }
                true
            }
            Storage::Dense(words) => {
                let bit = 1 << (position % WORD_BITS);
                let word = &mut words[position / WORD_BITS];
                let absent = *word & bit == 0;
                *word |= bit;
                absent
            }
        };
        self.len += usize::from(absent);
        absent
    }

    const fn sparse_threshold(&self) -> usize {
        Self::sparse_threshold_for(self.capacity)
    }

    const fn sparse_threshold_for(capacity: usize) -> usize {
        let words = capacity / WORD_BITS;
        if words > MIN_SPARSE_THRESHOLD {
            words
        } else {
            MIN_SPARSE_THRESHOLD
        }
    }

    fn promote_to_dense(&mut self) {
        let Storage::Sparse(sparse) = &self.storage else {
            return;
        };
        let mut words = vec![0; self.capacity.div_ceil(WORD_BITS)];
        for &position in sparse {
            words[position / WORD_BITS] |= 1 << (position % WORD_BITS);
        }
        self.storage = Storage::Dense(words);
    }

    pub(super) fn contains(&self, position: usize) -> bool {
        match &self.storage {
            Storage::Sparse(sparse) =>
            // #[gamma::skip(logical.and_remove_left, tag = "equivalent", reason = "BTreeSet::contains always returns false on an empty set, so !sparse.is_empty() is purely a fast-path shortcut.")]
            {
                !sparse.is_empty() && sparse.contains(&position)
            }
            Storage::Dense(words) => words
                .get(position / WORD_BITS)
                .is_some_and(|word| word & (1 << (position % WORD_BITS)) != 0),
        }
    }

    pub(super) const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) const fn len(&self) -> usize {
        self.len
    }

    /// The positions in ascending order.
    pub(super) fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        match &self.storage {
            Storage::Sparse(sparse) => PositionIter::Sparse(sparse.iter()),
            Storage::Dense(words) => PositionIter::Dense {
                words: words.iter(),
                index: 0,
                current: 0,
            },
        }
    }
}

enum PositionIter<'a> {
    Sparse(alloc::collections::btree_set::Iter<'a, usize>),
    Dense {
        words: slice::Iter<'a, u64>,
        index: usize,
        current: u64,
    },
}

impl Iterator for PositionIter<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        match self {
            Self::Sparse(iter) => iter.next().copied(),
            Self::Dense {
                words,
                index,
                current,
            } => {
                while *current == 0 {
                    let &word = words.next()?;
                    *current = word;
                    *index += 1;
                }
                let bit = current.trailing_zeros() as usize;
                // #[gamma::skip(stmt.delete_assign, assign.and_to_or, tag = "outofmem", reason = "The bit iterator must remove its lowest bit to terminate.")]
                *current &=
                    // #[gamma::skip(arith.sub_to_add, arith.sub_to_div, tag = "outofmem", reason = "These mutations do not clear the lowest set bit and make iteration nonterminating.")]
                    *current -
                        // #[gamma::skip(literal.int_decrement, tag = "outofmem", reason = "Subtracting zero leaves the bit iterator unchanged forever.")]
                        1;
                Some((*index - 1) * WORD_BITS + bit)
            }
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::Document;
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;

    #[test]
    fn membership_spans_word_boundaries_and_iterates_in_order() {
        let mut xml = String::from("<r>");
        for _ in 0..140 {
            xml.push_str("<e/>");
        }
        xml.push_str("</r>");
        let doc = Document::parse(StringEventReader::from_str(&xml)).expect("valid document");
        let mut set = PositionSet::new(&doc);
        assert!(set.is_empty());
        for position in [0, 63, 64, 127, 128, 129] {
            assert!(set.insert(position));
        }
        assert!(!set.insert(64));
        assert_eq!(set.len(), 6);
        assert!(set.contains(63) && set.contains(64) && set.contains(129));
        assert!(!set.contains(1) && !set.contains(65) && !set.contains(100_000));
        assert_eq!(
            set.iter().collect::<Vec<_>>(),
            vec![0, 63, 64, 127, 128, 129]
        );
    }

    #[test]
    fn sparse_set_promotes_to_dense_preserving_membership_and_order() {
        let mut xml = String::from("<r>");
        for _ in 0..140 {
            xml.push_str("<e/>");
        }
        xml.push_str("</r>");
        let doc = Document::parse(StringEventReader::from_str(&xml)).expect("valid document");
        let mut set = PositionSet::new(&doc);
        assert!(matches!(set.storage, Storage::Sparse(_)));
        let threshold = set.sparse_threshold();
        let expected: Vec<usize> = (0..=threshold + 5).rev().collect();
        for &position in &expected {
            assert!(set.insert(position));
        }
        assert!(matches!(set.storage, Storage::Dense(_)));
        assert!(!set.insert(0));
        assert!(!set.insert(threshold + 5));
        assert_eq!(set.len(), expected.len());
        for position in 0..=threshold + 5 {
            assert!(set.contains(position));
        }
        assert!(!set.contains(threshold + 6));
        let sorted: Vec<usize> = (0..=threshold + 5).collect();
        assert_eq!(set.iter().collect::<Vec<_>>(), sorted);

        // Promoting an already-dense set is an idempotent no-op.
        set.promote_to_dense();
        assert!(matches!(set.storage, Storage::Dense(_)));
        assert_eq!(set.iter().collect::<Vec<_>>(), sorted);
    }

    #[test]
    fn resolve_rejects_a_foreign_handle() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid document");
        let other = Document::parse(StringEventReader::from_str("<r/>")).expect("valid document");
        let foreign = other.root_handle().as_node();
        assert!(matches!(
            PositionSet::resolve(&doc, [foreign]),
            Err(NodeAccessError::InvalidHandle)
        ));
        let own = PositionSet::resolve(&doc, [doc.root_handle().as_node()]).expect("own handle");
        assert_eq!(own.len(), 1);
    }

    #[test]
    fn capacity_hint_insert_and_ensure_dense_follow_the_sparse_threshold() {
        let mut xml = String::from("<r>");
        for _ in 0..140 {
            xml.push_str("<e/>");
        }
        xml.push_str("</r>");
        let doc = Document::parse(StringEventReader::from_str(&xml)).expect("valid document");
        let threshold = PositionSet::new(&doc).sparse_threshold();

        assert!(!PositionSet::with_capacity_hint(&doc, 0).is_dense());
        assert!(!PositionSet::with_capacity_hint(&doc, threshold).is_dense());
        assert!(PositionSet::with_capacity_hint(&doc, threshold + 1).is_dense());

        let mut set = PositionSet::new(&doc);
        for position in 0..threshold {
            assert!(set.insert(position));
        }
        assert!(!set.is_dense());
        assert!(set.insert(threshold));
        assert!(set.is_dense());
        assert_eq!(set.len(), threshold + 1);

        let mut manual = PositionSet::new(&doc);
        assert!(manual.insert(3));
        assert!(manual.insert(70));
        assert!(!manual.is_dense());
        manual.ensure_dense();
        assert!(manual.is_dense());
        assert!(manual.contains(3) && manual.contains(70));
        assert!(!manual.contains(4));
    }

    #[cfg(feature = "dsig")]
    #[test]
    fn resolve_metered_propagates_foreign_handle_error() {
        let doc = Document::parse(StringEventReader::from_str("<r/>")).expect("valid document");
        let other = Document::parse(StringEventReader::from_str("<r/>")).expect("valid document");
        let foreign = other.root_handle().as_node();
        let err = PositionSet::resolve_metered(&doc, [foreign], &|_| Ok(()))
            .err()
            .expect("foreign handle must return an error");
        assert_eq!(err.category(), crate::ErrorCategory::InvalidInput);
    }
}
