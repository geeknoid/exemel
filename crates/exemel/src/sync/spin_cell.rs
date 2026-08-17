use core::fmt;
#[cfg(all(test, loom))]
use loom::sync::{Mutex as SpinMutex, MutexGuard as SpinMutexGuard};
#[cfg(not(all(test, loom)))]
use spin::mutex::{SpinMutex, SpinMutexGuard};
#[cfg(all(test, loom))]
use std::sync::PoisonError;
#[cfg(all(test, loom))]
use std::sync::TryLockError;

/// A lightweight `Sync` interior-mutability cell for non-blocking caches (`try_borrow_mut`) and
/// strictly single-driver coroutine handoffs that never contend with detached requests.
pub(crate) struct SpinCell<T>(SpinMutex<T>);

impl<T> SpinCell<T> {
    #[cfg(not(all(test, loom)))]
    pub(crate) const fn new(value: T) -> Self {
        Self(SpinMutex::new(value))
    }

    #[cfg(all(test, loom))]
    pub(crate) fn new(value: T) -> Self {
        Self(SpinMutex::new(value))
    }

    #[cfg(any(feature = "c14n", feature = "xslt", feature = "schematron", test))]
    #[inline]
    pub(crate) fn borrow_mut(&self) -> SpinMutexGuard<'_, T> {
        #[cfg(all(test, loom))]
        return self.0.lock().unwrap_or_else(PoisonError::into_inner);
        #[cfg(not(all(test, loom)))]
        return self.0.lock();
    }

    #[inline]
    // #[gamma::skip(fn_value.none, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
    pub(crate) fn try_borrow_mut(&self) -> Option<SpinMutexGuard<'_, T>> {
        #[cfg(all(test, loom))]
        return match self.0.try_lock() {
            Ok(value) => Some(value),
            Err(TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        };
        #[cfg(not(all(test, loom)))]
        return self.0.try_lock();
    }
}

impl<T: Default> Default for SpinCell<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T: fmt::Debug> fmt::Debug for SpinCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.try_borrow_mut() {
            Some(value) => f.debug_tuple("SpinCell").field(&*value).finish(),
            None => f.write_str("SpinCell(<borrowed>)"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SpinCell;
    use alloc::format;

    #[test]
    fn debug_formats_unborrowed_and_borrowed_states() {
        let cell = SpinCell::new(42u32);
        assert_eq!(format!("{cell:?}"), "SpinCell(42)");
        let guard = cell.borrow_mut();
        assert_eq!(format!("{cell:?}"), "SpinCell(<borrowed>)");
        drop(guard);
        assert_eq!(format!("{cell:?}"), "SpinCell(42)");
    }
}
