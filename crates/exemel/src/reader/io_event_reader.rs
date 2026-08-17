//! Incremental synchronous event reader over a [`std::io::Read`] source.

use crate::Interner;
use crate::XmlEvent;
use crate::reader::decode_buffer::{COMPACT_THRESHOLD, DecodeBuffer, READ_CHUNK};
use crate::reader::push_reader::resource_requests_unsupported;
use crate::reader::{PushReader, PushReaderStep};
use crate::{Error, Position, Result};
use crate::{
    model::XmlSpace,
    reader::AttributeDefaultDecl,
    reader::DeclaredIdAttribute,
    stream::{ReaderOptions, ResourceRequest, adapters::EventReader},
};
use alloc::vec;
use alloc::vec::Vec;
use std::fs::File;
use std::io::{self, BufReader, ErrorKind, Read};
use std::path::Path;

/// Request at most this many bytes from a blocking source per refill.
const IO_READ_SIZE: usize = 64 * 1024;

type ResourceHandler<'a> = dyn FnMut(ResourceRequest<'_>) -> Result<()> + 'a;

/// A reader that lends events one at a time from a blocking [`std::io::Read`] source.
///
/// Use this reader for a file, a socket, or another byte source. Unlike
/// [`StringEventReader`](crate::stream::adapters::StringEventReader), it does not need the whole
/// document in memory. It reads the source in chunks and drops the input that it parsed. The
/// reader detects the encoding from a byte-order mark or from the XML declaration. It needs the
/// `std` feature.
///
/// The reader keeps each distinct name that it reads until you drop it. With the default
/// configuration, a long stream with many new names can use much memory. To limit this memory, set
/// [`ReaderOptions::with_max_distinct_names`] and
/// [`ReaderOptions::with_max_distinct_name_bytes`], or start from [`ReaderOptions::hardened`].
///
/// Each event borrows the reader, so use the event before you ask for the next one. The reader
/// starts to read on the first call to [`next_event`](Self::next_event). It retries a read that
/// fails with [`ErrorKind::Interrupted`](std::io::ErrorKind::Interrupted). Any other read,
/// decoding, or parse error appears once and ends the reading. Read through `None` to make sure
/// that the whole document is well-formed.
///
/// The reader reads the internal DTD subset, but it loads no external resources. To load them,
/// call [`EventReader::next_event_with_resources`] for every event, starting with the first.
///
/// A text run can arrive as several `Text` events, so join adjacent `Text` events.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::model::EventKind;
/// use exemel::stream::adapters::IoEventReader;
/// use std::io::Cursor;
///
/// let mut reader = IoEventReader::from_reader(Cursor::new(b"<message>hello</message>"));
/// let mut text = String::new();
/// while let Some(event) = reader.next_event() {
///     if let EventKind::Text(chunk) = event?.kind() {
///         text.push_str(chunk);
///     }
/// }
/// assert_eq!(text, "hello");
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "consume the reader through None to validate the complete document"]
pub struct IoEventReader<R> {
    parser: PushReader,
    source: R,
    decoder: DecodeBuffer,
    /// Read target, zeroed once per size and reused. It doubles after each read that fills it, up
    /// to [`IO_READ_SIZE`], so a small or slow source never pays for the largest buffer.
    scratch: Vec<u8>,
    /// A decoding error to report once the text decoded before it is parsed.
    deferred: Option<Error>,
    /// Holds `StartDocument` briefly while borrowing it with reader options for `XInclude` loaders.
    start_document: Option<XmlEvent<'static>>,
    eof: bool,
    done: bool,
    failure: Option<Error>,
}

impl<R> IoEventReader<R> {
    /// Recovers the source, discarding parser state and any bytes read ahead.
    #[must_use]
    pub fn into_inner(self) -> R {
        self.source
    }
}

impl<'a, R: Read> EventReader<'a> for IoEventReader<R> {
    fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'a>>> {
        self.next_event()
    }

    fn next_event_with_resources(
        &mut self,
        base_uri: Option<&str>,
        on_resource: &mut dyn FnMut(ResourceRequest<'_>) -> Result<()>,
    ) -> Option<Result<crate::model::XmlEvent<'_, 'a>>> {
        self.parser.enable_resource_requests(base_uri);
        self.next_model_event(Some(on_resource))
    }

    fn declared_id_attributes(&self) -> Vec<crate::model::DeclaredIdAttribute<'_>> {
        self.declared_id_attributes().collect()
    }

    fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        self.for_each_unparsed_entity(visit);
    }

    fn base_uri(&self) -> Option<&str> {
        self.base_uri()
    }

    fn event_origin(&self) -> Option<crate::model::EventOrigin<'_>> {
        self.parser.event_origin()
    }

    fn is_recovering(&self) -> bool {
        self.parser.is_recovering()
    }
}

