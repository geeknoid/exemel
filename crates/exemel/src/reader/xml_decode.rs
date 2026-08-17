//! Helpers for decoding typed values from XML events.

use crate::{Attribute, Interner};

/// Match an expanded event name against a local name and optional namespace URI.
///
/// Resolve both parts with the interner that supplied the event.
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
/// Use the event's interner. The prefix does not affect the match.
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
