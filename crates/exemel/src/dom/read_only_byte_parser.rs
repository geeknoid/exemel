use crate::stream::ByteReader;
use crate::{Error, Result};

use super::byte_parse_engine::ByteParseEngine;
use super::ro_store::RoBuilder;
use super::{DocumentOptions, ReadOnlyParserItems};

/// A session that builds a compact [`ReadOnlyDocument`] from byte chunks, without doing any I/O.
///
/// This parser works like the editable `ByteParser`, with the same rules for chunks, operations,
/// resource requests, inclusions, cancellation, and errors. The only difference is the result. A
/// [`ReadOnlyDocument`] uses less memory than an editable document, but you cannot change it.
/// The parser builds the compact document directly and never builds an editable document. This
/// is also true when inclusion loading is on.
///
/// A session is `Send`, so an async task can keep it across an `.await`.
///
/// # Examples
///
/// Parse a document that arrives in two chunks:
///
/// ```
/// use exemel::dom::{ParserItem, ReadOnlyByteParser};
///
/// let mut parser = ReadOnlyByteParser::new()?;
/// for chunk in [b"<list><item>a</item>".as_slice(), b"<item>b</item></list>"] {
///     let mut operation = parser.push(chunk)?;
///     while let Some(item) = operation.next_item() {
///         if let ParserItem::Resource(request) = item? {
///             request.unavailable();
///         }
///     }
/// }
///
/// let mut operation = parser.finish()?;
/// let item = operation.next_item().ok_or("missing document")??;
/// let ParserItem::Complete(doc) = item else {
///     return Err("expected the document".into());
/// };
/// assert_eq!(doc.root().as_node().string_value(), "ab");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The chunk stays borrowed while the operation exists:
///
/// ```compile_fail,E0502
/// use exemel::dom::ReadOnlyByteParser;
/// let mut parser = ReadOnlyByteParser::new().unwrap();
/// let mut bytes = b"<r/>".to_vec();
/// let mut operation = parser.push(&bytes).unwrap();
/// bytes.clear();
/// let _ = operation.next_item();
/// ```
///
/// [`ReadOnlyDocument`]: crate::dom::ReadOnlyDocument
#[derive(Debug)]
#[must_use = "finish the session to obtain the document"]
pub struct ReadOnlyByteParser {
    engine: ByteParseEngine<RoBuilder>,
}

impl ReadOnlyByteParser {
    /// Creates a parser with the default [`DocumentOptions`].
    ///
    /// The parser does not ask for external resources.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left. Each document
    /// gets a unique identity from a counter that the whole process shares.
    pub fn new() -> Result<Self> {
        Self::with_options(&DocumentOptions::default())
    }

    /// Creates a parser with the given options.
    ///
    /// The parser copies the options, so it does not borrow `options`. It does not ask for external
    /// resources.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left.
    pub fn with_options(options: &DocumentOptions) -> Result<Self> {
        Ok(Self {
            engine: ByteParseEngine::new(ByteReader::with_options(&options.reader), options)?,
        })
    }

    /// Creates a parser that asks the caller for external DTDs and external entities.
    ///
    /// When the parser needs a resource, the operation returns a [`ParserItem::Resource`] request.
    /// Answer the request before you advance the operation.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left.
    ///
    /// [`ParserItem::Resource`]: crate::dom::ParserItem::Resource
    pub fn with_resource_requests(options: &DocumentOptions) -> Result<Self> {
        Ok(Self {
            engine: ByteParseEngine::new(
                ByteReader::with_resource_requests(&options.reader),
                options,
            )?,
        })
    }

    /// Returns the first error of this session, or `None` if no error occurred.
    ///
    /// An unanswered resource request and a dropped operation also count as errors.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.engine.failure()
    }

    /// Starts an operation that parses one more chunk of input.
    ///
    /// The operation keeps `input` until the operation ends. Call
    /// [`next_item`](ReadOnlyParserItems::next_item) on it until it returns `None`. Then call
    /// `push` again. If you drop the operation before that, the session stops with a cancellation
    /// error. An empty chunk does not end the input.
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or an operation was
    /// cancelled.
    pub fn push<B: AsRef<[u8]>>(&mut self, input: B) -> Result<ReadOnlyParserItems<'_, B>> {
        Ok(ReadOnlyParserItems::new(self.engine.push(input)?))
    }

    /// Ends the input and returns an operation that completes the document.
    ///
    /// Call [`next_item`](ReadOnlyParserItems::next_item) on the operation until it returns
    /// `ParserItem::Complete` with the document. The operation reports errors that it finds at the
    /// end of the input, for example an unclosed element.
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or an operation was
    /// cancelled.
    pub fn finish(self) -> Result<ReadOnlyParserItems<'static, [u8; 0]>> {
        Ok(ReadOnlyParserItems::new(self.engine.finish()?))
    }
}
