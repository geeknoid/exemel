//! Derive helper type `FieldMode`.

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum FieldMode {
    Element,
    Attribute,
    Text,
}
