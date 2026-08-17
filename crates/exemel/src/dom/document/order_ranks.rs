//! Document-order ranks for every arena slot of an edited document, spaced so that an insert can
//! rank its nodes in place instead of ranking the whole arena again.

#[cfg(feature = "std")]
use core::cmp::Ordering;

use alloc::vec;
use alloc::vec::Vec;

/// The rank of a slot that has none. Comparisons involving it use the structural order.
const UNRANKED: u32 = u32::MAX;

/// Where in a free rank interval newly ranked nodes go.
///
/// Packing away from the side the next insert is likely to come from leaves it the widest
/// interval: appends go low, so the space after them stays free, and prepends go high.
#[cfg(feature = "std")]
#[derive(Clone, Copy, Debug)]
pub(super) enum Pack {
    /// In the lower half of the interval.
    Low,
    /// In the upper half of the interval.
    High,
    /// On consecutive ranks right after its start, for nodes that no insert lands among.
    Adjacent,
}

/// Preorder ranks of the arena, with gaps between consecutive ranks.
///
/// The main tree (the one rooted at the document node) takes ranks from `gap` upward in steps of
/// `gap`, and the other parentless trees follow from `tree_end`, so the main tree has as much free
/// room after its last node as it uses. Arenas too large for gaps get dense ranks and drop the cache
/// on the first edit that needs room.
#[derive(Debug)]
pub(super) struct OrderRanks {
    ranks: Vec<u32>,
    gap: u32,
    tree_end: u32,
    gapped: bool,
}

impl OrderRanks {
    #[cfg(test)]
    pub(super) fn dense_for_test(len: usize) -> Self {
        Self {
            ranks: vec![UNRANKED; len],
            gap: 1,
            tree_end: 0,
            gapped: false,
        }
    }

    /// All `len` slots unranked, ready for [`Self::assign`].
    pub(super) fn unranked(len: usize) -> Self {
        let (gap, tree_end, gapped) = spacing(
            // #[gamma::skip(expr.increment, tag = "equivalent", reason = "This is the spacing heuristic, not the rank-vector length. Reserving gaps for one extra slot preserves ordered disjoint rank spans; placement falls back to rebuilding when gaps run out. Arena allocation bounds keep len+1 representable.")]
            len,
        );
        Self {
            ranks: vec![UNRANKED; len],
            gap,
            tree_end,
            gapped,
        }
    }

    /// The rank of the main tree's root.
    pub(super) const fn first(&self) -> u32 {
        if self.gapped { self.gap } else { 0 }
    }

    /// The rank after `rank` in a fresh build.
    pub(super) const fn next(&self, rank: u32) -> u32 {
        rank + self.gap
    }

    /// Close the main tree, whose next free rank is `next`, and return the first rank of the other
    /// trees.
    pub(super) fn end_main_tree(&mut self, next: u32) -> u32 {
        if !self.gapped {
            self.tree_end = next;
        }
        self.tree_end
    }

    pub(super) fn assign(&mut self, node: usize, rank: u32) {
        self.ranks[node] = rank;
    }

    /// How many arena slots the ranks cover. A longer arena has nodes these ranks do not know.
    #[cfg(feature = "std")]
    pub(super) fn len(&self) -> usize {
        self.ranks.len()
    }

    /// The rank of `node`, or `None` when it has none.
    pub(super) fn rank(&self, node: usize) -> Option<u32> {
        self.ranks
            .get(node)
            .copied()
            .filter(|&rank| rank != UNRANKED)
    }

    #[cfg(any(test, feature = "xpath", feature = "internal-bench"))]
    pub(super) fn as_slice(&self) -> &[u32] {
        &self.ranks
    }

    /// The order of two ranked nodes, or `None` when either has no rank.
    #[cfg(feature = "std")]
    pub(super) fn compare(&self, a: usize, b: usize) -> Option<Ordering> {
        Some(self.rank(a)?.cmp(&self.rank(b)?))
    }

    /// The first rank after the main tree, which bounds an insert at its very end.
    #[cfg(feature = "std")]
    pub(super) const fn tree_end(&self) -> u32 {
        self.tree_end
    }

    /// Cover an arena grown to `len` slots, leaving the new ones unranked.
    #[cfg(feature = "std")]
    pub(super) fn extend_to(&mut self, len: usize) {
        self.ranks.resize(len.max(self.ranks.len()), UNRANKED);
    }

    #[cfg(feature = "std")]
    pub(super) fn unrank(&mut self, node: usize) {
        if let Some(rank) = self.ranks.get_mut(node) {
            *rank = UNRANKED;
        }
    }

    /// Rank `nodes`, in order, strictly between `after` and `before` as `pack` places them, and no
    /// further apart than a fresh build would place them.
    ///
    /// Returns `false`, ranking nothing, when the interval is too narrow.
    #[cfg(feature = "std")]
    pub(super) fn place(&mut self, nodes: &[usize], after: u32, before: u32, pack: Pack) -> bool {
        let slots = u64::try_from(nodes.len())
            .unwrap_or(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec12 051fa9221795: usize is at most 64 bits on supported Rust targets; converting a slice length to u64 cannot fail, so this fallback is unreachable.")]
                u64::MAX,
            )
            .saturating_add(1);
        let space = u64::from(before.saturating_sub(after));
        let step = match pack {
            Pack::Adjacent => 1,
            Pack::Low | Pack::High => {
                (space / slots.saturating_mul(2)).clamp(1, u64::from(self.gap))
            }
        };
        if step.saturating_mul(slots) > space {
            return false;
        }
        let base = match pack {
            Pack::Low | Pack::Adjacent => u64::from(after),
            Pack::High => u64::from(before) - step * slots,
        };
        for (offset, &node) in (1..).zip(nodes) {
            self.ranks[node] = u32::try_from(base + step * offset).expect("placed rank fits");
        }
        true
    }
}

