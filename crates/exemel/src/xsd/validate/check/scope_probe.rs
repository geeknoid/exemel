use core::cell::Cell;
use core::cmp::Ordering;
use core::hash::{Hash, Hasher};

use crate::dom::NodeHandle;

std::thread_local! {
    static COMPARISONS: Cell<usize> = const { Cell::new(0) };
}

#[derive(Clone, Copy, Debug, Eq)]
pub(super) struct ScopeProbe(NodeHandle);

impl ScopeProbe {
    pub(super) const fn new(node: NodeHandle) -> Self {
        Self(node)
    }

    pub(super) const fn raw(self) -> NodeHandle {
        self.0
    }

    pub(super) fn reset() {
        COMPARISONS.with(|count| count.set(0));
    }

    pub(super) fn comparisons() -> usize {
        COMPARISONS.with(Cell::get)
    }
}

impl PartialEq for ScopeProbe {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Hash for ScopeProbe {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

impl PartialOrd for ScopeProbe {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ScopeProbe {
    fn cmp(&self, other: &Self) -> Ordering {
        COMPARISONS.with(|count| count.set(count.get().saturating_add(1)));
        self.0.cmp(&other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::DocumentIdentity;

    #[test]
    fn dec12_scope_probe_counts_exactly_one_comparison_and_resets() {
        let identity = DocumentIdentity::new().expect("identity");
        let low = ScopeProbe::new(identity.handle(0).expect("low"));
        let high = ScopeProbe::new(identity.handle(1).expect("high"));
        ScopeProbe::reset();
        assert_eq!(ScopeProbe::comparisons(), 0);
        assert_eq!(low.partial_cmp(&high), Some(Ordering::Less));
        assert_eq!(ScopeProbe::comparisons(), 1);
        assert_eq!(high.cmp(&low), Ordering::Greater);
        assert_eq!(ScopeProbe::comparisons(), 2);
        assert_eq!(low.partial_cmp(&low), Some(Ordering::Equal));
        assert_eq!(ScopeProbe::comparisons(), 3);
        ScopeProbe::reset();
        assert_eq!(ScopeProbe::comparisons(), 0);
    }
}
