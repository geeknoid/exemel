use alloc::vec::{IntoIter, Vec};
#[cfg(test)]
use core::cell::Cell;
use core::slice;

#[cfg(test)]
std::thread_local! {
    static SEARCHES: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ReachPositions(Vec<usize>);

impl ReachPositions {
    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    // #[gamma::skip(fn_value.bool_false, tag="timeout", reason="An exhausted reachability frontier must terminate the content-model search.")]
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn contains(&self, value: usize) -> bool {
        self.0.binary_search(&value).is_ok()
    }

    pub(super) fn insert(&mut self, value: usize) -> bool {
        if self.0.last().is_none_or(|last| *last < value) {
            self.0.push(value);
            return true;
        }
        #[cfg(test)]
        SEARCHES.with(|count| count.set(count.get() + 1));
        match self.0.binary_search(&value) {
            Ok(_) => false,
            Err(at) => {
                self.0.insert(at, value);
                true
            }
        }
    }
}

impl From<[usize; 1]> for ReachPositions {
    fn from(values: [usize; 1]) -> Self {
        Self(Vec::from(values))
    }
}

impl FromIterator<usize> for ReachPositions {
    fn from_iter<T: IntoIterator<Item = usize>>(iter: T) -> Self {
        let mut output = Self::default();
        output.extend(iter);
        output
    }
}

impl Extend<usize> for ReachPositions {
    fn extend<T: IntoIterator<Item = usize>>(&mut self, iter: T) {
        for value in iter {
            self.insert(value);
        }
    }
}

impl<'a> Extend<&'a usize> for ReachPositions {
    fn extend<T: IntoIterator<Item = &'a usize>>(&mut self, iter: T) {
        self.extend(iter.into_iter().copied());
    }
}

impl IntoIterator for ReachPositions {
    type Item = usize;
    type IntoIter = IntoIter<usize>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'a> IntoIterator for &'a ReachPositions {
    type Item = &'a usize;
    type IntoIter = slice::Iter<'a, usize>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn campaign_sorted_reachability_growth_avoids_repeated_searches() {
        SEARCHES.with(|count| count.set(0));
        let mut positions = ReachPositions::default();
        for value in (0..256).step_by(2) {
            assert!(positions.insert(value));
        }
        assert_eq!(SEARCHES.with(Cell::get), 0);
        assert!(positions.insert(3));
        assert_eq!(SEARCHES.with(Cell::get), 1);
        assert!(!positions.insert(3));
        assert_eq!(SEARCHES.with(Cell::get), 2);
        assert_eq!(positions.len(), 129);
    }

    #[test]
    fn campaign_reachable_positions_report_new_out_of_order_insertions() {
        let mut positions = ReachPositions::default();
        assert!(positions.insert(5));
        assert!(positions.insert(1));
        assert!(positions.insert(3));
        assert!(!positions.insert(3));
        assert!(!positions.insert(5));
        assert_eq!(positions.into_iter().collect::<Vec<_>>(), vec![1, 3, 5]);
    }
}