impl<R: Read> IoEventReader<R> {
    /// Returns the reader with its source URI set to `uri`.
    ///
    /// The reader resolves a relative system identifier in a resource request against this URI.
    /// Set the URI before you read the first event. It takes precedence over the `base_uri`
    /// argument of [`EventReader::next_event_with_resources`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::ResourceRequest;
    /// use exemel::stream::adapters::{EventReader, IoEventReader};
    ///
    /// let xml = r#"<!DOCTYPE note SYSTEM "note.dtd"><note>&sig;</note>"#;
    /// let base = "https://example.org/notes/today.xml";
    /// let mut reader = IoEventReader::from_reader(xml.as_bytes()).with_base_uri(base);
    /// let mut answer = |request: ResourceRequest<'_>| {
    ///     if request.system_id() == "https://example.org/notes/note.dtd" {
    ///         request.provide(r#"<!ENTITY sig "Ann">"#);
    ///     } else {
    ///         request.unavailable();
    ///     }
    ///     Ok(())
    /// };
    /// let mut text = String::new();
    /// while let Some(event) = reader.next_event_with_resources(None, &mut answer) {
    ///     if let EventKind::Text(part) = event?.kind() {
    ///         text.push_str(part);
    ///     }
    /// }
    /// assert_eq!(text, "Ann");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_base_uri(mut self, uri: impl AsRef<str>) -> Self {
        self.parser.set_resource_base_uri(uri.as_ref());
        self
    }

    /// Returns the source URI, or `None` if no URI is set.
    ///
    /// [`Self::with_base_uri`] sets the URI. [`IoEventReader::from_file`] sets it to the
    /// absolute `file:` URI of the file.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let reader = IoEventReader::from_reader(&b"<a/>"[..]);
    /// assert_eq!(reader.base_uri(), None);
    /// let reader = reader.with_base_uri("https://example.org/a.xml");
    /// assert_eq!(reader.base_uri(), Some("https://example.org/a.xml"));
    /// ```
    #[must_use]
    pub fn base_uri(&self) -> Option<&str> {
        self.parser.base_uri()
    }

    /// Creates a reader with the default configuration over a blocking byte source.
    ///
    /// The reader reads nothing until the first call to [`next_event`](Self::next_event). To
    /// keep ownership of the source, pass `&mut source`, because `&mut R` also implements
    /// [`Read`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::IoEventReader;
    /// use std::io::Read;
    ///
    /// let mut source: &[u8] = b"<a/><!-- trailing data -->";
    /// let mut reader = IoEventReader::from_reader(&mut source);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// let mut rest = Vec::new();
    /// source.read_to_end(&mut rest)?;
    /// assert!(rest.is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn from_reader(source: R) -> Self {
        Self::from_reader_with_options(source, &ReaderOptions::default())
    }

    /// Creates a reader with the given configuration over a blocking byte source.
    ///
    /// The reader copies `options`. It reads nothing until the first call to
    /// [`next_event`](Self::next_event). The `max_document_size` limit applies to the source
    /// bytes, not to the decoded text.
    ///
    /// To keep ownership, pass `&mut source`. The reader can read ahead.
    /// After you drop the reader, do not assume that the source points just past the last event.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let options = ReaderOptions::default().with_max_document_size(8);
    /// let mut source = std::io::Cursor::new(b"<a>too long</a>");
    /// let mut reader = IoEventReader::from_reader_with_options(&mut source, &options);
    /// while let Some(event) = reader.next_event() {
    ///     if event.is_err() {
    ///         break;
    ///     }
    /// }
    /// assert!(reader.failure().is_some_and(|error| error.category()
    ///     == exemel::ErrorCategory::ResourceLimit));
    /// drop(reader);
    /// source.set_position(0);
    /// let mut retry = IoEventReader::from_reader(&mut source);
    /// while let Some(event) = retry.next_event() {
    ///     event?;
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn from_reader_with_options(source: R, options: &ReaderOptions) -> Self {
        // The decoder enforces the source-byte ceiling. Decoded UTF-8 has a different size.
        Self::with_parser(
            source,
            options,
            PushReader::with_options(options).with_source_size_checked_externally(),
        )
    }

    fn with_parser(source: R, options: &ReaderOptions, parser: PushReader) -> Self {
        Self {
            parser,
            source,
            decoder: DecodeBuffer::new(options.max_document_size())
                .with_max_declaration_len(options.declaration_limit()),
            scratch: vec![u8::MIN; READ_CHUNK],
            deferred: None,
            start_document: None,
            eof: false,
            done: false,
            failure: None,
        }
    }

    /// Access the interner used for names.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        self.parser.interner()
    }

    /// Returns the first failure, or `None` if no read, decoding, or parse step failed.
    ///
    /// The reader keeps the failure after [`next_event`](Self::next_event) returns `None`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let mut reader = IoEventReader::from_reader(&b"<a></b>"[..]);
    /// while reader.next_event().is_some() {}
    /// assert!(reader.failure().is_some_and(|error| error.is_mismatched_end_tag()));
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    /// Returns the `xml:space` setting in scope after the last event.
    ///
    /// See [`StringEventReader::xml_space`](crate::stream::adapters::StringEventReader::xml_space)
    /// for an example.
    #[must_use]
    pub fn xml_space(&self) -> XmlSpace {
        self.parser.xml_space()
    }

    /// The ID-typed attributes declared so far in the internal subset.
    pub(crate) fn raw_declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.parser.declared_id_attributes()
    }

    /// The default attributes declared so far in the internal subset.
    pub(super) fn raw_attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.parser.attribute_defaults()
    }

    /// Returns the `ID` attribute declarations that the reader found in the DTD so far.
    ///
    /// The items borrow their names from the reader, so nothing is copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let xml = b"<!DOCTYPE shelf [<!ATTLIST book code ID #REQUIRED>]><shelf/>";
    /// let mut reader = IoEventReader::from_reader(&xml[..]);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// let ids: Vec<_> = reader
    ///     .declared_id_attributes()
    ///     .map(|id| format!("{}@{}", id.element(), id.attribute()))
    ///     .collect();
    /// assert_eq!(ids, ["book@code"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = crate::model::DeclaredIdAttribute<'_>> {
        self.raw_declared_id_attributes()
            .map(|decl| crate::model::DeclaredIdAttribute::from_raw(decl, self.interner()))
    }

    /// Returns the default attribute values that the reader found in the DTD so far.
    ///
    /// The items borrow their names and values from the reader, so nothing is copied.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let xml = br#"<!DOCTYPE note [<!ATTLIST note lang CDATA "en">]><note/>"#;
    /// let mut reader = IoEventReader::from_reader(&xml[..]);
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// let defaults: Vec<_> = reader
    ///     .attribute_defaults()
    ///     .map(|default| format!("{}={}", default.attribute(), default.value()))
    ///     .collect();
    /// assert_eq!(defaults, ["lang=en"]);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn attribute_defaults(
        &self,
    ) -> impl Iterator<Item = crate::model::AttributeDefaultDecl<'_>> {
        self.raw_attribute_defaults()
            .map(|decl| crate::model::AttributeDefaultDecl::from_raw(decl, self.interner()))
    }

    /// Calls `visit` with the name and the system identifier of each unparsed entity, in order.
    ///
    /// An unparsed entity is a DTD entity with an `NDATA` notation. The strings borrow the
    /// reader. See [`EventReader::for_each_unparsed_entity`] for an example.
    pub fn for_each_unparsed_entity<'s>(&'s self, visit: &mut dyn FnMut(&'s str, &'s str)) {
        for (name, system_id) in self.parser.unparsed_entities() {
            visit(name, system_id);
        }
    }

    /// Returns the next event, and reads from the source when it needs more bytes.
    ///
    /// The method returns `None` at the end of the input and after an error. An error ends the
    /// reading, so later calls read nothing more. [`Self::failure`] keeps the error.
    ///
    /// A text run that crosses an internal chunk boundary can arrive as several adjacent
    /// `Text` events. This split keeps memory use bounded. To get the whole text, join adjacent
    /// `Text` events. In contrast,
    /// [`StringEventReader`](crate::stream::adapters::StringEventReader) has the whole document
    /// and gives each text run as one `Text` event.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let mut reader = IoEventReader::from_reader(&b"<list><item/><item/></list>"[..]);
    /// let mut items = 0;
    /// while let Some(event) = reader.next_event() {
    ///     if let EventKind::StartElement { name, .. } = event?.kind() {
    ///         items += usize::from(name.local == "item");
    ///     }
    /// }
    /// assert_eq!(items, 2);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns `Some(Err(_))` for malformed XML, a resource request that nobody answers,
    /// incomplete input, or a failure to read or decode the source bytes.
    pub fn next_event(&mut self) -> Option<Result<crate::model::XmlEvent<'_, 'static>>> {
        self.next_model_event(None)
    }

    fn next_model_event(
        &mut self,
        on_resource: Option<&mut ResourceHandler<'_>>,
    ) -> Option<Result<crate::model::XmlEvent<'_, 'static>>> {
        if self.done {
            return None;
        }
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Compaction is also performed before refills; omitting this redundant reclamation or using the owned parser path preserves the same events, positions, and failures.")]
        self.compact();
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Compaction is also performed before refills; omitting this redundant reclamation or using the owned parser path preserves the same events, positions, and failures.")]
        self.parser.can_lend_next(self.decoder.text(), self.eof) {
            return match self
                .parser
                .next_lending_event(self.decoder.text(), self.eof)
            {
                Ok(Some(XmlEvent::StartDocument { declaration })) => {
                    let event = &*self
                        .start_document
                        .insert(XmlEvent::StartDocument { declaration });
                    Some(Ok(crate::model::XmlEvent::borrow_start_document(
                        event,
                        self.parser.interner(),
                        self.parser.event_origin(),
                        self.parser.emits_writer_safe_events(),
                        self.parser.options(),
                    )))
                }
                Ok(Some(event)) => Some(Ok(crate::model::XmlEvent::from_lending_parsed(
                    event,
                    self.parser.interner(),
                    self.parser.event_origin(),
                    self.parser.emits_writer_safe_events(),
                ))),
                Err(error) => {
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The inner done check is dominated by next_model_event's outer check for every production caller. When the lending parser returns None it is already in its fused Done phase; an extra pull without setting the wrapper flag returns the same None without I/O.")]
                    self.done =
                    // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "The inner done check is dominated by next_model_event's outer check for every production caller. When the lending parser returns None it is already in its fused Done phase; an extra pull without setting the wrapper flag returns the same None without I/O.")]
                    true;
                    self.failure = Some(error.clone());
                    Some(Err(error))
                }
                Ok(None) => {
                    self.done = true;
                    None
                }
            };
        }
        self.next_event_impl(on_resource).map(|event| {
            event.map(|event| {
                if
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "borrow_start_document matches from_parsed on every observable XmlEvent method for non-StartDocument events because reader_options and input_hint only expose metadata for StartDocument, and self.start_document is overwritten before any later event is borrowed.")]
                matches!(event, XmlEvent::StartDocument { .. }) {
                    let event = &*self.start_document.insert(event);
                    crate::model::XmlEvent::borrow_start_document(
                        event,
                        self.parser.interner(),
                        self.parser.event_origin(),
                        self.parser.emits_writer_safe_events(),
                        self.parser.options(),
                    )
                } else {
                    crate::model::XmlEvent::from_parsed(
                        event,
                        self.interner(),
                        self.parser.event_origin(),
                        self.parser.emits_writer_safe_events(),
                    )
                }
            })
        })
    }

    #[cfg(any(test, feature = "internal-bench"))]
    pub(crate) fn next_raw_event(&mut self) -> Option<Result<XmlEvent<'static>>> {
        self.next_event_impl(None)
    }

    fn next_event_impl(
        &mut self,
        mut on_resource: Option<&mut ResourceHandler<'_>>,
    ) -> Option<Result<XmlEvent<'static>>> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The inner done check is dominated by next_model_event's outer check for every production caller. When the lending parser returns None it is already in its fused Done phase; an extra pull without setting the wrapper flag returns the same None without I/O.")]
        self.done {
            return None;
        }
        loop {
            match self.parser.next_owned_event(self.decoder.text(), self.eof) {
                PushReaderStep::Event(ev) => {
                    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Compaction is also performed before refills; omitting this redundant reclamation or using the owned parser path preserves the same events, positions, and failures.")]
                    self.compact();
                    return Some(Ok(ev));
                }
                PushReaderStep::Error(e) => return Some(Err(self.fail(e))),
                PushReaderStep::Eof => {
                    self.done = true;
                    return None;
                }
                PushReaderStep::NeedResource(request) => {
                    if let Some(handler) = &mut on_resource {
                        if let Err(error) = handler(request) {
                            return Some(Err(self.fail(error)));
                        }
                    } else {
                        return Some(Err(self.fail(resource_requests_unsupported())));
                    }
                }
                PushReaderStep::NeedMore => {
                    debug_assert!(!self.eof, "complete input never suspends for more input");
                    if let Some(e) = self.deferred.take() {
                        return Some(Err(self.fail(e)));
                    }
                    if let Err(e) = self.refill() {
                        return Some(Err(self.fail(e)));
                    }
                }
            }
        }
    }

    fn fail(&mut self, error: Error) -> Error {
        self.done = true;
        self.failure = Some(error.clone());
        error
    }

    /// Drop the consumed prefix once it grows past the threshold so peak memory stays bounded.
    ///
    /// Between refills, compact only when little text remains to move. A large refill compacts
    /// before it appends instead, so the text of an earlier large refill is not moved repeatedly.
    fn compact(&mut self) {
        let consumed = self.parser.consumed();
        if consumed >= COMPACT_THRESHOLD
            && self.decoder.text().len().saturating_sub(consumed) <= READ_CHUNK
        {
            self.drop_consumed(consumed);
        }
    }

    fn drop_consumed(&mut self, consumed: usize) {
        self.parser.release_consumed(self.decoder.text(), consumed);
        self.decoder
            .drain_consumed(consumed, self.parser.line_base());
    }

    /// Read the next chunk of bytes from the underlying source into the decoder, or observe EOF
    /// and finish it.
    // #[gamma::skip(fn_value.ok, tag = "timeout", reason = "Refill must read bytes or mark EOF before its caller retries parsing.")]
    fn refill(&mut self) -> Result<()> {
        let n = loop {
            match self.source.read(&mut self.scratch) {
                Ok(n) => break n,
                // #[gamma::skip(match_guard.always_true, tag = "timeout", reason = "Retrying every error loops indefinitely on a persistent read failure.")]
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => {
                    // #[gamma::skip(result.err_to_ok, tag = "timeout", reason = "Returning success without consuming input makes the caller retry a failed read.")]
                    return Err(Error::io(self.decoder.position(), &error).with_source(error));
                }
            }
        };
        // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Without the EOF flag, the reader can keep requesting bytes from an exhausted source.")]
        if n == 0 {
            // #[gamma::skip(literal.bool_flip, stmt.delete_assign, tag = "timeout", reason = "Without the EOF flag, the reader can keep requesting bytes from an exhausted source.")]
            self.eof = true;
            return self.decoder.finish();
        }
        if n < READ_CHUNK {
            return self.decoder.push_bytes(&self.scratch[..n]);
        }
        let consumed = self.parser.consumed();
        if
        // #[gamma::skip(cond.always_true, relational.ge_to_le, tag = "equivalent", reason = "Compacting a consumed prefix at another refill threshold preserves absolute parser/decoder positions. The remaining mutations only resize the reusable read scratch, capped at IO_READ_SIZE, or change initialization of bytes overwritten by the next read before use.")]
        consumed >= COMPACT_THRESHOLD {
            self.drop_consumed(consumed);
        }
        self.decoder
            .push_bytes_deferring(&self.scratch[..n], &mut self.deferred, |text| {
                self.parser.check_chars(text, false)
            })?;
        if
        // #[gamma::skip(cond.always_true, logical.and_remove_left, logical.and_remove_right, logical.and_to_or, tag = "equivalent", reason = "Compacting a consumed prefix at another refill threshold preserves absolute parser/decoder positions. The remaining mutations only resize the reusable read scratch, capped at IO_READ_SIZE, or change initialization of bytes overwritten by the next read before use.")]
        n == self.scratch.len() &&
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "Compacting a consumed prefix at another refill threshold preserves absolute parser/decoder positions. The remaining mutations only resize the reusable read scratch, capped at IO_READ_SIZE, or change initialization of bytes overwritten by the next read before use.")]
        n < IO_READ_SIZE
        {
            self.scratch.resize(
                n.saturating_mul(2).min(
                    // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Compacting a consumed prefix at another refill threshold preserves absolute parser/decoder positions. The remaining mutations only resize the reusable read scratch, capped at IO_READ_SIZE, or change initialization of bytes overwritten by the next read before use.")]
                    IO_READ_SIZE,
                ),
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Compacting a consumed prefix at another refill threshold preserves absolute parser/decoder positions. The remaining mutations only resize the reusable read scratch, capped at IO_READ_SIZE, or change initialization of bytes overwritten by the next read before use.")]
                u8::MIN,
            );
        }
        Ok(())
    }
}

