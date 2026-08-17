//! The work budget charged for running a `ds:Reference` transform chain.

use crate::Result;
use crate::U64Cell;
use alloc::sync::Arc;

/// A limit on the work that the transform chain of a `ds:Reference` can do.
///
/// A transform changes the referenced content before the digest, for example an `XPath` filter or a
/// canonicalization.
/// Reference transforms run only after `SignedInfo` authenticates.
/// Use this limit to control the work that an authenticated signer can request.
/// If the work goes over the limit, verification returns an error.
///
/// A step is a unit of processing work, not a unit of time.
/// The budget counts these kinds of work:
///
/// - The traversal for a node selection, the coverage records, and the namespace scans.
/// - Each canonicalized node, and the `XPath` work.
/// - The XSLT work, subtree serialization, and output.
/// - XML bytes and nodes parsed inside a transform. These parses prohibit DTDs.
/// - XSLT compilation, reserved as the square of the serialized stylesheet byte count.
/// - Each output byte of reference canonicalization.
/// - Each byte from other transforms that produce bytes.
///
/// The budget charges before the work uses memory.
/// It charges before selection collections and pending-node stacks grow, and before namespace nodes,
/// XSLT results, and canonical chunks get memory.
/// Canonicalization charges before it puts a chunk in a buffer or sends it to the digest.
/// These coarse units stop runaway work, but they do not measure it exactly.
///
/// [`Default`] sets a limit of 268,435,456 steps.
/// Select a lower limit when your document sizes and allowed transforms permit it.
/// The references in one signature or one manifest share a budget.
/// [`verify_all_with_options`](crate::dsig::verify_all_with_options) also applies a total budget
/// for the call, which counts the canonical `SignedInfo` bytes and all reference work.
/// The budget of one signature does not limit the caller's initial XML parsing, the first canonicalization of
/// `SignedInfo`, or your cryptography.
/// Navigator verification also limits the canonical `SignedInfo` to 1 MiB.
/// Navigator signing and verification accept at most 1,024 references in one signature or manifest.
///
/// # Examples
///
/// ```
/// use exemel::dsig::{TransformBudget, VerificationOptions};
///
/// let budget = TransformBudget::new(10_000);
/// assert_eq!(budget.steps(), Some(10_000));
/// assert_eq!(TransformBudget::default().steps(), Some(268_435_456));
/// assert_eq!(TransformBudget::unlimited().steps(), None);
///
/// let options = VerificationOptions::new().with_transform_budget(budget);
/// assert_eq!(options.transform_budget(), budget);
/// ```
///
/// The [`verify_with_options`](crate::dsig::verify_with_options) example shows a budget that runs
/// out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransformBudget {
    /// `None` is unlimited.
    steps: Option<u64>,
}

impl TransformBudget {
    /// The step ceiling applied by [`Default`].
    const DEFAULT_STEPS: u64 = 1 << 28;

    /// Creates a budget of at most `steps` steps.
    #[must_use]
    pub const fn new(steps: u64) -> Self {
        Self { steps: Some(steps) }
    }

    /// Creates a budget with no limit.
    ///
    /// Use it only when you trust every signer.
    /// Without a limit, a malicious signer with a valid key can make processing stop for a long time.
    #[must_use]
    pub const fn unlimited() -> Self {
        Self { steps: None }
    }

    /// Returns the step limit, or `None` if the budget has no limit.
    #[must_use]
    pub const fn steps(self) -> Option<u64> {
        self.steps
    }
}

impl Default for TransformBudget {
    fn default() -> Self {
        Self::new(Self::DEFAULT_STEPS)
    }
}

/// The remaining [`TransformBudget`], which decreases as a transform chain runs.
#[derive(Clone)]
pub(super) struct Meter {
    remaining: Option<Arc<U64Cell>>,
    xpath_materialization: crate::xpath::MaterializationBudget,
    xslt_transforms: bool,
    aggregate: Option<Arc<U64Cell>>,
    initial: Option<u64>,
}

impl Meter {
    pub(super) fn new(budget: TransformBudget) -> Self {
        let remaining = budget.steps().map(|steps| Arc::new(U64Cell::new(steps)));
        let xpath_materialization = crate::xpath::MaterializationBudget::default()
            .with_work_budget(remaining.as_ref().map(Arc::clone));
        Self {
            remaining,
            xpath_materialization,
            xslt_transforms:
            // #[gamma::skip(literal.bool_flip, tag="equivalent", reason="Production verification calls configured, which unconditionally overwrites this field from VerificationOptions; unconfigured production meters are aggregate/work-only and never dispatch XSLT.")]
            false,
            aggregate: None,
            initial: budget.steps(),
        }
    }

    pub(super) fn configured(
        options: super::VerificationOptions,
        aggregate: Option<&Self>,
    ) -> Self {
        let mut budget = options.transform_budget();
        if let Some(left) = aggregate.and_then(Self::remaining) {
            budget = TransformBudget::new(budget.steps().map_or(left, |limit| limit.min(left)));
        }
        let mut meter = Self::new(budget);
        meter.xslt_transforms = options.xslt_transforms();
        meter.aggregate = aggregate.and_then(|meter| meter.remaining.as_ref().map(Arc::clone));
        meter
    }

