//! A rendered attribute record used while canonicalizing an element.

use alloc::borrow::Cow;

/// Attribute names and available values borrow the source. Inherited base-URI corrections own their values.
#[derive(Clone)]
pub(super) struct AttrEntry<'a> {
    pub(super) ns: &'a str,
    pub(super) local: &'a str,
    pub(super) prefix: Option<&'a str>,
    pub(super) value: Cow<'a, str>,
}

impl<'a> AttrEntry<'a> {
    #[inline]
    pub(super) fn sort_key(&self) -> (&'a str, &'a str) {
        (self.ns, self.local)
    }
}
