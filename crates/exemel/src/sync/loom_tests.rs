use super::{LockCell, OnceSlot, SyncCell, U64Cell, UsizeCell};
use alloc::format;
use core::ptr;
use loom::sync::Arc;
use loom::thread;

#[test]
fn loom_exclusive_borrows_preserve_updates_and_debug_never_waits() {
    loom::model(|| {
        let cell = Arc::new(LockCell::new(0));
        let held = cell.borrow_mut();
        let observer = Arc::clone(&cell);
        thread::spawn(move || {
            assert_eq!(format!("{:?}", observer.as_ref()), "LockCell(<borrowed>)");
            assert!(observer.try_borrow_mut().is_none());
        })
        .join()
        .expect("nonblocking observer");
        drop(held);
        let other = Arc::clone(&cell);
        let worker = thread::spawn(move || *other.borrow_mut() += 1);
        *cell.borrow_mut() += 1;
        worker.join().expect("concurrent borrower");
        assert_eq!(*cell.borrow_mut(), 2);
    });
}

#[test]
fn loom_copy_cell_updates_are_serialized() {
    loom::model(|| {
        let cell = Arc::new(SyncCell::new(0usize));
        let other = Arc::clone(&cell);
        let worker = thread::spawn(move || other.update(|value| (value + 1, ())));
        cell.update(|value| (value + 1, ()));
        worker.join().expect("concurrent updater");
        assert_eq!(cell.get(), 2);
    });
}

#[test]
fn loom_usize_reservations_cannot_overspend_or_exceed_depth() {
    loom::model(|| {
        let remaining = Arc::new(UsizeCell::new(1));
        let depth = Arc::new(UsizeCell::new(0));
        let other_remaining = Arc::clone(&remaining);
        let other_depth = Arc::clone(&depth);
        let worker = thread::spawn(move || {
            (
                other_remaining.checked_sub(1).is_some(),
                other_depth.try_increment_below(1),
            )
        });
        let charged = remaining.checked_sub(1).is_some();
        let entered = depth.try_increment_below(1);
        let (other_charged, other_entered) = worker.join().expect("concurrent reservation");
        assert_ne!(charged, other_charged);
        assert_ne!(entered, other_entered);
        assert_eq!(remaining.get(), 0);
        assert_eq!(depth.decrement_saturating(), 0);
        assert_eq!(depth.decrement_saturating(), 0);
    });
}

#[test]
fn loom_u64_work_reservations_saturate_without_overspending() {
    loom::model(|| {
        let remaining = Arc::new(U64Cell::new(1));
        let other = Arc::clone(&remaining);
        let worker = thread::spawn(move || other.checked_sub_or_zero(1));
        let charged = remaining.checked_sub_or_zero(1);
        let other_charged = worker.join().expect("concurrent work reservation");
        assert_ne!(charged, other_charged);
        assert_eq!(remaining.get(), 0);
    });
}

#[test]
fn loom_identity_reservations_are_unique_and_exhaustion_is_permanent() {
    use crate::sync::next_identity;
    use loom::sync::atomic::AtomicUsize;

    for initial in [1, usize::MAX - 1] {
        loom::model(move || {
            let counter = Arc::new(AtomicUsize::new(initial));
            let other = Arc::clone(&counter);
            let worker = thread::spawn(move || next_identity(&*other));
            let first = next_identity(&*counter);
            let second = worker.join().expect("concurrent identity allocation");
            if initial == 1 {
                let mut values = [
                    first.expect("first identity").get(),
                    second.expect("second identity").get(),
                ];
                values.sort_unstable();
                assert_eq!(values, [1, 2]);
            } else {
                assert_ne!(first.is_some(), second.is_some());
                assert_eq!(first.or(second).expect("last identity").get(), initial);
                assert!(next_identity(&*counter).is_none());
                assert!(next_identity(&*counter).is_none());
            }
        });
    }
}

#[test]
fn loom_once_slot_initializes_once_and_clones_and_takes_published_values() {
    use loom::sync::atomic::{AtomicUsize, Ordering};
    use loom::sync::mpsc;

    loom::model(|| {
        let slot = Arc::new(OnceSlot::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let other_slot = Arc::clone(&slot);
        let other_calls = Arc::clone(&calls);
        let worker = thread::spawn(move || {
            *other_slot.get_or_init(|| {
                other_calls.fetch_add(1, Ordering::SeqCst);
                started_tx.send(()).expect("waiting observer");
                release_rx.recv().expect("release initialization");
                [37usize; 4]
            })
        });
        started_rx.recv().expect("initialization started");
        assert!(slot.get().is_none());
        assert!(slot.as_ref().clone().get().is_none());
        release_tx.send(()).expect("initializing worker");
        let value = slot.get_or_init(|| {
            calls.fetch_add(1, Ordering::SeqCst);
            [99usize; 4]
        });
        assert_eq!(*value, [37; 4]);
        assert_eq!(worker.join().expect("initializer"), [37; 4]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let cloned = slot.as_ref().clone();
        assert_eq!(cloned.get(), Some(&[37; 4]));
        assert!(!ptr::eq(
            slot.get().expect("original value"),
            cloned.get().expect("cloned value"),
        ));
        let mut slot = Arc::try_unwrap(slot).expect("worker released the slot");
        assert_eq!(slot.take(), Some([37; 4]));
        assert!(slot.get().is_none());
        assert_eq!(*slot.get_or_init(|| [99; 4]), [99; 4]);
        assert_eq!(cloned.get(), Some(&[37; 4]));
    });
}
