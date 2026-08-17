use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::borrow::Borrow;

use super::event_writer_backend::EventWriterBackend;
use super::{OutputEncoding, WriterChunks, WriterOptions};
use crate::{Error, Result};

/// A writer session that turns events into encoded XML bytes, without I/O.
///
/// The writer does no I/O. It returns the output in chunks, and the caller sends them to any
/// destination. So the writer works in blocking code, in async code, and without the `std`
/// feature. Use the writer in three steps:
///
/// 1. Call [`push`](Self::push) with each event. It returns an operation, [`WriterChunks`].
/// 2. Drain the operation through `None`, even when it yields no chunk.
/// 3. After the `EndDocument` event, call [`finish`](Self::finish) to get the last partial chunk.
///
/// The writer makes sure that the events form well-formed XML. It rejects, for example, an
/// illegal name, an end tag that does not match, and events in the wrong order. Errors appear
/// while you drain the operation. After an error, every later call returns the same error. If
/// you drop an operation before it returns `None`, the writer cancels the session.
///
/// By default, the writer needs a whole document. With [`WriterOptions::with_fragments`], it
/// accepts balanced fragments without the document events or a doctype. The writer does not
/// parse XML and does not load external resources. Events must hold expanded entity values, so
/// the writer rejects an `EntityReference` event.
///
/// The writer yields only full chunks, 65,536 bytes by default. Set the size with
/// [`WriterOptions::with_output_chunk_size`]. The writer keeps a partial chunk between events.
/// Call [`flush`](Self::flush) to get it early, or get it from [`finish`](Self::finish). The
/// chunks own their storage from the memory provider, so they can outlive the session. The
/// memory use depends on the largest event and the nesting depth, not on the document size.
///
/// # Examples
///
/// Copy a document with 8-byte chunks:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use core::num::NonZeroUsize;
/// use exemel::stream::{EventWriter, WriterOptions, adapters::StringEventReader};
///
/// let memory = GlobalPool::new();
/// let options = WriterOptions::new()
///     .with_write_declaration(false)
///     .with_output_chunk_size(NonZeroUsize::new(8).ok_or("the size is zero")?);
/// let mut writer = EventWriter::with_options(options, &memory);
/// let mut reader = StringEventReader::from_str("<message>hello &amp; goodbye</message>");
/// let mut bytes = Vec::new();
/// while let Some(event) = reader.next_event() {
///     let event = event?;
///     for chunk in writer.push(&event)? {
///         chunk?.consume_all_slices(|slice| {
///             assert!(slice.len() <= 8);
///             bytes.extend_from_slice(slice);
///         });
///     }
/// }
/// if let Some(mut chunk) = writer.finish()? {
///     chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
/// }
/// assert_eq!(bytes, b"<message>hello &amp; goodbye</message>");
/// # Ok(())
/// # }
/// ```
///
/// The writer rejects a name that is not a legal XML name:
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::ErrorCategory;
/// use exemel::model::{XmlEvent, XmlName};
/// use exemel::stream::{EventWriter, WriterOptions};
///
/// let memory = GlobalPool::new();
/// let options = WriterOptions::new().with_fragments(true);
/// let mut writer = EventWriter::with_options(options, &memory);
/// let event = XmlEvent::start_element(XmlName::new("2nd-title"));
/// let mut failure = None;
/// for chunk in writer.push(&event)? {
///     failure = chunk.err().or(failure);
/// }
/// assert!(failure.is_some_and(|error| error.category() == ErrorCategory::InvalidInput));
/// assert!(writer.failure().is_some());
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug)]
#[must_use = "drain every push operation and finish the event writer"]
pub struct EventWriter<'m> {
    pub(crate) core: EventWriterBackend<'m>,
}

