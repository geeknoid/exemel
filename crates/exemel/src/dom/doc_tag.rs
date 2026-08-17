//! Each linked copy of Exemel issues unique document identities until its counter runs out.
//! It never reuses an identity.

#[cfg(not(target_has_atomic = "64"))]
use core::sync::atomic::AtomicU32 as AtomicCounter;
#[cfg(target_has_atomic = "64")]
use core::sync::atomic::AtomicU64 as AtomicCounter;
use core::sync::atomic::Ordering;

use super::NodeAccessError;

#[cfg(not(any(target_has_atomic = "32", target_has_atomic = "64")))]
compile_error!("DOM document identities require 32-bit or 64-bit atomics");

#[cfg(target_has_atomic = "64")]
type CounterValue = u64;
#[cfg(not(target_has_atomic = "64"))]
type CounterValue = u32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct DocTag(CounterValue);

#[cfg(all(test, feature = "std"))]
std::thread_local! {
    static MINT_BUDGET: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
}

impl DocTag {
    pub(crate) fn mint() -> Result<Self, NodeAccessError> {
        static NEXT: AtomicCounter = AtomicCounter::new(0);
        #[cfg(all(test, feature = "std"))]
        if MINT_BUDGET.with(|budget| match budget.get() {
            Some(0) => true,
            Some(remaining) => {
                budget.set(Some(remaining - 1));
                false
            }
            None => false,
        }) {
            return Err(NodeAccessError::CapacityExceeded {
                resource: "document identity",
            });
        }
        Self::mint_from(&NEXT).map(Self)
    }

    #[cfg(all(test, feature = "std"))]
    pub(crate) fn with_identity_exhausted<T>(run: impl FnOnce() -> T) -> T {
        Self::with_identity_budget(0, run)
    }

    #[cfg(all(test, feature = "std"))]
    pub(crate) fn with_identity_budget<T>(successful_mints: usize, run: impl FnOnce() -> T) -> T {
        struct Restore(Option<usize>);
        impl Drop for Restore {
            fn drop(&mut self) {
                MINT_BUDGET.with(|state| state.set(self.0));
            }
        }
        let _restore = Restore(MINT_BUDGET.with(|state| state.replace(Some(successful_mints))));
        run()
    }

    #[cfg(all(test, feature = "std"))]
    #[cfg(feature = "dsig-xslt")]
    pub(crate) fn remaining_identity_budget() -> Option<usize> {
        MINT_BUDGET.with(core::cell::Cell::get)
    }

    fn mint_from(counter: &AtomicCounter) -> Result<CounterValue, NodeAccessError> {
        let mut current = counter.load(Ordering::Relaxed);
        loop {
            let next = current
                .checked_add(1)
                .ok_or(NodeAccessError::CapacityExceeded {
                    resource: "document identity",
                })?;
            match counter.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => return Ok(current),
                Err(actual) => current = actual,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AtomicCounter, CounterValue, DocTag, Ordering};

    #[test]
    fn tags_are_distinct_per_document() {
        assert_ne!(DocTag::mint(), DocTag::mint());
    }

    #[test]
    #[cfg(target_has_atomic = "64")]
    fn identities_continue_past_the_32_bit_limit() {
        let counter = AtomicCounter::new(u64::from(u32::MAX));
        assert_eq!(DocTag::mint_from(&counter), Ok(u64::from(u32::MAX)));
        assert_eq!(DocTag::mint_from(&counter), Ok(u64::from(u32::MAX) + 1));
    }

    #[test]
    fn exhaustion_never_wraps() {
        let counter = AtomicCounter::new(CounterValue::MAX - 1);
        assert_eq!(DocTag::mint_from(&counter), Ok(CounterValue::MAX - 1));
        let expected = Err(super::NodeAccessError::CapacityExceeded {
            resource: "document identity",
        });
        assert_eq!(DocTag::mint_from(&counter), expected);
        assert_eq!(counter.load(Ordering::Relaxed), CounterValue::MAX);
        assert_eq!(DocTag::mint_from(&counter), expected);
    }
}
