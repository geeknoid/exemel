//! Derive helper type `ValueKind`.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueKind {
    Scalar,
    Nested,
}
