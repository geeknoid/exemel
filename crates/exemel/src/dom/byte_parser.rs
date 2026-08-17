use crate::stream::ByteReader;
use crate::{Error, Result};

use super::byte_parse_engine::ByteParseEngine;
use super::{DocumentOptions, DocumentSink, ParserItems};

/// A session that builds an editable [`Document`] from byte chunks, without doing any I/O.
///
/// A session keeps its state between calls, so you can give it the input in parts. You read the
/// bytes yourself, for example from a file, a socket, or an async stream. Then you pass them to
/// [`push`](Self::push) in chunks of any size. The parser finds the encoding, checks the XML, and
/// adds nodes to the tree while the chunks arrive. It keeps only the unfinished part of the
/// input, plus the document that it builds. An empty chunk does not end the input. To end the
/// input, call [`finish`](Self::finish).
///
/// The parser keeps DTD information and applies the [`DocumentFilter`] of its
/// [`DocumentOptions`] in the same way as [`Document::parse`].
///
/// # Operations
///
/// Each call to `push` returns an operation, a [`ParserItems`] value. An operation is the work
/// that one call starts. Call [`next_item`](ParserItems::next_item) on it until it returns `None`.
/// Then you can call `push` again. The operation keeps the chunk until the operation ends. If you
/// drop an operation before it returns `None`, the session stops with a cancellation error.
///
/// `finish` returns an operation that owns the unfinished document. Call `next_item` on it until
/// it returns [`ParserItem::Complete`] with the document. After that item, `next_item` returns
/// `None`.
///
/// # External resources
///
/// An external resource is a DTD or an entity that the document loads from another file. If you
/// create the parser with [`with_resource_requests`](Self::with_resource_requests), an operation
/// returns [`ParserItem::Resource`] when it needs one. Answer the request before you call
/// `next_item` again. If you drop a request without an answer, the session stops with a
/// cancellation error. The parsers from [`new`](Self::new) and [`with_options`](Self::with_options)
/// do not ask for external resources and do not load them.
///
/// # Inclusions
///
/// `XInclude` is a W3C standard that lets one XML document include another one. If the options
/// turn on inclusion with `DocumentOptions::with_xinclude` (feature `xinclude`), the `finish`
/// operation first checks the rest of the main input. Then it returns a `ParserItem::Include`
/// request for each inclusion. Answer each request before you call `next_item` again. The parser
/// reads included XML with the reader options of the `XIncludeOptions`. If those reader options
/// are not set, it uses the reader options of the [`DocumentOptions`].
///
/// # The first error
///
/// After the first error, the session stops. Each later call to `push` or `finish` returns a copy
/// of that first error, and [`failure`](Self::failure) returns it too. An operation reports each
/// error one time and then returns `None`.
///
/// # Threads
///
/// A session is `Send`, so an async task can keep it across an `.await`. A thread can also send
/// it to another thread.
///
/// # Examples
///
/// Parse a document that arrives in two chunks:
///
/// ```
/// use exemel::dom::{ByteParser, ParserItem};
///
/// let mut parser = ByteParser::new()?;
/// for chunk in [b"<greeting>Hel".as_slice(), b"lo</greeting>"] {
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
/// assert_eq!(doc.root().as_node().string_value(), "Hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Answer a request for an external entity from memory:
///
/// ```
/// use exemel::dom::{ByteParser, DocumentOptions, ParserItem};
///
/// let xml = br#"<!DOCTYPE r [<!ENTITY name SYSTEM "name.txt">]><r>Hello, &name;!</r>"#;
/// let mut parser = ByteParser::with_resource_requests(&DocumentOptions::default())?;
/// let mut requested = Vec::new();
///
/// let mut operation = parser.push(xml.as_slice())?;
/// while let Some(item) = operation.next_item() {
///     if let ParserItem::Resource(request) = item? {
///         requested.push(request.system_id().to_owned());
///         request.provide("world");
///     }
/// }
/// drop(operation);
///
/// let mut operation = parser.finish()?;
/// let item = operation.next_item().ok_or("missing document")??;
/// let ParserItem::Complete(doc) = item else {
///     return Err("expected the document".into());
/// };
/// assert_eq!(requested, ["name.txt"]);
/// assert_eq!(doc.root().as_node().string_value(), "Hello, world!");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Document`]: crate::dom::Document
/// [`Document::parse`]: crate::dom::Document::parse
/// [`DocumentFilter`]: crate::dom::DocumentFilter
/// [`ParserItem::Complete`]: crate::dom::ParserItem::Complete
/// [`ParserItem::Resource`]: crate::dom::ParserItem::Resource
#[derive(Debug)]
#[must_use = "finish the session to obtain the document"]
pub struct ByteParser {
    engine: ByteParseEngine<DocumentSink>,
}

impl ByteParser {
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
    /// # Examples
    ///
    /// Drop the comments while the document loads:
    ///
    /// ```
    /// use exemel::dom::{ByteParser, DocumentFilter, DocumentOptions, ParserItem};
    ///
    /// let filter = DocumentFilter::new().with_strip_comments(true);
    /// let options = DocumentOptions::default().with_filter(filter);
    /// let mut parser = ByteParser::with_options(&options)?;
    /// let mut operation = parser.push(b"<r><!--note-->text</r>".as_slice())?;
    /// while let Some(item) = operation.next_item() {
    ///     if let ParserItem::Resource(request) = item? {
    ///         request.unavailable();
    ///     }
    /// }
    /// drop(operation);
    ///
    /// let mut operation = parser.finish()?;
    /// let item = operation.next_item().ok_or("missing document")??;
    /// let ParserItem::Complete(doc) = item else {
    ///     return Err("expected the document".into());
    /// };
    /// assert_eq!(doc.to_xml_string()?, "<r>text</r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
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
    /// Answer the request before you advance the operation. See the type documentation for an
    /// example.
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
    /// [`next_item`](ParserItems::next_item) on it until it returns `None`, then call `push` again.
    /// If you drop the operation before that, the session stops with a cancellation error. An empty
    /// chunk does not end the input.
    ///
    /// # Examples
    ///
    /// The chunk stays borrowed while the operation exists:
    ///
    /// ```compile_fail,E0502
    /// use exemel::dom::ByteParser;
    /// let mut parser = ByteParser::new().unwrap();
    /// let mut bytes = b"<r/>".to_vec();
    /// let mut operation = parser.push(&bytes).unwrap();
    /// bytes.clear();
    /// let _ = operation.next_item();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or an operation was
    /// cancelled.
    pub fn push<B: AsRef<[u8]>>(&mut self, input: B) -> Result<ParserItems<'_, B>> {
        Ok(ParserItems::new(self.engine.push(input)?))
    }

    /// Ends the input and returns an operation that completes the document.
    ///
    /// Call [`next_item`](ParserItems::next_item) on the operation until it returns
    /// [`ParserItem::Complete`] with the document. The operation reports errors that it finds at
    /// the end of the input, for example an unclosed element.
    ///
    /// # Examples
    ///
    /// `finish` consumes the parser:
    ///
    /// ```compile_fail,E0382
    /// use exemel::dom::ByteParser;
    /// let parser = ByteParser::new().unwrap();
    /// let _ = parser.finish();
    /// let _ = parser.finish();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or an operation was
    /// cancelled.
    ///
    /// [`ParserItem::Complete`]: crate::dom::ParserItem::Complete
    pub fn finish(self) -> Result<ParserItems<'static, [u8; 0]>> {
        Ok(ParserItems::new(self.engine.finish()?))
    }
}
