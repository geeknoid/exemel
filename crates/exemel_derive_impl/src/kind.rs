//! Derive helper type `Kind`.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Scalar,
    Optional,
    Repeated,
}
