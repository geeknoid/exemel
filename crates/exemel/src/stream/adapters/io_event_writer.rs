use bytesbuf::mem::Memory;
use core::borrow::Borrow;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use super::blocking_writer_backend::BlockingWriterBackend;
use super::blocking_writer_core::io_error;
use crate::stream::{EventWriter, WriterOptions};
use crate::{Error, Result};
use crate::{Interner, XmlEvent};
use core::result;

/// A writer that writes events to a blocking [`std::io::Write`] destination.
///
/// Use this writer for a file, a socket, or another byte destination. It needs the `std`
/// feature. Create it with [`Self::new`] or [`Self::with_options`]. For a file, use
/// [`Self::create_file`] or [`Self::create_file_with_options`]. By default, the writer
/// expects one complete document. [`WriterOptions::with_fragments`] allows a balanced fragment
/// instead.
///
/// You can give the writer events in these ways:
///
/// - Push events one at a time with [`Self::push`] or [`Self::push_many`]. Each event must
///   carry expanded entity values, because the writer rejects an `EntityReference` event.
/// - Build elements with callbacks: [`Self::document`], [`Self::element`], and the `_with`
///   forms. The writer closes each element for you when its callback succeeds. See
///   [`ElementScope`](super::ElementScope).
/// - Mix the two ways. For example, push a comment and then call [`Self::element`].
///
/// The writer writes each full output chunk to the destination at once. It keeps the last
/// partial chunk until a later push fills it, or until [`Self::flush`] or [`Self::finish`].
/// Call `finish` at the end. It checks that the output is complete and flushes the
/// destination. Then [`Self::into_inner`] returns the destination. Dropping the writer does
/// not finish or flush the output, but the destructor of the destination still runs.
///
/// # Errors
///
/// The writer handles errors in these ways:
///
/// - An XML error, such as a mismatched end tag, is permanent. Every later call returns it.
/// - A destination error from a push or a flush is temporary. The writer keeps the bytes that
///   it did not write. Call [`Self::flush`] to try again, and do not push the same event again.
/// - An error or a panic in an element callback is permanent, even if it comes from the
///   destination.
///
/// # Examples
///
/// Recover from one destination failure after a partial write:
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::stream::{WriterOptions, adapters::{IoEventWriter, StringEventReader}};
/// use std::io::{self, Write};
///
/// #[derive(Debug, Default)]
/// struct Destination {
///     bytes: Vec<u8>,
///     failed: bool,
/// }
///
/// impl Write for Destination {
///     fn write(&mut self, input: &[u8]) -> io::Result<usize> {
///         if !self.bytes.is_empty() && !self.failed {
///             self.failed = true;
///             return Err(io::Error::other("temporary destination failure"));
///         }
///         let count = input.len().min(4);
///         self.bytes.extend_from_slice(&input[..count]);
///         Ok(count)
///     }
///
///     fn flush(&mut self) -> io::Result<()> {
///         Ok(())
///     }
/// }
///
/// let memory = GlobalPool::new();
/// let options = WriterOptions::new()
///     .with_write_declaration(false)
///     .with_output_chunk_size(core::num::NonZeroUsize::new(8).ok_or("the size is zero")?);
/// let mut writer = IoEventWriter::with_options(Destination::default(), options, &memory);
/// let mut reader = StringEventReader::from_str("<root>hello</root>");
/// let mut failures = 0;
/// while let Some(event) = reader.next_event() {
///     if writer.push(&event?).is_err() {
///         failures += 1;
///         writer.flush()?;
///     }
/// }
/// writer.finish()?;
/// let destination = writer.into_inner().map_err(|_| "the writer did not finish")?;
/// assert_eq!(failures, 1);
/// assert_eq!(destination.bytes, b"<root>hello</root>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Build a document with callbacks. Each callback closes its own element:
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::stream::adapters::IoEventWriter;
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut writer = IoEventWriter::new(Vec::new(), &memory);
/// writer.document(XmlName::new("contact"), |fields| {
///     fields.text_element(XmlName::new("name"), "Ren\u{e9} & Ana")
/// })?;
/// writer.finish()?;
/// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
/// assert!(String::from_utf8(output)?.contains(
///     "<contact><name>Ren\u{e9} &amp; Ana</name></contact>"
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
#[must_use = "push XML events and call finish to check and flush them"]
pub struct IoEventWriter<'m, W> {
    inner: BlockingWriterBackend<'m, W>,
}

