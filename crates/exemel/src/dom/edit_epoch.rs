use alloc::sync::{Arc, Weak};
use core::hash::{Hash, Hasher};

/// Lets results derived from a [`Document`](super::Document) detect later edits.
///
/// The document holds the only strong reference. An edit made while an observer exists
/// replaces that reference, so every earlier observer sees it expire.
#[derive(Debug)]
pub(crate) struct EditEpoch(Arc<()>);

impl EditEpoch {
    pub(crate) fn new() -> Self {
        Self(Arc::new(()))
    }

    #[inline]
    pub(crate) fn advance(&mut self) {
        // Observers are created only through `&self`, so none can appear during this `&mut` call.
        if Arc::weak_count(&self.0) != 0 {
            self.0 = Arc::new(());
        }
    }

    pub(crate) fn observe(&self) -> EditObserver {
        EditObserver(Some(Arc::downgrade(&self.0)))
    }
}

/// Whether the source of a result is unchanged since the result was recorded.
///
/// Sources that exemel cannot edit have no epoch and always report unchanged.
/// Equality and hashing ignore the observer, so they compare only the recorded result.
#[derive(Clone, Debug, Default)]
pub(crate) struct EditObserver(Option<Weak<()>>);

impl EditObserver {
    pub(crate) fn unchanged(&self) -> bool {
        self.0
            .as_ref()
            .is_none_or(|epoch| epoch.strong_count() != 0)
    }
}

impl PartialEq for EditObserver {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl Eq for EditObserver {}

impl Hash for EditObserver {
    fn hash<H: Hasher>(&self, _state: &mut H) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::hash::BuildHasher as _;
    use std::hash::RandomState;

    #[test]
    fn edits_without_observers_keep_the_same_epoch_allocation() {
        let mut epoch = EditEpoch::new();
        let allocation = Arc::as_ptr(&epoch.0);
        for _ in 0..16 {
            epoch.advance();
            assert_eq!(Arc::as_ptr(&epoch.0), allocation);
        }
        let observer = epoch.observe();
        epoch.advance();
        assert_ne!(Arc::as_ptr(&epoch.0), allocation);
        assert!(!observer.unchanged());
    }

    #[test]
    fn expired_and_live_observers_compare_and_hash_alike() {
        let mut epoch = EditEpoch::new();
        let expired = epoch.observe();
        epoch.advance();
        let live = epoch.observe();
        assert!(!expired.unchanged());
        assert!(live.unchanged());
        assert_eq!(expired, live);
        let state = RandomState::new();
        assert_eq!(state.hash_one(&expired), state.hash_one(&live));
        assert_eq!(
            state.hash_one(&expired),
            state.hash_one(EditObserver::default())
        );
    }
}
