use super::evaluator::ResolvedTest;
use crate::SpinCell;
use crate::sync::next_identity;
use core::fmt;
use core::num::NonZeroUsize;
use core::panic::{RefUnwindSafe, UnwindSafe};
use core::sync::atomic::AtomicUsize;

static NEXT_IDENTITY: AtomicUsize = AtomicUsize::new(1);

/// The identity of the name resolutions that one [`Context`](crate::xpath::Context) shares
/// with its clones while its namespace bindings stay the same.
///
/// Each name step keeps its last resolution in a [`ResolvedTestSlot`], tagged with this identity.
/// The context takes a new identity when its bindings change, and an identity is never issued
/// twice, so a slot never answers for other bindings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::xpath) struct ResolvedTests(NonZeroUsize);

impl ResolvedTests {
    /// A new identity, or `None` when the identities are exhausted. A context without one
    /// resolves each test again.
    pub(in crate::xpath) fn new() -> Option<Self> {
        next_identity(&NEXT_IDENTITY).map(Self)
    }
}

/// The last resolution of one name step's test, kept in the compiled step.
///
/// Resolving a name test looks its names up in the document's interner. The slot answers only for
/// the same [`ResolvedTests`] identity and the same interner. The interner only grows, so a
/// resolution that found every name stays valid as the interner grows, and a resolution that
/// missed a name answers only while the interner has the same length.
///
/// A step that two contexts or two documents use in turn replaces its slot each time. A slot that
/// another thread holds is skipped, not awaited.
#[derive(Default)]
pub(in crate::xpath) struct ResolvedTestSlot(SpinCell<Option<Entry>>);

struct Entry {
    tests: ResolvedTests,
    source: NonZeroUsize,
    /// The interner length that a resolution with a missing name saw. `None` for a resolution
    /// that found every name.
    names: Option<usize>,
    resolved: ResolvedTest,
}

impl ResolvedTestSlot {
    /// The resolution for `tests` against the interner `source` holding `names` strings, from the
    /// slot or from `resolve`.
    pub(super) fn get_or_resolve(
        &self,
        tests: ResolvedTests,
        source: NonZeroUsize,
        names: usize,
        resolve: impl FnOnce() -> ResolvedTest,
    ) -> ResolvedTest {
        let Some(mut slot) = self.0.try_borrow_mut() else {
            return resolve();
        };
        if let Some(entry) = &*slot
            && entry.tests == tests
            && entry.source == source
            && entry.names.is_none_or(|len| len == names)
        {
            return entry.resolved.clone();
        }
        let resolved = resolve();
        *slot = Some(Entry {
            tests,
            source,
            names: resolved.misses_a_name().then_some(names),
            resolved: resolved.clone(),
        });
        resolved
    }
}

// A panic in `resolve` leaves the slot as it was, and the guard releases the lock as it unwinds.
impl UnwindSafe for ResolvedTestSlot {}
impl RefUnwindSafe for ResolvedTestSlot {}

/// A clone of a step starts with an empty slot.
impl Clone for ResolvedTestSlot {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl fmt::Debug for ResolvedTestSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ResolvedTestSlot")
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::{ResolvedTest, ResolvedTestSlot, ResolvedTests};
    use crate::NodeKind;
    use crate::xpath::eval::evaluator::{LocalTest, NsTest};
    use alloc::format;
    use core::cell::Cell;
    use core::num::NonZeroUsize;
    use std::sync::Barrier;
    use std::thread;

    fn found() -> ResolvedTest {
        ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Exact(crate::Atom::XML),
            ns: NsTest::NoNs,
        }
    }

    fn missing() -> ResolvedTest {
        ResolvedTest::Name {
            principal: NodeKind::Element,
            local: LocalTest::Never,
            ns: NsTest::Any,
        }
    }

    #[test]
    fn concurrent_resolutions_never_reuse_another_context_or_sources_entry() {
        let slot = ResolvedTestSlot::default();
        let start = Barrier::new(8);
        thread::scope(|scope| {
            for worker in 0..8 {
                let slot = &slot;
                let start = &start;
                scope.spawn(move || {
                    let tests = ResolvedTests::new().expect("context identity");
                    let source = NonZeroUsize::new(worker + 1).expect("source identity");
                    start.wait();
                    for names in 4..132 {
                        let expected_missing = worker % 2 == 0;
                        let resolved = slot.get_or_resolve(tests, source, names, || {
                            thread::yield_now();
                            if expected_missing { missing() } else { found() }
                        });
                        assert_eq!(resolved.misses_a_name(), expected_missing);
                    }
                });
            }
        });
    }

    /// Resolve through `slot` and report whether `resolve` ran.
    fn resolved(
        slot: &ResolvedTestSlot,
        tests: ResolvedTests,
        source: NonZeroUsize,
        names: usize,
        result: fn() -> ResolvedTest,
    ) -> bool {
        let ran = Cell::new(false);
        slot.get_or_resolve(tests, source, names, || {
            ran.set(true);
            result()
        });
        ran.get()
    }

    #[test]
    #[expect(
        clippy::redundant_clone,
        reason = "the test checks that a clone starts empty"
    )]
    fn a_slot_answers_only_for_its_identity_and_interner() {
        let tests = ResolvedTests::new().unwrap();
        let other_tests = ResolvedTests::new().unwrap();
        assert_ne!(tests, other_tests);
        let source = NonZeroUsize::MIN;
        let other_source = NonZeroUsize::new(2).unwrap();
        let slot = ResolvedTestSlot::default();

        assert!(resolved(&slot, tests, source, 4, found));
        assert!(!resolved(&slot, tests, source, 4, found));
        // A resolution that found its names survives growth of the interner.
        assert!(!resolved(&slot, tests, source, 9, found));
        assert!(resolved(&slot, other_tests, source, 9, found));
        assert!(resolved(&slot, other_tests, other_source, 9, found));
        // A clone starts empty and leaves the original slot filled.
        assert!(resolved(&slot.clone(), other_tests, other_source, 9, found));
        assert!(!resolved(&slot, other_tests, other_source, 9, found));
    }

    #[test]
    fn a_resolution_that_missed_a_name_expires_when_the_interner_grows() {
        let tests = ResolvedTests::new().unwrap();
        let source = NonZeroUsize::MIN;
        let slot = ResolvedTestSlot::default();

        assert!(resolved(&slot, tests, source, 4, missing));
        assert!(!resolved(&slot, tests, source, 4, missing));
        assert!(resolved(&slot, tests, source, 5, found));
        assert!(!resolved(&slot, tests, source, 6, found));
    }

    #[test]
    fn a_held_slot_resolves_without_caching() {
        let tests = ResolvedTests::new().unwrap();
        let source = NonZeroUsize::MIN;
        let slot = ResolvedTestSlot::default();
        let held = slot.0.try_borrow_mut().unwrap();
        assert!(resolved(&slot, tests, source, 4, found));
        assert!(resolved(&slot, tests, source, 4, found));
        drop(held);
        assert!(resolved(&slot, tests, source, 4, found));
        assert!(!resolved(&slot, tests, source, 4, found));
        assert_eq!(format!("{slot:?}"), "ResolvedTestSlot");
    }
}