impl<'m, W: Write> IoEventWriter<'m, W> {
    /// Writes an element named `name`, calls `body` to write its content, and closes it.
    ///
    /// The callback gets an [`ElementScope`](super::ElementScope), which can write only the
    /// content of this element. The writer borrows `name` for the call and does not copy it.
    /// This method writes no `StartDocument` or `EndDocument` event, and it does not flush the
    /// last partial chunk. Use it for a fragment, or inside a document that you push yourself.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// writer.element(XmlName::new("list"), |list| {
    ///     for value in ["pen", "ink"] {
    ///         list.text_element(XmlName::new("item"), value)?;
    ///     }
    ///     Ok(())
    /// })?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, b"<list><item>pen</item><item>ink</item></list>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// An error in the callback stops the writer for good:
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    /// use exemel::{Error, Position};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// let result = writer.element(XmlName::new("list"), |_| {
    ///     Err(Error::invalid_state(Position::START).with_context("no items"))
    /// });
    /// assert!(result.is_err());
    /// assert!(writer.finish().is_err());
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of the callback, an XML error, or a destination error. Each of these
    /// errors stops the writer for good, unlike a destination error from [`Self::push`]. Do
    /// not call the callback again. Some output can remain in the destination. If the callback
    /// panics, the writer cancels and does not write the end tag.
    pub fn element(
        &mut self,
        name: crate::model::XmlName<'_>,
        body: impl FnOnce(&mut super::ElementScope<'_, 'm, W>) -> crate::Result<()>,
    ) -> crate::Result<()> {
        super::element_scope::named_element(self, name, body)
    }

