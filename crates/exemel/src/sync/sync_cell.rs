use core::mem;
#[cfg(all(test, loom))]
use std::sync::PoisonError;

#[cfg(all(test, loom))]
use loom::sync::{Mutex, MutexGuard};
#[cfg(not(all(test, loom)))]
use spin::mutex::{SpinMutex as Mutex, SpinMutexGuard as MutexGuard};

/// A [`Cell`](core::cell::Cell) replacement that is `Sync`.
///
/// The lock is held only inside [`Self::get`] and [`Self::set`], so no borrow can overlap
/// on one thread, and a concurrent access from another thread waits a few instructions.
#[derive(Debug, Default)]
pub(crate) struct SyncCell<T>(Mutex<T>);

impl<T: Copy> SyncCell<T> {
    #[cfg(not(all(test, loom)))]
    pub(crate) const fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    #[cfg(all(test, loom))]
    pub(crate) fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    #[inline]
    fn lock(&self) -> MutexGuard<'_, T> {
        #[cfg(not(all(test, loom)))]
        return self.0.lock();
        #[cfg(all(test, loom))]
        return self.0.lock().unwrap_or_else(PoisonError::into_inner);
    }

    pub(crate) fn get(&self) -> T {
        *self.lock()
    }

    #[cfg(any(test, feature = "xslt", feature = "xsd"))]
    pub(crate) fn set(&self, value: T) {
        *self.lock() = value;
    }

    pub(crate) fn replace(&self, value: T) -> T {
        mem::replace(&mut *self.lock(), value)
    }

    #[cfg(any(test, not(target_has_atomic = "64")))]
    pub(crate) fn update<R>(&self, f: impl FnOnce(T) -> (T, R)) -> R {
        let mut guard = self.lock();
        let (next, output) = f(*guard);
        *guard = next;
        output
    }
}

impl<T: Copy> Clone for SyncCell<T> {
    fn clone(&self) -> Self {
        Self::new(self.get())
    }
}

#[cfg(test)]
mod tests {
    use super::SyncCell;
    use alloc::vec::Vec;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn concurrent_reads_and_writes_never_observe_partial_values() {
        let cell = SyncCell::new((0usize, !0usize));
        thread::scope(|scope| {
            for worker in 0..8 {
                let cell = &cell;
                scope.spawn(move || {
                    for iteration in 0..1_000 {
                        let value = worker * 1_000 + iteration;
                        cell.set((value, !value));
                        let (value, complement) = cell.get();
                        assert_eq!(complement, !value);
                    }
                });
            }
        });
    }

    #[test]
    fn concurrent_updates_do_not_lose_changes() {
        let cell = SyncCell::new(0usize);
        thread::scope(|scope| {
            for _ in 0..8 {
                let cell = &cell;
                scope.spawn(move || {
                    for _ in 0..1_000 {
                        cell.update(|value| (value + 1, ()));
                    }
                });
            }
        });
        assert_eq!(cell.get(), 8_000);
    }

    #[test]
    fn concurrent_replacements_each_take_one_previous_value() {
        let cell = SyncCell::new(0usize);
        let start = Barrier::new(8);
        let mut values = thread::scope(|scope| {
            let workers: Vec<_> = (1..=8)
                .map(|value| {
                    let cell = &cell;
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        cell.replace(value)
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent replacement"))
                .collect::<Vec<_>>()
        });
        values.push(cell.get());
        values.sort_unstable();
        assert_eq!(values, (0..=8).collect::<Vec<_>>());
    }
}
