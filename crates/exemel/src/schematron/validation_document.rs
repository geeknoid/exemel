use super::include::SharedNavigator;
use crate::dom::Navigator;
use core::ops::Deref;

pub(super) enum ValidationDocument<'a> {
    Borrowed(&'a dyn Navigator),
    Owned(SharedNavigator),
}

impl<'a> Deref for ValidationDocument<'a> {
    type Target = dyn Navigator + 'a;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Borrowed(doc) => *doc,
            Self::Owned(doc) => doc.as_ref(),
        }
    }
}