    /// Writes the start tag `start`, calls `body` to write its content, and closes the element.
    ///
    /// Use this method instead of [`Self::element`] when the start tag needs attributes or
    /// namespace declarations. Build `start` with [`XmlEvent::start_element`] and its `with_`
    /// methods.
    ///
    /// [`XmlEvent::start_element`]: crate::model::XmlEvent::start_element
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{Attribute, XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// let attributes = [Attribute { name: XmlName::new("lang"), value: "en" }];
    /// let start = XmlEvent::start_element(XmlName::new("p")).with_attributes(&attributes)?;
    /// writer.element_with(&start, |p| p.text("Hello"))?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, br#"<p lang="en">Hello</p>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error if `start` is not
    /// a start tag. Returns the error of the callback, an XML error, or a destination error.
    /// Each of these errors stops the writer for good. Some output can remain in the
    /// destination.
    pub fn element_with(
        &mut self,
        start: &crate::model::XmlEvent<'_, '_>,
        body: impl FnOnce(&mut super::ElementScope<'_, 'm, W>) -> crate::Result<()>,
    ) -> crate::Result<()> {
        super::element_scope::element(self, start, body)
    }

    /// Writes a whole document with the root element `root`, and calls `body` for its content.
    ///
    /// The method writes the `StartDocument` event, the root element, and the `EndDocument`
    /// event. The writer configuration controls the XML declaration. Call [`Self::finish`]
    /// after this method to write the last partial chunk.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = IoEventWriter::new(Vec::new(), &memory);
    /// writer.document(XmlName::new("note"), |note| {
    ///     note.comment(" draft ")?;
    ///     note.text("Hi")
    /// })?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, br#"<?xml version="1.0"?><note><!-- draft -->Hi</note>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if a document is not allowed at this point, for example after another
    /// document. Returns the error of the callback, an XML error, or a destination error. Each
    /// of these errors, and a panic in the callback, stops the writer for good.
    pub fn document(
        &mut self,
        root: crate::model::XmlName<'_>,
        body: impl FnOnce(&mut super::ElementScope<'_, 'm, W>) -> crate::Result<()>,
    ) -> crate::Result<()> {
        super::element_scope::named_document(self, root, body)
    }

    /// Writes a whole document with the root start tag `root`, and calls `body` for its content.
    ///
    /// Use this method instead of [`Self::document`] when the root element needs attributes or
    /// namespace declarations.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{NamespaceBinding, XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_write_declaration(false);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// let books = Some("urn:books");
    /// let bindings = [NamespaceBinding { prefix: None, uri: "urn:books" }];
    /// let shelf = XmlName { local: "shelf", namespace: books, prefix: None };
    /// let root = XmlEvent::start_element(shelf).with_namespaces(&bindings)?;
    /// writer.document_with(&root, |shelf| {
    ///     shelf.text_element(XmlName { local: "book", namespace: books, prefix: None }, "Dune")
    /// })?;
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, br#"<shelf xmlns="urn:books"><book>Dune</book></shelf>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`InvalidState`](crate::ErrorCategory::InvalidState) error if `root` is not
    /// a start tag. Returns an error if a document is not allowed at this point. Returns the
    /// error of the callback, an XML error, or a destination error. Each of these errors stops
    /// the writer for good.
    pub fn document_with(
        &mut self,
        root: &crate::model::XmlEvent<'_, '_>,
        body: impl FnOnce(&mut super::ElementScope<'_, 'm, W>) -> crate::Result<()>,
    ) -> crate::Result<()> {
        super::element_scope::document(self, root, body)
    }

    /// Creates a writer with the default configuration, which writes UTF-8 to `out`.
    ///
    /// The writer takes its buffers from `memory`. To keep ownership of the destination, pass
    /// `&mut out`, because `&mut W` also implements [`Write`].
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut output = Vec::new();
    /// let mut writer = IoEventWriter::new(&mut output, &memory);
    /// let name = XmlName::new("note");
    /// writer.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
    /// writer.push(&XmlEvent::start_element(name))?;
    /// writer.push(&XmlEvent::end_element(name))?;
    /// writer.push(&XmlEvent::new(EventKind::EndDocument))?;
    /// writer.finish()?;
    /// drop(writer);
    /// assert_eq!(output, br#"<?xml version="1.0"?><note></note>"#);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn new(out: W, memory: &'m (dyn Memory + Sync)) -> Self {
        Self::with_options(out, WriterOptions::default(), memory)
    }

