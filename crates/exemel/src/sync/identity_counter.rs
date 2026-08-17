use core::num::NonZeroUsize;
use core::sync::atomic::{AtomicUsize, Ordering};

pub(crate) trait IdentityCounter {
    fn advance(&self, update: impl FnMut(usize) -> Option<usize>) -> Result<usize, usize>;
}

impl IdentityCounter for AtomicUsize {
    #[inline]
    fn advance(&self, update: impl FnMut(usize) -> Option<usize>) -> Result<usize, usize> {
        self.try_update(Ordering::Relaxed, Ordering::Relaxed, update)
    }
}

#[cfg(all(test, loom))]
impl IdentityCounter for loom::sync::atomic::AtomicUsize {
    fn advance(&self, update: impl FnMut(usize) -> Option<usize>) -> Result<usize, usize> {
        self.fetch_update(Ordering::Relaxed, Ordering::Relaxed, update)
    }
}

/// Take the next identity from `counter`, which starts at 1.
///
/// An identity is never issued twice. Once the counter is exhausted, every call returns `None`,
/// so the caller must treat a missing identity as "matches nothing".
pub(crate) fn next_identity(counter: &impl IdentityCounter) -> Option<NonZeroUsize> {
    counter
        .advance(|identity| identity.checked_add(1))
        .ok()
        .and_then(NonZeroUsize::new)
}

#[cfg(test)]
mod tests {
    use super::{AtomicUsize, Ordering, next_identity};
    use alloc::vec::Vec;
    use core::iter;
    use core::num::NonZeroUsize;
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn concurrent_identity_exhaustion_never_reuses_an_identity() {
        let first = usize::MAX - 1_000;
        let counter = AtomicUsize::new(first);
        let start = Barrier::new(8);
        let mut identities = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        iter::from_fn(|| next_identity(&counter))
                            .map(NonZeroUsize::get)
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("identity allocation"))
                .collect::<Vec<_>>()
        });
        identities.sort_unstable();
        assert_eq!(identities, (first..usize::MAX).collect::<Vec<_>>());
        assert_eq!(counter.load(Ordering::Relaxed), usize::MAX);
        assert!(next_identity(&counter).is_none());
    }
}
