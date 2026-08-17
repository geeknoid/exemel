use core::fmt;
#[cfg(all(test, loom))]
use loom::sync::{Mutex, MutexGuard};
#[cfg(not(any(feature = "std", all(test, loom))))]
use spin::mutex::{SpinMutex as Mutex, SpinMutexGuard as MutexGuard};
#[cfg(any(feature = "std", all(test, loom)))]
use std::sync::PoisonError;
#[cfg(any(feature = "std", all(test, loom)))]
use std::sync::TryLockError;
#[cfg(all(feature = "std", not(all(test, loom))))]
use std::sync::{Mutex, MutexGuard};

/// A [`RefCell`](core::cell::RefCell) replacement that the parts of one `Send` session can share.
///
/// It is `Sync` when `T` is only `Send`, so an `Arc<LockCell<T>>` can move with its session
/// to another thread. Detached requests can contend with the session. Every borrow
/// waits for exclusive access; callers must release it before invoking user code or
/// borrowing the same cell again. Debug formatting never waits.
pub(crate) struct LockCell<T>(Mutex<T>);

impl<T> LockCell<T> {
    #[cfg(not(all(test, loom)))]
    pub(crate) const fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    #[cfg(all(test, loom))]
    pub(crate) fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    #[cfg(any(
        feature = "xslt",
        feature = "schematron",
        feature = "dsig",
        feature = "xinclude",
        test
    ))]
    #[track_caller]
    pub(crate) fn borrow_mut(&self) -> MutexGuard<'_, T> {
        #[cfg(any(feature = "std", all(test, loom)))]
        return self.0.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(not(any(feature = "std", all(test, loom))))]
        return self.0.lock();
    }

    /// Borrow the value, or return `None` when another borrow holds it.
    pub(crate) fn try_borrow_mut(&self) -> Option<MutexGuard<'_, T>> {
        #[cfg(any(feature = "std", all(test, loom)))]
        return match self.0.try_lock() {
            Ok(value) => Some(value),
            Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        #[cfg(not(any(feature = "std", all(test, loom))))]
        return self.0.try_lock();
    }
}

impl<T: Default> Default for LockCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: fmt::Debug> fmt::Debug for LockCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.try_borrow_mut() {
            Some(value) => f.debug_tuple("LockCell").field(&*value).finish(),
            None => f.write_str("LockCell(<borrowed>)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LockCell;
    use alloc::format;
    use std::sync::Barrier;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn debug_shows_the_value_or_a_held_borrow() {
        let cell = LockCell::new(5);
        assert_eq!(format!("{cell:?}"), "LockCell(5)");
        let guard = cell.borrow_mut();
        assert_eq!(format!("{cell:?}"), "LockCell(<borrowed>)");
        drop(guard);
    }

    #[test]
    fn concurrent_borrows_preserve_every_update() {
        let cell = LockCell::new(0);
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for _ in 0..8 {
                let cell = &cell;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for _ in 0..1_000 {
                        *cell.borrow_mut() += 1;
                    }
                });
            }
        });
        assert_eq!(*cell.borrow_mut(), 8_000);
    }

    #[test]
    fn contended_borrow_waits_while_debug_does_not() {
        let cell = LockCell::new(5);
        let held = cell.borrow_mut();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        thread::scope(|scope| {
            let worker = scope.spawn(|| {
                assert_eq!(format!("{cell:?}"), "LockCell(<borrowed>)");
                assert!(cell.try_borrow_mut().is_none());
                ready_tx.send(()).expect("waiting observer");
                *cell.borrow_mut() += 1;
                done_tx.send(()).expect("waiting observer");
            });
            ready_rx.recv().expect("worker reached the held lock");
            assert!(matches!(
                done_rx.recv_timeout(Duration::from_millis(20)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ));
            drop(held);
            worker.join().expect("contended borrow must not panic");
            done_rx.recv().expect("released borrow completed");
        });
        assert_eq!(*cell.borrow_mut(), 6);
    }

    #[cfg(feature = "std")]
    #[test]
    #[expect(clippy::panic, reason = "exercise mutex poison recovery")]
    fn panicking_holder_does_not_make_session_drop_panic() {
        let cell = LockCell::new(5);
        thread::scope(|scope| {
            assert!(
                scope
                    .spawn(|| {
                        let mut value = cell.borrow_mut();
                        *value = 6;
                        panic!("interrupted holder");
                    })
                    .join()
                    .is_err()
            );
        });
        assert_eq!(*cell.borrow_mut(), 6);
        assert_eq!(format!("{cell:?}"), "LockCell(6)");
    }
}