    /// Creates a writer with the given configuration, which writes to `out`.
    ///
    /// The writer takes ownership of `options`, and it writes the configured encoding and
    /// byte-order mark. It never holds the whole document in memory, and it does not flush when
    /// you drop it. An error can leave partial output in the destination. To keep ownership of
    /// the destination, pass `&mut out`.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_indent(Some("  ".to_owned()));
    /// let mut output = Vec::new();
    /// let mut writer = IoEventWriter::with_options(&mut output, options, &memory);
    /// writer.document(XmlName::new("r"), |r| r.element(XmlName::new("child"), |_| Ok(())))?;
    /// writer.finish()?;
    /// drop(writer);
    /// assert!(output.ends_with(b"<r>\n  <child></child>\n</r>"));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_options(out: W, options: WriterOptions, memory: &'m (dyn Memory + Sync)) -> Self {
        Self {
            inner: BlockingWriterBackend::from_session(
                EventWriter::with_options(options, memory).core,
                out,
            ),
        }
    }

    /// Returns the permanent XML failure, or else the last destination error that no flush
    /// cleared.
    ///
    /// A successful [`Self::flush`] clears a destination error, but never an XML failure.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = IoEventWriter::new(Vec::new(), &memory);
    /// assert!(writer.failure().is_none());
    /// let error = writer.push(&XmlEvent::end_element(XmlName::new("a"))).err();
    /// assert!(error.is_some());
    /// assert_eq!(writer.failure(), error.as_ref());
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.inner.failure()
    }

    pub(crate) fn push_raw(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        self.inner.push_raw(event, names)
    }

    /// Writes one event, and writes each full output chunk to the destination.
    ///
    /// The writer keeps a partial chunk until another push fills it, or until
    /// [`flush`](Self::flush) or [`finish`](Self::finish).
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlEvent;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut output = Vec::new();
    /// let mut writer = IoEventWriter::with_options(&mut output, options, &memory);
    /// writer.push(&XmlEvent::text("fish & chips"))?;
    /// writer.finish()?;
    /// drop(writer);
    /// assert_eq!(output, b"fish &amp; chips");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an XML error, such as an end tag that does not match. An XML error is
    /// permanent. Returns a destination error if a write fails. After a destination error,
    /// call [`Self::flush`] to try again, and do not push the same event again.
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        self.inner.push(event)
    }

    /// Writes each event from `events`, in order.
    ///
    /// The method accepts owned events or references, and it does not collect them first.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut output = Vec::new();
    /// let mut writer = IoEventWriter::with_options(&mut output, options, &memory);
    /// let b = XmlName::new("b");
    /// let events = [XmlEvent::text("Total: "), XmlEvent::start_element(b)];
    /// writer.push_many(&events)?;
    /// writer.push_many([XmlEvent::text("12"), XmlEvent::end_element(b)])?;
    /// writer.finish()?;
    /// drop(writer);
    /// assert_eq!(output, b"Total: <b>12</b>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error that [`Self::push`] returns. The method stops at that event and
    /// reads no more events.
    pub fn push_many<'e, I, E>(&mut self, events: I) -> Result<()>
    where
        I: IntoIterator<Item = E>,
        E: Borrow<crate::model::XmlEvent<'e, 'e>>,
    {
        self.inner.push_many(events)
    }

    /// Writes all the bytes that the writer still holds, and flushes the destination.
    ///
    /// The writer never writes the same byte twice, even after an earlier error. It retries a
    /// write that fails with [`ErrorKind::Interrupted`](std::io::ErrorKind::Interrupted). This
    /// method does not check that the document is complete.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_write_declaration(false);
    /// let mut output = Vec::new();
    /// let mut writer = IoEventWriter::with_options(&mut output, options, &memory);
    /// writer.push(&XmlEvent::new(exemel::model::EventKind::StartDocument { declaration: None }))?;
    /// writer.push(&XmlEvent::start_element(XmlName::new("log")))?;
    /// writer.flush()?;
    /// drop(writer);
    /// assert_eq!(output, b"<log>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the permanent XML error if one exists. Returns a destination error if a write or
    /// the flush fails. Call this method again to try again.
    pub fn flush(&mut self) -> Result<()> {
        self.inner.flush()
    }

    /// Finishes the XML output and flushes all remaining bytes.
    ///
    /// Checks that the output is complete, writes any buffered bytes, and flushes the destination.
    /// The method borrows the writer, so you keep it after an error. After a destination error,
    /// call `finish` again. After a success, another call does nothing. With fragments, the
    /// method checks only that every element is closed.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
    /// writer.push(&XmlEvent::start_element(XmlName::new("open")))?;
    /// let error = writer.finish().err();
    /// assert!(error.is_some());
    /// assert!(writer.into_inner().is_err());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if an element is still open, or if a document has no `EndDocument`
    /// event. Returns an earlier XML error. These errors are permanent, and the method does
    /// not flush. Returns a destination error if a write or the flush fails. You can try again
    /// after a destination error, and the destination and the pending bytes stay safe.
    pub fn finish(&mut self) -> Result<()> {
        self.inner.finish()
    }

    /// Returns the destination, but only after [`Self::finish`] succeeded.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = IoEventWriter::new(Vec::new(), &memory);
    /// writer.document(XmlName::new("a"), |_| Ok(()))?;
    /// let Err(mut writer) = writer.into_inner() else {
    ///     return Err("finish was not called".into());
    /// };
    /// writer.finish()?;
    /// let output = writer.into_inner().map_err(|_| "the writer did not finish")?;
    /// assert_eq!(output, br#"<?xml version="1.0"?><a></a>"#);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the writer unchanged if `finish` did not run or did not succeed.
    #[expect(
        clippy::result_large_err,
        reason = "return ownership for retry without allocating"
    )]
    pub fn into_inner(self) -> result::Result<W, Self> {
        if self.inner.is_finished() {
            Ok(self.inner.into_output())
        } else {
            Err(self)
        }
    }

    /// Returns the destination after successful finalization, or a reportable recovery error.
    ///
    /// Unlike [`Self::into_inner`], the error implements [`std::error::Error`].
    /// It keeps the writer and all pending bytes. Recover it with
    /// [`IoEventWriterIntoInnerError::into_writer`](super::IoEventWriterIntoInnerError::into_writer).
    /// This method does not finish or flush the writer.
    ///
    /// # Errors
    ///
    /// Returns the current failure if finalization failed, or an unfinished-writer error if
    /// finalization did not run. The error retains the writer unchanged.
    #[expect(
        clippy::result_large_err,
        reason = "retains writer ownership without allocating"
    )]
    pub fn into_inner_reportable(
        self,
    ) -> result::Result<W, super::IoEventWriterIntoInnerError<'m, W>> {
        self.into_inner().map_err(|writer| {
            let error = writer.failure().cloned().unwrap_or_else(|| {
                Error::well_formedness(crate::Position::START)
                    .with_context("XML writer did not finish")
            });
            super::IoEventWriterIntoInnerError::new(writer, error)
        })
    }
}