impl IoEventReader<BufReader<File>> {
    /// Opens a file and creates a reader with the default configuration over it.
    ///
    /// This method only opens the file. The reader reads, decodes, and parses the file during
    /// calls to [`next_event`](Self::next_event). The reader stores the absolute `file:` URI of
    /// the file as its source URI. Thus a relative system identifier in the file resolves
    /// against the folder of the file.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use exemel::model::EventKind;
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let mut events = IoEventReader::from_file("document.xml")?;
    /// while let Some(event) = events.next_event() {
    ///     if let EventKind::StartElement { name, .. } = event?.kind() {
    ///         println!("{}", name.local);
    ///     }
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Io`](crate::ErrorCategory::Io) error if the file does not open or if the
    /// path has no absolute form. Read and parse errors come later from
    /// [`next_event`](Self::next_event).
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self> {
        Self::from_file_with_options(path, &ReaderOptions::default())
    }

    /// Opens a file and creates a reader with the given configuration over it.
    ///
    /// The reader copies `options`. In all other ways, this method works like
    /// [`Self::from_file`].
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::IoEventReader;
    ///
    /// let options = ReaderOptions::hardened();
    /// let mut reader = IoEventReader::from_file_with_options("upload.xml", &options)?;
    /// while let Some(event) = reader.next_event() {
    ///     event?;
    /// }
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Io`](crate::ErrorCategory::Io) error if the file does not open or if the
    /// path has no absolute form. Read and parse errors come later from
    /// [`next_event`](Self::next_event).
    pub fn from_file_with_options(path: impl AsRef<Path>, options: &ReaderOptions) -> Result<Self> {
        from_file_with_options_and_opener(path.as_ref(), options, |path| File::open(path))
    }
}

