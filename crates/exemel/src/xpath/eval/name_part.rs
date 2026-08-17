//! Which part of an expanded name a name function returns.

#[derive(Clone, Copy)]
pub(super) enum NamePart {
    Local,
    Namespace,
    Full,
}
