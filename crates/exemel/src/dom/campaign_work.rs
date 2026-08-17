use alloc::collections::BTreeMap;
use core::cell::RefCell;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Work {
    DeepMemberComparison,
    NamespaceBindingRestore,
    #[cfg(feature = "readwrite-dom")]
    SimpleOpenGrowth,
    #[cfg(feature = "readwrite-dom")]
    RepairedIdWriteLock,
    RepairedIdReadLock,
    NamespaceReuseComparison,
    DedupComparison,
    DedupSort,
    #[cfg(feature = "readwrite-dom")]
    NavReplayAttributeClone,
    #[cfg(feature = "readwrite-dom")]
    AncestorParentWalk,
    WriterInputEvent,
    #[cfg(feature = "readwrite-dom")]
    LeafNamespaceLookup,
    #[cfg(feature = "readwrite-dom")]
    StreamedNodeGrowth,
    #[cfg(feature = "xinclude")]
    XIncludeWalk,
    #[cfg(feature = "xinclude")]
    XIncludeNameSlow,
    #[cfg(feature = "xinclude")]
    XIncludeAtomImport,
    #[cfg(feature = "xinclude")]
    XIncludeChunkCopy,
    FilterScopePush,
    NamespaceStructuralOrder,
    NamespaceNodeGrowth,
    #[cfg(feature = "schematron")]
    SchematronNameGrowth,
    #[cfg(feature = "schematron")]
    SchematronMessageGrowth,
    #[cfg(feature = "schematron")]
    SchematronPlanGrowth,
    #[cfg(feature = "schematron")]
    SchematronByteFeed,
    #[cfg(feature = "schematron")]
    SchematronPathGrowth,
    #[cfg(feature = "schematron")]
    SchematronOffsetGrowth,
    #[cfg(feature = "schematron")]
    SchematronLiteralGrowth,
    #[cfg(feature = "readwrite-dom")]
    NameAdmission,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyNameAdmission,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyIdVisit,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyOrderReservation,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyMergeReservation,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyRangeSearch,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyDoctypeScan,
    #[cfg(feature = "readonly-dom")]
    ReadOnlyIdCarry,
    #[cfg(feature = "readwrite-dom")]
    NativeRankBuild,
    #[cfg(feature = "readwrite-dom")]
    NativeRankWrite,
    #[cfg(feature = "readwrite-dom")]
    NativeDescendantRangeSearch,
    #[cfg(feature = "readwrite-dom")]
    DocumentShrink,
    #[cfg(feature = "readwrite-dom")]
    DocumentSimpleFastPath,
    #[cfg(feature = "readwrite-dom")]
    DocumentReaderReservation,
    #[cfg(feature = "readwrite-dom")]
    DocumentUncheckedWrite,
    #[cfg(feature = "readwrite-dom")]
    DocumentCheckedReservation,
    #[cfg(feature = "readwrite-dom")]
    ElementNameGroupPeak,
    #[cfg(feature = "readwrite-dom")]
    ElementNameGroupGrowth,
    #[cfg(feature = "readwrite-dom")]
    DeclaredIdLinearScan,
    #[cfg(feature = "readwrite-dom")]
    DeclaredIdSetInsert,
    #[cfg(feature = "readwrite-dom")]
    DeclaredIdSetSeed,
    #[cfg(feature = "readwrite-dom")]
    NativeIdAttributeScan,
    #[cfg(feature = "readwrite-dom")]
    NamespaceMaterializationWalk,
    #[cfg(feature = "readwrite-dom")]
    NamespaceUndoPeak,
    #[cfg(feature = "dsig")]
    SignatureIdScan,
    #[cfg(feature = "dsig")]
    SignatureAsyncDispatch,
    #[cfg(feature = "dsig")]
    SignatureBufferGrowth,
    #[cfg(feature = "dsig")]
    SignatureByteFeed,
    #[cfg(feature = "c14n")]
    CanonicalPrefixGrowth,
    #[cfg(feature = "c14n")]
    CanonicalScopePush,
    #[cfg(feature = "c14n")]
    CanonicalBufferGrowth,
    #[cfg(feature = "c14n")]
    CanonicalSplitCopy,
    #[cfg(feature = "c14n")]
    CanonicalByteFeed,
    #[cfg(feature = "c14n")]
    CanonicalSingleSetup,
    #[cfg(feature = "c14n")]
    CanonicalSubsetVisit,
    #[cfg(feature = "c14n")]
    CanonicalBoundScan,
    #[cfg(feature = "c14n")]
    CanonicalListedCheck,
    #[cfg(feature = "catalog")]
    CatalogLinearProbe,
}

std::thread_local! {
    static OBSERVED: RefCell<Option<BTreeMap<Work, usize>>> = const { RefCell::new(None) };
}

pub(crate) fn record(work: Work) {
    // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec12:c3b22ebafe69 default_after still executes record_amount(work, 1); its result and the replacement default are both unit, with identical observer side effects.")]
    record_amount(work, 1);
}

pub(super) fn record_amount(work: Work, amount: usize) {
    OBSERVED.with(|observed| {
        if let Some(counts) = observed.borrow_mut().as_mut() {
            *counts.entry(work).or_default() += amount;
        }
    });
}

#[cfg(feature = "readwrite-dom")]
pub(super) fn record_max(work: Work, amount: usize) {
    OBSERVED.with(|observed| {
        if let Some(counts) = observed.borrow_mut().as_mut() {
            let maximum = counts.entry(work).or_default();
            *maximum = (*maximum).max(amount);
        }
    });
}

pub(crate) fn observe<T>(run: impl FnOnce() -> T) -> (T, BTreeMap<Work, usize>) {
    struct Restore(Option<BTreeMap<Work, usize>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OBSERVED.with(|observed| {
                observed.replace(self.0.take());
            });
        }
    }
    let _restore = Restore(OBSERVED.with(|observed| observed.replace(Some(BTreeMap::new()))));
    let result = run();
    let counts = OBSERVED.with(|observed| observed.borrow_mut().take().expect("active observer"));
    (result, counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic;

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn gamma_maximum_records_the_peak_not_the_last_or_smallest_amount() {
        let ((), counts) = observe(|| {
            assert!(OBSERVED.with(|cell| cell.borrow().as_ref().expect("observer").is_empty()));
            for amount in [7, 3, 11, 5] {
                record_max(Work::ElementNameGroupPeak, amount);
            }
        });
        assert_eq!(counts.len(), 1);
        assert_eq!(counts.get(&Work::ElementNameGroupPeak), Some(&11));
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "exercise observer restoration during unwinding"
    )]
    fn gamma_nested_observers_restore_outer_counts_after_return_and_unwind() {
        let ((), outer) = observe(|| {
            record_amount(Work::DedupComparison, 3);
            let (value, inner) = observe(|| {
                record(Work::DedupSort);
                17
            });
            assert_eq!(value, 17);
            assert_eq!(inner.len(), 1);
            assert_eq!(inner.get(&Work::DedupSort), Some(&1));
            assert_eq!(
                OBSERVED.with(|cell| cell.borrow().clone()),
                Some(BTreeMap::from([(Work::DedupComparison, 3)]))
            );
            let panic = panic::catch_unwind(|| {
                observe(|| {
                    record(Work::WriterInputEvent);
                    panic!("observer restoration");
                });
            });
            assert!(panic.is_err());
            record(Work::DedupComparison);
        });
        assert_eq!(outer, BTreeMap::from([(Work::DedupComparison, 4)]));
        assert!(OBSERVED.with(|cell| cell.borrow().is_none()));
    }
}
