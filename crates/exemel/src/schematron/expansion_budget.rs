use alloc::string::String;
use core::sync::atomic::{AtomicUsize, Ordering};

use super::compilation_error::CompilationResult;
use super::{CompilationError, CompilationResource};

/// Include and abstract-rule expansion steps allowed per compilation (SECURITY.md documents it).
/// Real schemas use a few thousand; the cap stops exponential reuse of cached includes.
pub(super) const MAX_EXPANSION_WORK: usize = 100_000;
/// Logical content that expansion may produce per compilation (SECURITY.md documents it).
/// It equals the 32 MiB default for auxiliary documents that validation may load.
pub(super) const MAX_EXPANSION_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct ExpansionBudget {
    work: AtomicUsize,
    bytes: AtomicUsize,
}

impl Default for ExpansionBudget {
    fn default() -> Self {
        Self {
            work: AtomicUsize::new(MAX_EXPANSION_WORK),
            bytes: AtomicUsize::new(MAX_EXPANSION_BYTES),
        }
    }
}

impl ExpansionBudget {
    #[cfg(test)]
    pub(super) fn with_work_allowance(work: usize) -> Self {
        Self {
            work: AtomicUsize::new(work),
            ..Self::default()
        }
    }

    /// Charges like [`Self::charge`], and names `location` in a limit error.
    pub(super) fn charge_at(&self, bytes: usize, location: Option<&str>) -> CompilationResult<()> {
        take(
            &self.work,
            1,
            CompilationResource::ExpansionWork,
            MAX_EXPANSION_WORK,
            location,
        )?;
        take(
            &self.bytes,
            bytes,
            CompilationResource::ExpansionBytes,
            MAX_EXPANSION_BYTES,
            location,
        )
    }

    pub(super) fn charge(&self, bytes: usize) -> CompilationResult<()> {
        self.charge_at(bytes, None)
    }
}

/// Subtracts `amount` from `remaining` unless that would consume past the limit.
#[inline]
fn take(
    remaining: &AtomicUsize,
    amount: usize,
    resource: CompilationResource,
    limit: usize,
    location: Option<&str>,
) -> CompilationResult<()> {
    let mut current = remaining.load(Ordering::Relaxed);
    loop {
        let Some(next) = current.checked_sub(amount) else {
            return Err(CompilationError::ResourceLimit {
                resource,
                limit,
                location: location.map(String::from),
            });
        };
        match remaining.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Ok(()),
            Err(observed) => current = observed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "std")]
    use alloc::vec::Vec;
    #[cfg(feature = "std")]
    use std::sync::Barrier;
    #[cfg(feature = "std")]
    use std::thread;

    #[test]
    fn exhausted_default_byte_budget_reports_its_exact_limit_and_source() {
        let budget = ExpansionBudget::default();
        let error = budget
            .charge_at(MAX_EXPANSION_BYTES + 1, Some("included.sch"))
            .expect_err("oversized expansion");
        assert!(matches!(
            error,
            CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionBytes,
                limit: MAX_EXPANSION_BYTES,
                location: Some(location),
            } if location == "included.sch"
        ));
        assert_eq!(budget.bytes.load(Ordering::Relaxed), MAX_EXPANSION_BYTES);
        assert_eq!(budget.work.load(Ordering::Relaxed), MAX_EXPANSION_WORK - 1);
    }

    #[cfg(feature = "std")]
    #[test]
    fn concurrent_charges_consume_each_work_unit_once() {
        let budget = ExpansionBudget {
            work: AtomicUsize::new(20_000),
            bytes: AtomicUsize::new(20_000),
        };
        let start = Barrier::new(4);
        thread::scope(|scope| {
            let workers: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        let mut charged = 0;
                        while budget.charge(1).is_ok() {
                            charged += 1;
                        }
                        charged
                    })
                })
                .collect();
            let charged: usize = workers
                .into_iter()
                .map(|worker| worker.join().expect("charging does not panic"))
                .sum();
            assert_eq!(charged, 20_000);
        });
        assert_eq!(budget.work.load(Ordering::Relaxed), 0);
        assert_eq!(budget.bytes.load(Ordering::Relaxed), 0);
        assert!(matches!(
            budget.charge_at(0, Some("included.sch")),
            Err(CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionWork,
                location: Some(location),
                ..
            }) if location == "included.sch"
        ));
    }

    #[test]
    fn checks_work_and_bytes_before_consuming_past_the_limit() {
        let budget = ExpansionBudget {
            work: AtomicUsize::new(2),
            bytes: AtomicUsize::new(3),
        };
        budget.charge(3).expect("exact byte allowance");
        assert!(matches!(
            budget.charge(1),
            Err(CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionBytes,
                ..
            })
        ));
        assert_eq!(budget.bytes.load(Ordering::Relaxed), 0);
        assert!(matches!(
            budget.charge(0),
            Err(CompilationError::ResourceLimit {
                resource: CompilationResource::ExpansionWork,
                ..
            })
        ));
    }
}