fn from_file_with_options_and_opener<R: Read>(
    path: &Path,
    options: &ReaderOptions,
    open: impl FnOnce(&Path) -> io::Result<R>,
) -> Result<IoEventReader<BufReader<R>>> {
    let uri = crate::uri::file_uri(path)?;
    let reader = open(path)
        // Matching the smallest refill size bypasses the intermediate buffer on empty-buffer reads.
        .map(|file| BufReader::with_capacity(READ_CHUNK, file))
        .map_err(|error| Error::io(Position::START, &error).with_source(error))?;
    Ok(IoEventReader::from_reader_with_options(reader, options).with_base_uri(uri))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use alloc::format;
    use alloc::string::{String, ToString as _};
    use core::error::Error as _;
    use std::fs;

    #[test]
    fn dec10_file_opening_propagates_an_invalid_absolute_path() {
        let mut called = false;
        let error =
            from_file_with_options_and_opener(Path::new(""), &ReaderOptions::default(), |_| {
                called = true;
                Ok(io::Cursor::new(&b"<r/>"[..]))
            })
            .expect_err("an empty file path has no absolute form");
        assert!(error.is_io_error());
        assert!(
            !called,
            "invalid paths must fail before invoking the opener"
        );
    }

    #[test]
    fn file_opener_errors_map_to_io_error_with_source_and_kind() {
        let path = Path::new("injected-missing.xml");
        let error =
            from_file_with_options_and_opener(path, &ReaderOptions::default(), |requested| {
                assert_eq!(requested, path);
                Err::<io::Cursor<&[u8]>, _>(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected open failure",
                ))
            })
            .expect_err("injected open error must fail");
        assert!(error.is_io_error());
        assert_eq!(error.position(), Position::START);
        let source = error
            .source()
            .and_then(|source| source.downcast_ref::<io::Error>())
            .expect("io error must retain std::io::Error source");
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        assert!(source.to_string().contains("injected open failure"));

        let mut reader =
            from_file_with_options_and_opener(path, &ReaderOptions::default(), |requested| {
                assert_eq!(requested, path);
                Ok(io::Cursor::new(&b"<root/>"[..]))
            })
            .expect("injected open success must construct reader");
        assert!(
            reader
                .base_uri()
                .is_some_and(|uri| uri.ends_with("/injected-missing.xml"))
        );
        reader.next_event().unwrap().unwrap();
    }

    #[test]
    fn interrupted_campaign_both_pull_paths_latch_completion_and_report_errors_once() {
        for raw in [false, true] {
            for input in ["<r/>", "<r a='one' a='two'/>", "<r>"] {
                let mut reader = IoEventReader::from_reader(input.as_bytes());
                let mut failures = 0;
                for _ in 0..20 {
                    let result = if raw {
                        reader.next_raw_event().map(|event| event.map(|_| ()))
                    } else {
                        reader.next_event().map(|event| event.map(|_| ()))
                    };
                    match result {
                        Some(Ok(())) => {}
                        Some(Err(_)) => failures += 1,
                        None => break,
                    }
                }
                assert_eq!(failures, usize::from(input != "<r/>"));
                assert!(reader.done);
                assert_eq!(reader.failure().is_some(), failures > 0);
                assert!(reader.next_event().is_none());
                assert!(reader.next_raw_event().is_none());
            }
        }
    }

    #[test]
    fn interrupted_campaign_later_refills_still_reject_a_cdata_terminator_in_text() {
        let xml = format!("<r>{}]]></r>", "x".repeat(READ_CHUNK * 2));
        let mut reader = IoEventReader::from_reader(xml.as_bytes());
        let error = loop {
            match reader
                .next_event()
                .expect("a CDATA terminator is forbidden in ordinary text")
            {
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(error.category(), crate::ErrorCategory::InvalidInput);
        assert!(reader.next_event().is_none());
    }

    #[test]
    fn file_refills_bypass_the_redundant_buffer_without_changing_pull_size() {
        use std::io::Write as _;

        let directory = crate::scratch_dir::ScratchDir::new();
        let path = directory.path().join("input.xml");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(format!("<r>{}</r>", "x".repeat(READ_CHUNK * 3)).as_bytes())
            .unwrap();
        drop(file);
        let mut reader = IoEventReader::from_file(&path).unwrap();
        reader.refill().unwrap();
        assert_eq!(reader.decoder.text().len(), READ_CHUNK);
        assert_eq!(reader.source.buffer(), b"");
        let mut text = String::new();
        while let Some(event) = reader.next_event() {
            if let crate::model::EventKind::Text(value) = event.unwrap().kind() {
                text.push_str(value);
            }
        }
        assert_eq!(text, "x".repeat(READ_CHUNK * 3));
    }

    #[test]
    fn refill_size_doubles_after_full_reads_up_to_the_io_read_size() {
        struct Spaces {
            requests: Vec<usize>,
            limit: usize,
        }
        impl Read for Spaces {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.requests.push(buf.len());
                let n = buf.len().min(self.limit);
                buf[..n].fill(b' ');
                Ok(n)
            }
        }
        let full = Spaces {
            requests: Vec::new(),
            limit: usize::MAX,
        };
        let mut reader = IoEventReader::from_reader(full);
        for _ in 0..7 {
            reader.refill().unwrap();
        }
        let k = READ_CHUNK;
        assert_eq!(
            reader.source.requests,
            [
                k,
                2 * k,
                4 * k,
                8 * k,
                IO_READ_SIZE,
                IO_READ_SIZE,
                IO_READ_SIZE
            ]
        );

        let short = Spaces {
            requests: Vec::new(),
            limit: READ_CHUNK - 1,
        };
        let mut reader = IoEventReader::from_reader(short);
        for _ in 0..3 {
            reader.refill().unwrap();
        }
        assert_eq!(reader.source.requests, [READ_CHUNK; 3]);
    }

    #[test]
    fn errors_in_a_large_read_follow_the_events_before_their_slice() {
        let mut xml = format!("<r>{}<a/>{}", "x".repeat(30_000), "y".repeat(10_000));
        let invalid = xml.len();
        xml.push_str("?</r>");
        for (byte, encoding) in [(0xFF, true), (0, false)] {
            let mut bytes = xml.clone().into_bytes();
            bytes[invalid] = byte;
            let mut reader = IoEventReader::from_reader(io::Cursor::new(bytes));
            let mut starts = 0;
            let error = loop {
                match reader.next_event().expect("the invalid byte must fail") {
                    Ok(event) => {
                        if matches!(event.kind(), crate::model::EventKind::StartElement { .. }) {
                            starts += 1;
                        }
                    }
                    Err(error) => break error,
                }
            };
            assert_eq!(starts, 2);
            assert_eq!(error.is_invalid_encoding(), encoding);
            assert_eq!(error.position().byte_offset, invalid);
            assert!(reader.next_event().is_none());
        }
    }

    #[test]
    fn an_early_xml_error_precedes_invalid_encoding_in_a_later_refill() {
        let mut bytes = b"<r><wrong></r>".to_vec();
        bytes.resize(READ_CHUNK, b' ');
        bytes.push(0xFF);
        let mut reader = IoEventReader::from_reader(io::Cursor::new(bytes));
        let mut failure = None;
        loop {
            match reader.next_event() {
                Some(Err(error)) => {
                    failure = Some(error);
                    break;
                }
                Some(Ok(_)) => {}
                None => break,
            }
        }
        let error = failure.expect("mismatched tags must fail");
        assert!(!error.is_invalid_encoding());
        assert!(error.position().byte_offset < READ_CHUNK);
        assert!(reader.next_event().is_none());
    }

    #[test]
    fn name_capacity_error_reaches_the_io_reader() {
        let mut reader = IoEventReader::from_reader(io::Cursor::new(b"<new/>"));
        let bytes = reader.interner().stored_bytes();
        reader.parser.set_name_capacity_limits(usize::MAX, bytes);
        assert!(matches!(
            reader.next_raw_event(),
            Some(Ok(XmlEvent::StartDocument { .. }))
        ));
        let error = reader.next_raw_event().unwrap().unwrap_err();
        assert!(error.is_capacity_exceeded());
        assert_eq!(reader.interner().stored_bytes(), bytes);
        assert!(reader.next_raw_event().is_none());
    }

    #[test]
    fn read_reader_compacts_after_threshold() {
        let mut xml = String::from("<r>");
        while xml.len() <= COMPACT_THRESHOLD + IO_READ_SIZE {
            xml.push_str("<i>text</i>");
        }
        xml.push_str("</r>");

        let mut r = IoEventReader::from_reader(io::Cursor::new(xml.into_bytes()));
        let mut compacted = false;
        while let Some(ev) = r.next_raw_event() {
            ev.unwrap();
            if r.parser.base_offset() > 0 {
                compacted = true;
                break;
            }
        }
        assert!(compacted);
    }

    #[test]
    fn read_reader_does_not_compact_before_threshold() {
        let mut r = IoEventReader::from_reader(io::Cursor::new(b"<r><c/></r>".to_vec()));

        let _ = r.next_raw_event().expect("start document").unwrap();
        let _ = r.next_raw_event().expect("root start").unwrap();

        assert_eq!(r.parser.base_offset(), 0);
        assert!(r.parser.consumed() < COMPACT_THRESHOLD);
    }

    #[test]
    fn compaction_starts_at_the_exact_threshold() {
        // `compact` triggers at `>= COMPACT_THRESHOLD`, so pin the boundary itself rather than
        // relying on a document large enough to cross it incidentally.
        let mut r = IoEventReader::from_reader(io::Cursor::new(Vec::new()));
        let bytes = vec![b'x'; COMPACT_THRESHOLD];
        r.decoder
            .push_bytes(&bytes)
            .expect("ASCII test bytes decode");
        r.parser.set_position_in_buffer(COMPACT_THRESHOLD);

        r.compact();

        assert_eq!(r.parser.position_in_buffer(), 0);
        assert_eq!(r.parser.base_offset(), COMPACT_THRESHOLD);
    }

    #[test]
    fn compaction_does_not_start_one_byte_below_the_threshold() {
        let mut r = IoEventReader::from_reader(io::Cursor::new(Vec::new()));
        let bytes = vec![b'x'; COMPACT_THRESHOLD];
        r.decoder
            .push_bytes(&bytes)
            .expect("ASCII test bytes decode");
        r.parser.set_position_in_buffer(COMPACT_THRESHOLD - 1);

        r.compact();

        assert_eq!(r.parser.position_in_buffer(), COMPACT_THRESHOLD - 1);
        assert_eq!(r.parser.base_offset(), 0);
    }

    #[test]
    fn compaction_between_refills_waits_until_little_text_remains() {
        let mut r = IoEventReader::from_reader(io::Cursor::new(Vec::new()));
        let len = COMPACT_THRESHOLD * 4;
        r.decoder
            .push_bytes(&vec![b'x'; len])
            .expect("ASCII test bytes decode");
        r.parser.set_position_in_buffer(len - READ_CHUNK - 1);

        r.compact();
        assert_eq!(r.parser.base_offset(), 0);

        r.parser.set_position_in_buffer(len - READ_CHUNK);
        r.compact();
        assert_eq!(r.parser.position_in_buffer(), 0);
        assert_eq!(r.parser.base_offset(), len - READ_CHUNK);
    }

    #[test]
    fn only_a_large_refill_compacts_before_appending() {
        let len = COMPACT_THRESHOLD * 4;
        let mut r = IoEventReader::from_reader(io::Cursor::new(vec![b'x'; READ_CHUNK * 2 - 1]));
        r.scratch.truncate(READ_CHUNK - 1);
        r.decoder
            .push_bytes(&vec![b'x'; len])
            .expect("ASCII test bytes decode");
        r.parser.set_position_in_buffer(COMPACT_THRESHOLD);

        r.refill().expect("a small read decodes");
        assert_eq!(r.parser.base_offset(), 0);

        r.scratch.resize(READ_CHUNK, u8::MIN);
        r.refill().expect("a large read decodes");
        assert_eq!(r.parser.position_in_buffer(), 0);
        assert_eq!(r.parser.base_offset(), COMPACT_THRESHOLD);
        assert_eq!(
            r.decoder.text().len(),
            len - COMPACT_THRESHOLD + READ_CHUNK * 2 - 1
        );
    }

    #[test]
    fn read_reader_reports_an_unserviceable_resource_request() {
        let input = br#"<!DOCTYPE r SYSTEM "external.dtd"><r/>"#;
        let mut reader = IoEventReader::from_reader(io::Cursor::new(input.to_vec()));
        reader.parser = PushReader::with_resource_requests(&ReaderOptions::default());

        reader
            .next_raw_event()
            .expect("document start")
            .expect("start-document event must parse");
        let error = reader
            .next_raw_event()
            .expect("resource request must surface")
            .expect_err("read reader cannot service resource requests");

        assert!(error.is_well_formedness());
        assert!(
            error
                .context()
                .is_some_and(|context| context.contains("cannot supply one"))
        );
    }

    #[test]
    fn reader_support_read_reader_exposes_nonempty_unparsed_entities() {
        let input = br#"<!DOCTYPE r [
            <!NOTATION jpg SYSTEM "image/jpeg">
            <!ENTITY logo SYSTEM "logo.jpg" NDATA jpg>
        ]><r/>"#;
        let mut reader = IoEventReader::from_reader(io::Cursor::new(input.to_vec()));
        while let Some(event) = reader.next_raw_event() {
            event.unwrap();
        }
        let mut pairs = Vec::new();
        reader.for_each_unparsed_entity(&mut |name, system_id| pairs.push((name, system_id)));
        assert_eq!(pairs, [("logo", "logo.jpg")]);
    }

    fn push_item_flags<B: AsRef<[u8]>>(
        mut items: crate::reader::ReaderItems<'_, B>,
        flags: &mut Vec<bool>,
    ) {
        while let Some(item) = items.next_item() {
            let item = item.unwrap();
            assert!(
                matches!(item, crate::reader::ReaderItem::Event(_)),
                "the input requests no resources"
            );
            if let crate::reader::ReaderItem::Event(event) = item {
                flags.push(event.is_parser_checked());
            }
        }
    }

    // A document load combines these flags, so a document-level check cannot see one
    // wrong event when an earlier event already cleared the flag.
    #[test]
    fn every_reader_adapter_marks_each_event_with_the_parsers_writer_safety() {
        let cases = [
            ("<r a='1'>t<!--c--></r>", ReaderOptions::default(), true),
            (
                "<?xml version='1.1'?><r>&#x1;</r>",
                ReaderOptions::default(),
                false,
            ),
            (
                "<r><a/></r><c/>",
                ReaderOptions::default().with_recover(true),
                false,
            ),
            (
                "<a:b:c/>",
                ReaderOptions::default().with_namespaces(false),
                false,
            ),
        ];
        for (input, options, checked) in cases {
            let mut string_flags = Vec::new();
            let mut reader =
                crate::reader::StringEventReader::from_str_with_options(input, &options);
            while let Some(event) = reader.next_event() {
                string_flags.push(event.unwrap().is_parser_checked());
            }

            let mut io_flags = Vec::new();
            let mut reader = IoEventReader::from_reader_with_options(input.as_bytes(), &options);
            while let Some(event) = reader.next_event() {
                io_flags.push(event.unwrap().is_parser_checked());
            }

            let mut byte_flags = Vec::new();
            let mut reader = crate::reader::ByteReader::with_options(&options);
            push_item_flags(reader.push(input).unwrap(), &mut byte_flags);
            push_item_flags(reader.finish().unwrap(), &mut byte_flags);

            for (source, flags) in [
                ("string", &string_flags),
                ("io", &io_flags),
                ("byte", &byte_flags),
            ] {
                assert!(flags.len() > 2, "{input}: {source} reader");
                assert!(
                    flags.iter().all(|&flag| flag == checked),
                    "{input}: {source} reader gave {flags:?}"
                );
            }
        }
    }
}