    /// Reference checks are sequential: lend the lesser allowance, then settle all work,
    /// including work charged directly by `XPath`, before the next signature can start.
    pub(super) fn finish(self) -> Result<()> {
        if let Some(aggregate) = &self.aggregate
            && let (Some(initial), Some(left)) = (self.initial, self.remaining())
        {
            let total = aggregate.get();
            let remaining = total.checked_sub(initial - left).ok_or_else(|| {
                crate::Error::resource_limit(crate::Position::START)
                    .with_context("signature operation budget exhausted")
            })?;
            aggregate.set(remaining);
        }
        Ok(())
    }

    pub(super) const fn xslt_transforms(&self) -> bool {
        self.xslt_transforms
    }

    pub(super) fn xpath_context(&self) -> crate::xpath::Context {
        crate::xpath::Context::new().with_materialization_budget(&self.xpath_materialization)
    }

    /// Charge `steps` against the budget.
    ///
    /// # Errors
    /// Returns an error once the budget is exhausted, which aborts the whole verification.
    #[inline]
    pub(super) fn charge(&self, steps: u64) -> Result<()> {
        if let Some(remaining) = &self.remaining
            && !remaining.checked_sub_or_zero(steps)
        {
            return Err(transform_budget_exhausted());
        }
        Ok(())
    }

    pub(super) fn remaining(&self) -> Option<u64> {
        self.remaining.as_ref().map(|cell| cell.get())
    }
}

#[cold]
#[inline(never)]
fn transform_budget_exhausted() -> crate::Error {
    crate::Error::resource_limit(crate::Position::START)
        .with_context("signature transform budget exhausted")
}

#[cfg(test)]
mod tests {
    use super::{Meter, TransformBudget};
    #[cfg(not(loom))]
    use alloc::vec::Vec;
    #[cfg(not(loom))]
    use std::sync::Barrier;
    #[cfg(not(loom))]
    use std::thread;

    #[test]
    #[cfg(not(loom))]
    fn concurrent_meter_charges_share_one_allowance() {
        let meter = Meter::new(TransformBudget::new(1_000));
        let start = Barrier::new(8);
        let charged = thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    let meter = &meter;
                    let start = &start;
                    scope.spawn(move || {
                        start.wait();
                        (0..1_000).filter(|_| meter.charge(1).is_ok()).count()
                    })
                })
                .collect();
            workers
                .into_iter()
                .map(|worker| worker.join().expect("concurrent budget charge"))
                .sum::<usize>()
        });
        assert_eq!(charged, 1_000);
        assert_eq!(meter.remaining(), Some(0));
    }

    #[test]
    fn meter_charges_exactly_and_stays_exhausted_after_failure() {
        let meter = Meter::new(TransformBudget::new(5));

        meter.charge(2).expect("two of five steps fit");
        assert_eq!(meter.remaining(), Some(3));

        let err = meter.charge(4).expect_err("four of three steps must fail");
        assert_eq!(err.context(), Some("signature transform budget exhausted"));
        assert_eq!(meter.remaining(), Some(0));
        assert!(
            meter.charge(1).is_err(),
            "an exhausted meter must remain exhausted"
        );
    }

    #[test]
    fn unlimited_meter_never_creates_a_remainder() {
        let meter = Meter::new(TransformBudget::unlimited());
        meter.charge(u64::MAX).expect("unlimited budget");
        assert_eq!(meter.remaining(), None);
    }

    #[test]
    fn signature_allowances_settle_into_the_operation_allowance() {
        let aggregate = Meter::new(TransformBudget::new(100));
        let options =
            crate::dsig::VerificationOptions::new().with_transform_budget(TransformBudget::new(70));
        let first = Meter::configured(options, Some(&aggregate));
        first.charge(20).expect("first signature work");
        first.finish().expect("settle first signature");
        assert_eq!(aggregate.remaining(), Some(80));
        let second = Meter::configured(options, Some(&aggregate));
        second.charge(70).expect("fresh per-signature allowance");
        second.finish().expect("settle second signature");
        assert_eq!(aggregate.remaining(), Some(10));
        let third = Meter::configured(
            options.with_transform_budget(TransformBudget::unlimited()),
            Some(&aggregate),
        );
        assert!(third.charge(11).is_err());
        assert_eq!(third.remaining(), Some(0));
    }

    #[test]
    fn settling_more_work_than_the_operation_has_left_exhausts_the_budget() {
        let aggregate = Meter::new(TransformBudget::new(100));
        let signature = Meter::configured(
            crate::dsig::VerificationOptions::new().with_transform_budget(TransformBudget::new(70)),
            Some(&aggregate),
        );
        signature
            .charge(50)
            .expect("within the signature allowance");
        aggregate
            .charge(60)
            .expect("within the operation allowance");
        let error = signature.finish().expect_err("50 steps exceed the 40 left");
        assert_eq!(
            error.context(),
            Some("signature operation budget exhausted")
        );
        assert_eq!(aggregate.remaining(), Some(40));
    }
}
