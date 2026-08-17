//! Exact work-budget checks shared by the integration targets.
#![expect(
    dead_code,
    reason = "each test target uses the helpers that match its budgets"
)]

use core::fmt::Debug;
use std::sync::atomic::{AtomicU64, Ordering};

/// Runs `run` with a work meter that sums every charge, and returns the total.
pub(crate) fn summed_work(run: impl FnOnce(&(dyn Fn(u64) -> exemel::Result<()> + Sync))) -> u64 {
    let total = AtomicU64::new(0);
    run(&|units| {
        total.fetch_add(units, Ordering::Relaxed);
        Ok(())
    });
    total.load(Ordering::Relaxed)
}

/// Asserts that a work limit of exactly `charge` admits `run` and that `charge - 1` refuses it,
/// returning the refusal so the caller can check its classification.
#[track_caller]
pub(crate) fn assert_exact_work_limit<T: Debug, E: Debug>(
    charge: u64,
    mut run: impl FnMut(u64) -> Result<T, E>,
) -> E {
    let admitted = run(charge);
    assert!(
        admitted.is_ok(),
        "a work limit of exactly {charge} must admit the work: {admitted:?}"
    );
    run(charge - 1).expect_err("a work limit one below the charge must refuse the work")
}

/// Returns the smallest work limit in `0..=upper` that `admits`, found by bisection. Admission must
/// be monotonic in the limit, so the result is the exact work the operation charges.
#[track_caller]
pub(crate) fn exact_work(upper: u64, mut admits: impl FnMut(u64) -> bool) -> u64 {
    assert!(admits(upper), "the work must fit in a limit of {upper}");
    let (mut low, mut high) = (0, upper);
    while low < high {
        let middle = low + (high - low) / 2;
        if admits(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    high
}
