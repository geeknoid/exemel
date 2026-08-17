//! A tracking global allocator, so the published report can put peak and live heap next to
//! wall-clock time for the *same* scenario over the *same* corpus.
//!
//! Peak RSS from `/proc` cannot do this job: it is a process-wide high-water mark that never falls,
//! so it cannot attribute a figure to one scenario, and it is polluted by the allocator's retained
//! arenas. Counting allocations at the source gives a per-scenario number that is reproducible and
//! comparable across crates.

#[path = "../../tests/support/forwarding_alloc.rs"]
mod forwarding_alloc;

use core::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use forwarding_alloc::{AllocPolicy, ForwardingAllocator};
use std::sync::{Mutex, PoisonError};

/// Bytes allocated and not yet freed, counted as a net delta since the last reset.
///
/// Signed, because [`measure`] zeroes it while memory allocated *before* the reset is still
/// outstanding: freeing any of that during the measured scenario drives the net below zero. An
/// unsigned counter wraps there, which then overflows the running total in [`Tracking::add`].
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// The high-water mark of [`LIVE`] since the last reset.
static PEAK: AtomicUsize = AtomicUsize::new(0);
/// Total bytes ever handed out since the last reset.
static TOTAL: AtomicUsize = AtomicUsize::new(0);
/// Number of allocation calls since the last reset.
static COUNT: AtomicUsize = AtomicUsize::new(0);
/// Serializes [`measure`], which owns the counters for the duration of a scenario.
///
/// Locking never allocates, so holding this across the measured scenario does not perturb the
/// figures it is protecting.
static MEASURING: Mutex<()> = Mutex::new(());

/// Policy that records live, peak, and cumulative allocations.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TrackingPolicy;

impl AllocPolicy for TrackingPolicy {
    fn on_alloc(&self, size: usize) {
        Tracking::add(size);
    }

    fn on_dealloc(&self, size: usize) {
        Tracking::sub(size);
    }
}

/// A `GlobalAlloc` wrapper that records live, peak, and cumulative allocation.
///
/// Install it in the binary or benchmark that needs the figures:
///
/// ```ignore
/// #[global_allocator]
/// static ALLOC: Tracking = Tracking;
/// ```
pub(crate) type Tracking = ForwardingAllocator<TrackingPolicy>;

/// Unit-style initializer matching `static ALLOC: Tracking = Tracking;`.
#[expect(
    non_upper_case_globals,
    reason = "preserves unit-struct initializer syntax across benchmark crates"
)]
pub(crate) const Tracking: Tracking = ForwardingAllocator(TrackingPolicy);

impl Tracking {
    /// Record `bytes` as newly live, updating the peak.
    pub(crate) fn add(bytes: usize) {
        TOTAL.fetch_add(bytes, Ordering::Relaxed);
        COUNT.fetch_add(1, Ordering::Relaxed);
        let delta = signed(bytes);
        let live = LIVE
            .fetch_add(delta, Ordering::Relaxed)
            .saturating_add(delta);
        // `fetch_max` rather than a load/compare/store, so a concurrent benchmark thread cannot
        // lose a peak in the race window.
        PEAK.fetch_max(clamp(live), Ordering::Relaxed);
    }

    /// Record `bytes` as no longer live.
    pub(crate) fn sub(bytes: usize) {
        LIVE.fetch_sub(signed(bytes), Ordering::Relaxed);
    }
}

/// A `Layout` size as a signed byte count. The allocator contract caps `Layout::size` at
/// `isize::MAX`, so the saturation is unreachable.
fn signed(bytes: usize) -> isize {
    isize::try_from(bytes).unwrap_or(isize::MAX)
}

/// A net live count as a reportable byte count, floored at zero. See [`LIVE`] for why the net can
/// legitimately be negative.
fn clamp(live: isize) -> usize {
    usize::try_from(live).unwrap_or(0)
}

/// The allocation figures for one measured scenario.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stats {
    /// Peak bytes live at any instant during the scenario.
    pub(crate) peak: usize,
    /// Bytes still live when the scenario finished — its retained footprint. Floored at zero: a
    /// scenario that frees more than it allocates retains nothing.
    pub(crate) live: usize,
    /// Total bytes ever handed out, including memory that was freed again. Distinguishes a
    /// scenario that churns from one that simply holds a lot.
    pub(crate) total: usize,
    /// Number of allocation calls, the figure an allocation-avoidance claim is really about.
    pub(crate) allocations: usize,
}

/// Read the current operation's counters without resetting them.
pub(crate) fn snapshot() -> Stats {
    Stats {
        peak: PEAK.load(Ordering::SeqCst),
        live: clamp(LIVE.load(Ordering::SeqCst)),
        total: TOTAL.load(Ordering::SeqCst),
        allocations: COUNT.load(Ordering::SeqCst),
    }
}

/// Run `f` with the counters zeroed, returning its result alongside the allocation it caused.
///
/// The counters are process-global, so two measurements cannot be in flight at once: the second
/// would zero the first's counters mid-scenario and corrupt both reports. A private mutex serializes
/// callers instead.
///
/// The lock is not reentrant: `f` must not itself call `measure`. Nesting is meaningless anyway,
/// since the inner call would reset the outer scenario's counters.
pub(crate) fn measure<T>(f: impl FnOnce() -> T) -> (T, Stats) {
    // A panic inside a measured scenario says nothing about the counters, which are reset on entry,
    // so a poisoned lock is recovered rather than propagated: one failing benchmark must not wedge
    // every later measurement.
    let _guard = MEASURING.lock().unwrap_or_else(PoisonError::into_inner);
    LIVE.store(0, Ordering::SeqCst);
    PEAK.store(0, Ordering::SeqCst);
    TOTAL.store(0, Ordering::SeqCst);
    COUNT.store(0, Ordering::SeqCst);
    let out = f();
    let stats = snapshot();
    (out, stats)
}