impl<W: Write> super::scoped_output::ScopedOutput for IoEventWriter<'_, W> {
    fn begin_scope<'n>(
        &mut self,
        name: crate::model::XmlName<'n>,
        attributes: crate::model::Attributes<'n>,
        namespaces: crate::model::Namespaces<'n>,
    ) -> crate::Result<crate::writer::scoped_element::ScopedElement<'n>> {
        self.inner.begin_scope(name, attributes, namespaces)
    }
    fn end_scope(
        &mut self,
        element: crate::writer::scoped_element::ScopedElement<'_>,
    ) -> crate::Result<()> {
        self.inner.end_scope(element)
    }
    fn start_scope_document(&mut self) -> crate::Result<()> {
        self.inner.start_scope_document()
    }
    fn end_scope_document(&mut self) -> crate::Result<()> {
        self.inner.end_scope_document()
    }
    fn text(&mut self, text: &str) -> crate::Result<()> {
        super::element_scope::content(self, |writer| writer.inner.scope_text(text))
    }
    fn text_element(&mut self, name: crate::model::XmlName<'_>, text: &str) -> crate::Result<()> {
        super::element_scope::content(self, |writer| writer.inner.scope_text_element(name, text))
    }
    fn cdata(&mut self, text: &str) -> crate::Result<()> {
        super::element_scope::content(self, |writer| writer.inner.scope_cdata(text))
    }
    fn comment(&mut self, text: &str) -> crate::Result<()> {
        super::element_scope::content(self, |writer| writer.inner.scope_comment(text))
    }
    fn processing_instruction(&mut self, target: &str, data: &str) -> crate::Result<()> {
        super::element_scope::content(self, |writer| writer.inner.scope_pi(target, data))
    }

    fn scope_failure(&mut self, error: Error) -> Error {
        self.inner.scope_failure(error)
    }

    fn abort_scope(&mut self) {
        self.inner.abort_scope();
    }
}

