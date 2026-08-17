use crate::{Error, Result};

use super::byte_parse_engine::Operation;
use super::ro_store::RoBuilder;
use super::{ParserItem, ReadOnlyDocument};
#[cfg(feature = "xinclude")]
use alloc::string::String;

/// An operation of a [`ReadOnlyByteParser`], which parses one chunk or finishes the document.
///
/// The operation follows the same rules as the editable `ParserItems`. Call
/// [`next_item`](Self::next_item) until it returns `None`. Answer each resource request before
/// the next call. A finish operation returns `ParserItem::Complete` with a [`ReadOnlyDocument`].
///
/// # Examples
///
/// ```
/// use exemel::dom::{ParserItem, ReadOnlyByteParser};
///
/// let mut parser = ReadOnlyByteParser::new()?;
/// let mut operation = parser.push(b"<r>text</r>".as_slice())?;
/// while let Some(item) = operation.next_item() {
///     if let ParserItem::Resource(request) = item? {
///         request.unavailable();
///     }
/// }
/// assert!(operation.failure().is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`ReadOnlyByteParser`]: crate::dom::ReadOnlyByteParser
#[derive(Debug)]
#[must_use = "drain the operation to avoid cancelling construction"]
pub struct ReadOnlyParserItems<'a, B> {
    inner: Operation<'a, B, RoBuilder>,
}

impl<'a, B: AsRef<[u8]>> ReadOnlyParserItems<'a, B> {
    /// Sets the URI of the main document before a finish operation starts.
    ///
    /// The finished document keeps this URI. The parser also resolves relative `href` values of
    /// inclusions against it. Call this method before the first call to
    /// [`next_item`](Self::next_item). If you pass a `String`, the method keeps it without a copy.
    ///
    /// # Errors
    ///
    /// Returns an error if this is a push operation, if inclusion loading is off, or if `next_item`
    /// was already called on this operation.
    #[cfg(feature = "xinclude")]
    pub fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        self.inner.set_base_uri(uri)
    }

    pub(super) fn new(inner: Operation<'a, B, RoBuilder>) -> Self {
        Self { inner }
    }

    /// Returns the first error of the session, or `None` if no error occurred.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.inner.failure()
    }

    /// Advances the operation to the next request, to the finished document, or to the end.
    ///
    /// Returns `None` when a push operation uses up all of its chunk, and after the finished
    /// document.
    ///
    /// # Errors
    ///
    /// Returns an error if the input cannot be decoded or parsed, or if the compact store is full.
    /// Also returns an error if a resource fails or the session was cancelled. Each error comes
    /// back one time.
    pub fn next_item(&mut self) -> Option<Result<ParserItem<'_, ReadOnlyDocument>>> {
        self.inner.next_item()
    }
}
