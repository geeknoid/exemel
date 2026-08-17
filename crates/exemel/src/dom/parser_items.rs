use crate::{Error, Result};

use super::byte_parse_engine::Operation;
use super::{DocumentSink, ParserItem};
#[cfg(feature = "xinclude")]
use alloc::string::String;

/// An operation of a [`ByteParser`], which parses one chunk or finishes the document.
///
/// [`ByteParser::push`] and [`ByteParser::finish`] return an operation. Call
/// [`next_item`](Self::next_item) until it returns `None`. A push operation returns `None` when
/// it uses up all of its chunk. A finish operation returns [`ParserItem::Complete`] with the
/// document, and then `None`.
///
/// The operation can return a [`ParserItem::Resource`] request. Answer the request before the
/// next call to `next_item`. The request borrows the operation, so the operation is not an
/// [`Iterator`]. If you drop the operation or a request too early, the session stops with a
/// cancellation error. Each error comes back one time, and then the operation returns `None`.
///
/// An operation is `Send`, so an async task can keep it across an `.await`.
///
/// # Examples
///
/// ```
/// use exemel::dom::{ByteParser, ParserItem};
///
/// let mut parser = ByteParser::new()?;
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
/// [`ByteParser`]: crate::dom::ByteParser
/// [`ByteParser::push`]: crate::dom::ByteParser::push
/// [`ByteParser::finish`]: crate::dom::ByteParser::finish
#[derive(Debug)]
#[must_use = "drain the operation to avoid cancelling construction"]
pub struct ParserItems<'a, B> {
    inner: Operation<'a, B, DocumentSink>,
}

impl<'a, B: AsRef<[u8]>> ParserItems<'a, B> {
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

    pub(super) fn new(inner: Operation<'a, B, DocumentSink>) -> Self {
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
    /// Returns an error if the input cannot be decoded or parsed, or if a resource fails. Also
    /// returns an error if the session was cancelled. Each error comes back one time.
    pub fn next_item(&mut self) -> Option<Result<ParserItem<'_, super::Document>>> {
        self.inner.next_item()
    }
}
