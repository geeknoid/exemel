use core::fmt;
#[cfg(any(feature = "xslt", feature = "schematron", all(test, loom)))]
#[cfg(any(not(feature = "std"), all(test, loom)))]
use core::mem;
#[cfg(all(not(feature = "std"), not(all(test, loom))))]
use spin::Once;
#[cfg(all(feature = "std", not(all(test, loom))))]
use std::sync::OnceLock as Once;

#[cfg(all(test, loom))]
// Run spin's real once implementation, yielding its wait loop to Loom.
type Once<T> = spin::once::Once<T, ModelRelax>;

#[cfg(all(test, loom))]
struct ModelRelax;

#[cfg(all(test, loom))]
impl spin::RelaxStrategy for ModelRelax {
    fn relax() {
        loom::thread::yield_now();
    }
}

/// A [`OnceCell`](core::cell::OnceCell) replacement that is `Sync`.
///
/// A concurrent initialization from another thread waits for the first one to finish.
pub(crate) struct OnceSlot<T>(Once<T>);

impl<T> OnceSlot<T> {
    pub(crate) const fn new() -> Self {
        Self(Once::new())
    }

    pub(crate) fn get(&self) -> Option<&T> {
        self.0.get()
    }

    pub(crate) fn get_or_init(&self, init: impl FnOnce() -> T) -> &T {
        #[cfg(all(feature = "std", not(all(test, loom))))]
        {
            self.0.get_or_init(init)
        }
        #[cfg(any(not(feature = "std"), all(test, loom)))]
        {
            self.0.call_once(init)
        }
    }

    #[cfg(any(feature = "xslt", feature = "schematron", all(test, loom)))]
    pub(crate) fn take(&mut self) -> Option<T> {
        #[cfg(all(feature = "std", not(all(test, loom))))]
        {
            self.0.take()
        }
        #[cfg(any(not(feature = "std"), all(test, loom)))]
        {
            mem::take(&mut self.0).try_into_inner()
        }
    }
}

impl<T: Clone> Clone for OnceSlot<T> {
    fn clone(&self) -> Self {
        self.get().map_or_else(Self::new, |value| {
            #[cfg(all(feature = "std", not(all(test, loom))))]
            {
                Self(Once::from(value.clone()))
            }
            #[cfg(any(not(feature = "std"), all(test, loom)))]
            {
                Self(Once::initialized(value.clone()))
            }
        })
    }
}

impl<T: fmt::Debug> fmt::Debug for OnceSlot<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OnceSlot").field(&self.get()).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::OnceSlot;
    use alloc::format;
    use alloc::vec;
    #[cfg(any(feature = "xslt", feature = "schematron", loom))]
    use alloc::vec::Vec;
    use core::ptr;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn debug_shows_whether_the_slot_is_initialized() {
        let slot = OnceSlot::new();
        assert_eq!(format!("{slot:?}"), "OnceSlot(None)");
        slot.get_or_init(|| 7);
        assert_eq!(format!("{slot:?}"), "OnceSlot(Some(7))");
    }

    #[test]
    fn concurrent_initialization_publishes_one_complete_value() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        let slot = OnceSlot::new();
        let calls = AtomicUsize::new(0);
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    let value = slot.get_or_init(|| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        thread::yield_now();
                        vec![42; 128]
                    });
                    assert_eq!(value.as_slice(), &[42; 128]);
                    assert!(ptr::eq(value, slot.get().expect("published value")));
                });
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[cfg(any(feature = "xslt", feature = "schematron", loom))]
    #[test]
    fn taking_a_clone_keeps_the_original_and_allows_reinitialization() {
        let slot = OnceSlot::new();
        slot.get_or_init(|| vec![3, 5]);
        let mut copy = slot.clone();
        assert_eq!(copy.take(), Some(vec![3, 5]));
        assert_eq!(copy.take(), None);
        assert_eq!(slot.get().map(Vec::as_slice), Some(&[3, 5][..]));
        assert_eq!(copy.get_or_init(|| vec![7]), &[7]);
        assert_eq!(slot.get().map(Vec::as_slice), Some(&[3, 5][..]));
    }
}
