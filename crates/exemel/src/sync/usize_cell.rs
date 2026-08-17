use core::fmt;
#[cfg(not(all(test, loom)))]
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::Ordering;
#[cfg(all(test, loom))]
use loom::sync::atomic::AtomicUsize;

/// A [`Cell<usize>`](core::cell::Cell) replacement that is `Sync`.
///
/// Relaxed loads and stores compile to plain moves on common targets.
#[derive(Default)]
pub(crate) struct UsizeCell(AtomicUsize);

impl UsizeCell {
    #[cfg(not(all(test, loom)))]
    pub(crate) const fn new(value: usize) -> Self {
        Self(AtomicUsize::new(value))
    }

    #[cfg(all(test, loom))]
    pub(crate) fn new(value: usize) -> Self {
        Self(AtomicUsize::new(value))
    }

    #[inline]
    fn try_update(&self, update: impl FnMut(usize) -> Option<usize>) -> Result<usize, usize> {
        #[cfg(not(all(test, loom)))]
        return self
            .0
            .try_update(Ordering::Relaxed, Ordering::Relaxed, update);
        #[cfg(all(test, loom))]
        return self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, update);
    }

    #[inline]
    // #[gamma::skip(fn_value.one, fn_value.zero, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    pub(crate) fn get(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }

    #[inline]
    #[cfg(test)]
    pub(crate) fn set(&self, value: usize) {
        self.0.store(value, Ordering::Relaxed);
    }

    #[inline]
    pub(crate) fn checked_sub(&self, delta: usize) -> Option<usize> {
        self.try_update(|current| current.checked_sub(delta))
            .ok()
            .map(|previous| previous - delta)
    }

    #[inline]
    pub(crate) fn try_increment_below(&self, limit: usize) -> bool {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "For unsigned usize, previous < 0 is always false, so the fallback increments and immediately rolls back to the same value and returns false.")]
        limit == 0 {
            return false;
        }
        let previous = self.0.fetch_add(1, Ordering::Relaxed);
        if previous < limit {
            true
        } else {
            self.rollback_increment()
        }
    }

    #[cold]
    #[inline(never)]
    fn rollback_increment(&self) -> bool {
        self.0.fetch_sub(1, Ordering::Relaxed);
        false
    }

    #[inline]
    pub(crate) fn decrement_one(&self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }

    #[cfg(any(test, loom, feature = "xslt"))]
    #[inline]
    pub(crate) fn decrement_saturating(&self) -> usize {
        self.try_update(|current| Some(current.saturating_sub(1)))
            .map_or(
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "try_update only returns Err when the closure returns None, which this unconditional Some closure never does.")]
                0,
                |previous| previous.saturating_sub(1),
            )
    }
}

impl Clone for UsizeCell {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

impl fmt::Debug for UsizeCell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::UsizeCell;
    use alloc::format;
    use alloc::vec::Vec;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn debug_shows_the_current_value() {
        let cell = UsizeCell::new(7);
        cell.set(9);
        assert_eq!(format!("{cell:?}"), "9");
    }

    #[test]
    fn concurrent_subtractions_never_overspend() {
        let cell = UsizeCell::new(1_000);
        let start = Barrier::new(8);
        let admitted = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        (0..1_000).filter(|_| cell.checked_sub(1).is_some()).count()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent subtraction"))
                .sum::<usize>()
        });
        assert_eq!(admitted, 1_000);
        assert_eq!(cell.get(), 0);
    }

    #[test]
    fn concurrent_depth_reservations_respect_the_limit() {
        let cell = UsizeCell::new(0);
        let reserved = Barrier::new(8);
        let observations: Vec<_> = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        let entered = cell.try_increment_below(3);
                        reserved.wait();
                        let depth = cell.get();
                        reserved.wait();
                        if entered {
                            cell.decrement_saturating();
                        }
                        (entered, depth)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent depth reservation"))
                .collect()
        });
        assert_eq!(observations.iter().filter(|obs| obs.0).count(), 3);
        for &(_, depth) in &observations {
            assert_eq!(depth, 3);
        }
        assert_eq!(cell.get(), 0);
        assert_eq!(cell.decrement_saturating(), 0);
    }

    #[test]
    fn clone_copies_current_value_independently() {
        let original = UsizeCell::new(11);
        let cloned = original.clone();
        assert_eq!(cloned.get(), 11);
        original.set(22);
        assert_eq!(cloned.get(), 11);
    }

    #[test]
    fn decrement_saturating_subtracts_one_and_returns_new_value() {
        let cell = UsizeCell::new(5);
        assert_eq!(cell.decrement_saturating(), 4);
        assert_eq!(cell.get(), 4);
        assert_eq!(cell.decrement_saturating(), 3);
        assert_eq!(cell.get(), 3);
    }
}