impl<'m> EventWriter<'m> {
    /// Creates a writer with the default configuration.
    ///
    /// The default configuration is [`WriterOptions::default`]. It writes a whole UTF-8
    /// document with an XML declaration and no indentation. The memory provider supplies the
    /// storage for the output chunks.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::stream::EventWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = EventWriter::new(&memory);
    /// let events = [
    ///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
    ///     XmlEvent::start_element(XmlName::new("note")),
    ///     XmlEvent::end_element(XmlName::new("note")),
    ///     XmlEvent::new(EventKind::EndDocument),
    /// ];
    /// for event in &events {
    ///     for chunk in writer.push(event)? {
    ///         chunk?;
    ///     }
    /// }
    /// let mut output = Vec::new();
    /// if let Some(mut last) = writer.finish()? {
    ///     last.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, br#"<?xml version="1.0"?><note></note>"#);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn new(memory: &'m (dyn Memory + Sync)) -> Self {
        Self::with_options(WriterOptions::default(), memory)
    }

    /// Creates a writer with the given configuration.
    ///
    /// The writer takes ownership of the configuration. The memory provider supplies the
    /// storage for the output chunks.
    ///
    /// # Examples
    ///
    /// Write a fragment with two top-level elements:
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// for name in ["a", "b"] {
    ///     for chunk in writer.push(&XmlEvent::start_element(XmlName::new(name)))? {
    ///         chunk?;
    ///     }
    ///     for chunk in writer.push(&XmlEvent::end_element(XmlName::new(name)))? {
    ///         chunk?;
    ///     }
    /// }
    /// let mut output = Vec::new();
    /// if let Some(mut last) = writer.finish()? {
    ///     last.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<a></a><b></b>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[inline]
    pub fn with_options(options: WriterOptions, memory: &'m (dyn Memory + Sync)) -> Self {
        Self {
            core: EventWriterBackend::with_options(options, memory),
        }
    }

    /// Returns the first error of the session, or `None` if no error occurred.
    ///
    /// The error can be a write error or a [`Cancelled`](crate::ErrorCategory::Cancelled) error
    /// after a dropped operation. Every later call on the writer returns the same error.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// let end = XmlEvent::end_element(XmlName::new("note"));
    /// for chunk in writer.push(&end)? {
    ///     if chunk.is_err() {
    ///         break;
    ///     }
    /// }
    /// let error = writer.failure().ok_or("no failure")?.clone();
    /// assert_eq!(writer.finish().err(), Some(error));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.core.failure()
    }

    pub(crate) fn encoding(&self) -> OutputEncoding {
        self.core.encoding()
    }

    /// Returns an operation that writes one event.
    ///
    /// The operation borrows the event until it ends. Drain it through `None`, even when it
    /// yields no chunk. The operation yields only full chunks, and the writer keeps the rest for
    /// the next event.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::XmlEvent;
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// let mut chunks = 0;
    /// for chunk in writer.push(&XmlEvent::text("fish & chips"))? {
    ///     chunk?;
    ///     chunks += 1;
    /// }
    /// assert_eq!(chunks, 0);
    /// let mut output = Vec::new();
    /// if let Some(mut last) = writer.finish()? {
    ///     last.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"fish &amp; chips");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// The event must live until the operation ends:
    ///
    /// ```compile_fail,E0505
    /// use exemel::model::XmlEvent;
    /// use exemel::stream::EventWriter;
    /// fn drop_input(writer: &mut EventWriter<'_>) {
    ///     let event = XmlEvent::text("value");
    ///     let mut operation = writer.push(&event).unwrap();
    ///     drop(event);
    ///     let _ = operation.next();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or the caller dropped an
    /// earlier operation too early. Errors in this event appear while you drain the operation.
    pub fn push<'a>(
        &'a mut self,
        event: &'a crate::model::XmlEvent<'_, '_>,
    ) -> Result<WriterChunks<'a, 'm>> {
        WriterChunks::new(&mut self.core, event)
    }

    /// Returns an operation that writes many events, one at a time as you drain it.
    ///
    /// The events can be owned values or borrowed values. The operation takes them from the
    /// iterator only while you drain it, and it does not collect them first. It stops at the
    /// first event that fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// let items = ["pen", "ink"].into_iter().flat_map(|item| {
    ///     let name = XmlName::new("item");
    ///     [XmlEvent::start_element(name), XmlEvent::text(item), XmlEvent::end_element(name)]
    /// });
    /// for chunk in writer.push_many(items)? {
    ///     chunk?;
    /// }
    /// let mut output = Vec::new();
    /// if let Some(mut last) = writer.finish()? {
    ///     last.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<item>pen</item><item>ink</item>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed. Errors in the events
    /// appear while you drain the operation.
    pub fn push_many<'a, 'e: 'a, I, E>(&'a mut self, events: I) -> Result<WriterChunks<'a, 'm>>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<crate::model::XmlEvent<'e, 'e>> + 'a,
    {
        WriterChunks::batch(&mut self.core, events)
    }

    /// Returns the partial chunk that the writer holds, or `None` if it holds no bytes.
    ///
    /// The document does not need to be complete. A flush writes no new XML bytes, such as a
    /// declaration or an end tag. The one exception is the `>` of the last start tag. The writer
    /// holds it back when [`WriterOptions::self_closing_empty_elements`] is `true`, and a flush
    /// writes it. That element then gets an end tag. Use a flush when the destination needs the
    /// output before the next full chunk.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// for chunk in writer.push(&XmlEvent::start_element(XmlName::new("log")))? {
    ///     chunk?;
    /// }
    /// let mut output = Vec::new();
    /// if let Some(mut partial) = writer.flush()? {
    ///     partial.consume_all_slices(|slice| output.extend_from_slice(slice));
    /// }
    /// assert_eq!(output, b"<log>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier call failed or the caller dropped an
    /// operation too early.
    pub fn flush(&mut self) -> Result<Option<BytesView>> {
        self.core.flush()
    }

    /// Returns the last partial chunk, or `None` if no bytes remain, and ends the session.
    ///
    /// This method makes sure that the output is complete. A whole document needs its
    /// `EndDocument` event. A fragment needs an end tag for each start tag.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{EventWriter, WriterOptions};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = EventWriter::with_options(options, &memory);
    /// for chunk in writer.push(&XmlEvent::start_element(XmlName::new("open")))? {
    ///     chunk?;
    /// }
    /// assert!(writer.finish().is_err());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// A writer can finish only once:
    ///
    /// ```compile_fail,E0382
    /// # use exemel::stream::EventWriter;
    /// fn finish_twice(writer: EventWriter<'_>) {
    ///     let _ = writer.finish();
    ///     let _ = writer.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the output is incomplete, if the caller dropped an operation too
    /// early, or if an earlier call failed.
    pub fn finish(self) -> Result<Option<BytesView>> {
        self.core.finish()
    }
}
