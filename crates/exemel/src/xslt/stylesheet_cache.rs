use alloc::boxed::Box;
use core::iter;

use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use crate::OnceSlot as OnceCell;
#[cfg(feature = "std")]
use std::sync::OnceLock as OnceCell;

#[derive(Debug)]
pub(super) struct StylesheetCache<T> {
    entries: Box<[OnceCell<T>]>,
}

impl<T> StylesheetCache<T> {
    pub(super) fn new(len: usize) -> Self {
        Self {
            entries: iter::repeat_with(OnceCell::new)
                .take(
                    // #[gamma::skip(expr.increment, tag="equivalent", reason="All cache lookups use checked compact stylesheet positions below the original arena length. One extra empty trailing OnceCell is never selected; the checked u32 arena length cannot overflow usize on supported hosts.")]
                    len,
                )
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        }
    }

    pub(super) fn get(&self, ordinal: usize) -> Option<&T> {
        self.entries[ordinal].get()
    }

    pub(super) fn get_or_init(&self, ordinal: usize, build: impl FnOnce() -> T) -> &T {
        self.entries[ordinal].get_or_init(build)
    }
}

#[cfg(test)]
mod tests {
    use super::StylesheetCache;
    use alloc::vec;
    use core::ptr;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn concurrent_stylesheet_cache_initialization_publishes_each_slot_once() {
        let cache = StylesheetCache::new(2);
        let calls = [AtomicUsize::new(0), AtomicUsize::new(0)];
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for worker in 0..8 {
                let cache = &cache;
                let calls = &calls;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    for iteration in 0..64 {
                        let ordinal = (worker + iteration) % 2;
                        let value = cache.get_or_init(ordinal, || {
                            calls[ordinal].fetch_add(1, Ordering::Relaxed);
                            thread::yield_now();
                            vec![ordinal; 128]
                        });
                        assert_eq!(value.as_slice(), &[ordinal; 128]);
                        assert!(ptr::eq(
                            value,
                            cache.get(ordinal).expect("published cache entry"),
                        ));
                    }
                });
            }
        });
        for calls in calls {
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }
    }
}
