//! Helpers for decoding typed values from XML events.

use crate::{Attribute, Interner};

/// Match an expanded event name against a local name and optional namespace URI.
///
/// See the [`super::EventReader`] example for a name check against a reader's interner.
#[must_use]
pub(crate) fn matches_name(
    interner: &Interner,
    expanded: crate::ExpandedName,
    local: impl AsRef<str>,
    namespace: Option<&str>,
) -> bool {
    let local = local.as_ref();
    interner.resolve(expanded.local) == local
        && expanded.namespace.map(|atom| interner.resolve(atom)) == namespace
}

/// Read an attribute by expanded name.
///
/// See the [`super::EventReader`] example for attribute lookup using the same interner
/// as the event.
#[must_use]
pub(crate) fn attribute<'a>(
    attrs: &'a [Attribute<'_>],
    interner: &Interner,
    local: impl AsRef<str>,
    namespace: Option<&str>,
) -> Option<&'a str> {
    let local = local.as_ref();
    attrs
        .iter()
        .find(|attr| matches_name(interner, attr.expanded, local, namespace))
        .map(|attr| attr.value.as_str())
}