/// The rank step, the first rank after the main tree, and whether the ranks have gaps, for an arena
/// of `len` slots.
fn spacing(len: usize) -> (u32, u32, bool) {
    let slots = u64::try_from(len).map_or(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "Dec12 595c978f3e24: usize is at most 64 bits on supported Rust targets; conversion to u64 always succeeds and never evaluates this fallback.")]
        u64::MAX,
        |len| len.saturating_add(1),
    );
    let gap = (u64::from(
        // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "UNRANKED-1 and UNRANKED-2 are 2 and 1 modulo 3; division by the multiple-of-three denominator gives identical quotients, including its saturated u64::MAX value.")]
        UNRANKED,
    ) -
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Changing the numerator from u32::MAX-1 to u32::MAX-2 crosses no multiple of 3, so division by 3*slots (or saturated u64::MAX) is unchanged.")]
        1)
        / slots.saturating_mul(3);
    match u32::try_from(gap) {
        Ok(gap) if gap > 0 => (
            gap,
            u32::try_from(2 * slots * u64::from(gap)).expect("three gapped spans fit a rank"),
            true,
        ),
        _ => (1, 0, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arenas_too_large_for_gaps_get_dense_ranks() {
        assert_eq!(spacing(1_431_655_763), (1, 2_863_311_528, true));
        assert_eq!(spacing(1_431_655_764), (1, 0, false));
        let mut dense = OrderRanks {
            ranks: vec![UNRANKED; 3],
            gap: 1,
            tree_end: 0,
            gapped: false,
        };
        assert_eq!(dense.first(), 0);
        assert_eq!(dense.next(4), 5);
        assert_eq!(dense.end_main_tree(5), 5);
        assert_eq!(dense.tree_end, 5);
    }

    #[cfg(feature = "std")]
    #[test]
    fn extending_the_main_tree_keeps_unassigned_slots_and_the_full_initial_gap() {
        let mut ranks = OrderRanks::unranked(2);
        let gap = ranks.gap;
        let first = ranks.first();
        let second = ranks.next(first);
        ranks.assign(0, first);
        ranks.assign(1, second);
        let limit = ranks.end_main_tree(ranks.next(second));
        ranks.extend_to(4);
        assert_eq!(ranks.rank(2), None);
        assert_eq!(ranks.rank(3), None);
        assert!(ranks.place(&[2], second, limit, Pack::Low));
        assert_eq!(ranks.rank(2), Some(second + gap));
        assert_eq!(ranks.rank(0), Some(first));
        assert_eq!(ranks.rank(1), Some(second));
    }

    #[cfg(feature = "std")]
    #[test]
    fn placing_into_a_too_narrow_interval_ranks_nothing() {
        let mut ranks = OrderRanks::unranked(2);
        assert!(!ranks.place(&[0, 1], 10, 12, Pack::Adjacent));
        assert_eq!((ranks.rank(0), ranks.rank(1)), (None, None));
        assert!(ranks.place(&[0, 1], 10, 13, Pack::Adjacent));
        assert_eq!((ranks.rank(0), ranks.rank(1)), (Some(11), Some(12)));
    }

    #[cfg(feature = "std")]
    #[test]
    fn high_packing_respects_both_sides_of_a_tight_interval() {
        let mut ranks = OrderRanks::unranked(2);
        assert!(ranks.place(&[0], 0, 2, Pack::High));
        assert_eq!(ranks.rank(0), Some(1));
        assert!(!ranks.place(&[1], 1, 2, Pack::High));
        assert_eq!(ranks.rank(1), None);
        assert!(ranks.place(&[1], 1, 3, Pack::Low));
        assert_eq!(ranks.compare(0, 1), Some(Ordering::Less));
    }

    #[cfg(feature = "std")]
    #[test]
    fn packing_never_spaces_nodes_further_apart_than_a_fresh_build() {
        for pack in [Pack::Low, Pack::High] {
            let mut ranks = OrderRanks::unranked(2);
            let fresh_step = ranks.next(ranks.first()) - ranks.first();
            assert!(ranks.place(&[0, 1], 0, u32::MAX - 1, pack));
            assert!(
                ranks.rank(1).expect("second node is ranked")
                    - ranks.rank(0).expect("first node is ranked")
                    <= fresh_step
            );
        }
        let (gap, tree_end, gapped) = spacing(1_431_655_764);
        let mut dense_sample = OrderRanks {
            ranks: vec![UNRANKED; 2],
            gap,
            tree_end,
            gapped,
        };
        assert!(dense_sample.place(&[0, 1], 0, 3, Pack::Low));
        assert_eq!(dense_sample.compare(0, 1), Some(Ordering::Less));
    }
}
