//! Interior mutability for state that the parts of one `Send` session share.
//!
//! Detached requests can access shared state concurrently with their session.
//! [`LockCell`] waits for exclusive access using a blocking mutex with `std`
//! and a spin mutex without it. The other cells also tolerate contention.

mod identity_counter;
#[cfg(any(
    test,
    feature = "schematron",
    feature = "xslt",
    feature = "dsig",
    all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
mod lock_cell;
#[cfg(all(test, loom, feature = "xpath"))]
mod loom_tests;
mod once_slot;
#[cfg(any(test, feature = "c14n", feature = "xpath"))]
mod spin_cell;
#[cfg(feature = "xpath")]
mod sync_cell;
#[cfg(feature = "xpath")]
mod u64_cell;
#[cfg(feature = "xpath")]
mod usize_cell;

pub(crate) use identity_counter::next_identity;
#[cfg(any(
    all(test, feature = "xpath", any(loom, feature = "readwrite-dom")),
    feature = "schematron",
    feature = "xslt",
    feature = "dsig",
    all(
        feature = "xinclude",
        any(feature = "readwrite-dom", feature = "readonly-dom")
    )
))]
pub(crate) use lock_cell::LockCell;
pub(crate) use once_slot::OnceSlot;
#[cfg(any(feature = "c14n", feature = "xpath"))]
pub(crate) use spin_cell::SpinCell;
#[cfg(feature = "xpath")]
pub(crate) use sync_cell::SyncCell;
#[cfg(feature = "xpath")]
pub(crate) use u64_cell::U64Cell;
#[cfg(feature = "xpath")]
pub(crate) use usize_cell::UsizeCell;
