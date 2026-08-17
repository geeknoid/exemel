use core::fmt;
#[cfg(all(target_has_atomic = "64", not(all(test, loom))))]
use core::sync::atomic::AtomicU64;
#[cfg(target_has_atomic = "64")]
use core::sync::atomic::Ordering;
#[cfg(all(test, loom, target_has_atomic = "64"))]
use loom::sync::atomic::AtomicU64;

#[cfg(not(target_has_atomic = "64"))]
use super::SyncCell;

/// A [`Cell<u64>`](core::cell::Cell) replacement that is `Sync`.
///
/// It uses relaxed atomics where the target has 64-bit atomics, and a lock elsewhere.
#[derive(Default)]
pub(crate) struct U64Cell(
    #[cfg(target_has_atomic = "64")] AtomicU64,
    #[cfg(not(target_has_atomic = "64"))] SyncCell<u64>,
);

impl U64Cell {
    #[cfg(any(
        test,
        feature = "xslt",
        feature = "xsd",
        feature = "schematron",
        feature = "dsig"
    ))]
    #[cfg(all(target_has_atomic = "64", not(all(test, loom))))]
    pub(crate) const fn new(value: u64) -> Self {
        Self(AtomicU64::new(value))
    }

    #[cfg(any(
        test,
        feature = "xslt",
        feature = "xsd",
        feature = "schematron",
        feature = "dsig"
    ))]
    #[cfg(all(not(target_has_atomic = "64"), not(all(test, loom))))]
    pub(crate) const fn new(value: u64) -> Self {
        Self(SyncCell::new(value))
    }

    #[cfg(all(test, loom))]
    pub(crate) fn new(value: u64) -> Self {
        #[cfg(target_has_atomic = "64")]
        return Self(AtomicU64::new(value));
        #[cfg(not(target_has_atomic = "64"))]
        return Self(SyncCell::new(value));
    }

    #[inline]
    pub(crate) fn get(&self) -> u64 {
        #[cfg(target_has_atomic = "64")]
        return self.0.load(Ordering::Relaxed);
        #[cfg(not(target_has_atomic = "64"))]
        return self.0.get();
    }

    #[inline]
    #[cfg(any(test, feature = "xslt", feature = "xsd", feature = "dsig"))]
    pub(crate) fn set(&self, value: u64) {
        #[cfg(target_has_atomic = "64")]
        self.0.store(value, Ordering::Relaxed);
        #[cfg(not(target_has_atomic = "64"))]
        self.0.set(value);
    }

    #[inline]
    pub(crate) fn checked_sub_or_zero(&self, delta: u64) -> bool {
        #[cfg(target_has_atomic = "64")]
        {
            let mut current = self.0.load(Ordering::Relaxed);
            loop {
                let (next, ok) = match current.checked_sub(delta) {
                    Some(left) => (left, true),
                    // #[gamma::skip(match_guard.always_false, tag = "equivalent", reason = "Skipping the zero fast path falls through to CAS(0, 0) and still returns false without changing the stored value.")]
                    None if current == 0 => return false,
                    None => (0, false),
                };
                match self.0.compare_exchange_weak(
                    current,
                    next,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break ok,
                    Err(actual) => current = actual,
                }
            }
        }
        #[cfg(not(target_has_atomic = "64"))]
        {
            self.0.update(|current| match current.checked_sub(delta) {
                Some(left) => (left, true),
                None => (0, false),
            })
        }
    }
}

impl fmt::Debug for U64Cell {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.get().fmt(f)
    }
}

#[cfg(test)]
mod tests {
    use super::U64Cell;
    use alloc::format;
    use alloc::vec::Vec;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn debug_shows_the_current_value() {
        let cell = U64Cell::new(7);
        cell.set(u64::MAX);
        assert_eq!(format!("{cell:?}"), "18446744073709551615");
    }

    #[test]
    fn concurrent_subtractions_saturate_without_overspending() {
        let cell = U64Cell::new(1_000);
        let start = Barrier::new(8);
        let admitted = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        (0..1_000).filter(|_| cell.checked_sub_or_zero(1)).count()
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
        assert!(!cell.checked_sub_or_zero(u64::MAX));
        assert_eq!(cell.get(), 0);
    }
}