impl<'m> IoEventWriter<'m, File> {
    /// Creates or truncates the file at `path` and returns a writer over it.
    ///
    /// Uses the default writer configuration.
    /// The replacement is not atomic. An error, or a drop before [`Self::finish`], can leave a
    /// partial file.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = IoEventWriter::create_file("note.xml", &memory)?;
    /// writer.document(XmlName::new("note"), |note| note.text("Hi"))?;
    /// writer.finish()?;
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Io`](crate::ErrorCategory::Io) error if the file cannot be created. The
    /// error keeps the [`std::io::ErrorKind`] and returns the [`std::io::Error`] from
    /// `source()`.
    pub fn create_file(path: impl AsRef<Path>, memory: &'m (dyn Memory + Sync)) -> Result<Self> {
        Self::create_file_with_options(path, WriterOptions::default(), memory)
    }

    /// Creates or truncates the file at `path` with custom writer options.
    ///
    /// Returns a writer configured with `options`.
    /// The writer writes the configured encoding and byte-order mark. The replacement is not
    /// atomic. An error, or a drop before [`Self::finish`], can leave a partial file.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlName;
    /// use exemel::stream::{OutputEncoding, WriterOptions};
    /// use exemel::stream::adapters::IoEventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_encoding(OutputEncoding::Utf16Le);
    /// let mut writer = IoEventWriter::create_file_with_options("note.xml", options, &memory)?;
    /// writer.document(XmlName::new("note"), |note| note.text("Hi"))?;
    /// writer.finish()?;
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Io`](crate::ErrorCategory::Io) error if the file cannot be created. The
    /// error keeps the [`std::io::ErrorKind`] and returns the [`std::io::Error`] from
    /// `source()`.
    pub fn create_file_with_options(
        path: impl AsRef<Path>,
        options: WriterOptions,
        memory: &'m (dyn Memory + Sync),
    ) -> Result<Self> {
        create_file_with_options_and_creator(path.as_ref(), options, memory, |path| {
            File::create(path)
        })
    }
}

fn create_file_with_options_and_creator<'m, W: Write>(
    path: &Path,
    options: WriterOptions,
    memory: &'m (dyn Memory + Sync),
    create: impl FnOnce(&Path) -> io::Result<W>,
) -> Result<IoEventWriter<'m, W>> {
    let file = create(path).map_err(|error| io_error(error, "creating XML output file"))?;
    Ok(IoEventWriter::with_options(file, options, memory))
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use crate::model::XmlName;
    use alloc::string::ToString as _;
    use alloc::vec::Vec;
    use bytesbuf::mem::GlobalPool;
    use core::error::Error as _;

    #[test]
    fn create_file_with_options_propagates_create_errors_with_context_and_kind() {
        let memory = GlobalPool::new();
        let path = Path::new("injected-output.xml");
        let error = create_file_with_options_and_creator(
            path,
            WriterOptions::default(),
            &memory,
            |requested| {
                assert_eq!(requested, path);
                Err::<Vec<u8>, _>(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "injected create failure",
                ))
            },
        )
        .expect_err("injected create error must fail");
        assert!(error.is_io_error());
        assert_eq!(
            error.context(),
            Some("creating XML output file: injected create failure")
        );
        let source = error
            .source()
            .and_then(|source| source.downcast_ref::<io::Error>())
            .expect("io error must retain std::io::Error source");
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        assert!(source.to_string().contains("injected create failure"));

        let mut output = Vec::new();
        let mut writer = create_file_with_options_and_creator(
            path,
            WriterOptions::default(),
            &memory,
            |requested| {
                assert_eq!(requested, path);
                Ok(&mut output)
            },
        )
        .expect("injected create success must construct writer");
        writer
            .document(XmlName::new("note"), |note| note.text("ok"))
            .unwrap();
        writer.finish().unwrap();
        assert_eq!(output, b"<?xml version=\"1.0\"?><note>ok</note>");
    }
}
