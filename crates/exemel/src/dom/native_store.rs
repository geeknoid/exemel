#[cfg(feature = "readwrite-dom")]
use super::Document;
use super::ReadOnlyDocument;

/// A native store of the crate behind a type-erased navigator.
#[derive(Clone, Copy)]
pub(crate) enum NativeStore<'a> {
    #[cfg(feature = "readwrite-dom")]
    Document(&'a Document),
    ReadOnly(&'a ReadOnlyDocument),
}
