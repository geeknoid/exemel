use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::borrow::Borrow;

use super::destination_writer::DestinationWriter;
use crate::stream::{OutputEncoding, WriterOptions};
use crate::{Error, Position, Result};

/// A writer that collects a document in memory as bytes or as a string.
///
/// `BytesWriter` is a simpler form of [`EventWriter`](crate::stream::EventWriter). It drains
/// the output chunks for you and keeps them. Push events with [`Self::push`] or
/// [`Self::push_many`]. Then call one of these methods:
///
/// - [`Self::finish_bytes`] returns the encoded bytes as a [`BytesView`]. The view keeps the
///   chunks from the memory provider and does not copy them.
/// - [`Self::finish_string`] joins UTF-8 output into a [`String`]. A configured UTF-8
///   byte-order mark stays in the string as U+FEFF.
/// - Dropping the writer discards the output, and the document stays incomplete.
///
/// Memory use grows with the size of the document. The result outlives both the writer and
/// the memory provider. Each event must carry expanded entity values, because the writer
/// rejects an `EntityReference` event. By default, the writer expects one complete document.
/// [`WriterOptions::with_fragments`] allows a balanced fragment instead. Unlike
/// `EventWriter`, `push` reports an error in the event at once.
///
/// # Examples
///
/// Copy a document and collect the result as a string:
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use exemel::stream::WriterOptions;
/// use exemel::stream::adapters::{BytesWriter, StringEventReader};
///
/// let memory = GlobalPool::new();
/// let options = WriterOptions::new().with_write_declaration(false);
/// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
/// let mut reader = StringEventReader::from_str("<message>A &amp; B</message>");
/// while let Some(event) = reader.next_event() {
///     writer.push(&event?)?;
/// }
/// assert_eq!(writer.finish_string()?, "<message>A &amp; B</message>");
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug)]
#[must_use = "push XML events and call finish_bytes or finish_string to obtain their output"]
pub struct BytesWriter<'m> {
    writer: DestinationWriter<'m, BytesBuf>,
}

impl<'m> BytesWriter<'m> {
    /// Creates a writer with the default configuration, which writes UTF-8.
    ///
    /// The writer takes its storage from `memory`. Call [`Self::finish_bytes`] or
    /// [`Self::finish_string`] to get the output.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = BytesWriter::new(&memory);
    /// let name = XmlName::new("note");
    /// writer.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
    /// writer.push(&XmlEvent::start_element(name))?;
    /// writer.push(&XmlEvent::end_element(name))?;
    /// writer.push(&XmlEvent::new(EventKind::EndDocument))?;
    /// assert_eq!(writer.finish_string()?, r#"<?xml version="1.0"?><note></note>"#);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn new(memory: &'m (dyn Memory + Sync)) -> Self {
        Self::with_options(WriterOptions::default(), memory)
    }

    /// Creates a writer with the given configuration.
    ///
    /// The writer takes ownership of `options`. It writes the configured encoding and
    /// byte-order mark. For an encoding other than UTF-8, use [`Self::finish_bytes`].
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::{OutputEncoding, WriterOptions};
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new()
    ///     .with_fragments(true)
    ///     .with_encoding(OutputEncoding::Utf16Le);
    /// let mut writer = BytesWriter::with_options(options, &memory);
    /// let name = XmlName::new("a");
    /// writer.push(&XmlEvent::start_element(name))?;
    /// writer.push(&XmlEvent::end_element(name))?;
    /// let bytes = writer.finish_bytes()?;
    /// assert_eq!(bytes.len(), "<a></a>".len() * 2);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_options(options: WriterOptions, memory: &'m (dyn Memory + Sync)) -> Self {
        Self {
            writer: DestinationWriter::new(BytesBuf::new(), options, memory),
        }
    }

    /// Creates a writer with the given configuration, and checks that it writes UTF-8.
    ///
    /// Use this constructor when you want a string. It finds a wrong encoding before you push
    /// any events. It never changes the encoding for you. A UTF-8 byte-order mark stays in the
    /// output.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::stream::{OutputEncoding, WriterOptions};
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_encoding(OutputEncoding::Utf16Be);
    /// let error = BytesWriter::with_utf8_options(options, &memory).err();
    /// assert!(error.is_some_and(|error| error.is_invalid_encoding()));
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the encoding in `options` is not UTF-8. For this error,
    /// [`Error::is_invalid_encoding`] is `true`.
    pub fn with_utf8_options(
        options: WriterOptions,
        memory: &'m (dyn Memory + Sync),
    ) -> Result<Self> {
        require_utf8(options.encoding())?;
        Ok(Self::with_options(options, memory))
    }

    /// Returns the first failure, or `None` if every push succeeded.
    ///
    /// After a failure, every later call returns the same error.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let mut writer = BytesWriter::new(&memory);
    /// let error = writer.push(&XmlEvent::end_element(XmlName::new("a"))).err();
    /// assert!(error.is_some());
    /// assert_eq!(writer.failure(), error.as_ref());
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.writer.failure()
    }

    /// Writes one event and keeps the output.
    ///
    /// The writer reads the names and the text of `event` and does not copy them.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// writer.push(&XmlEvent::text("1 < 2"))?;
    /// assert_eq!(writer.finish_string()?, "1 &lt; 2");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the event is not valid in its place, such as an end tag that does
    /// not match. After a failure, returns the first error again.
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        self.writer.push_public(event)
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
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// let item = XmlName::new("item");
    /// writer.push_many(["pen", "ink"].into_iter().flat_map(|value| {
    ///     [XmlEvent::start_element(item), XmlEvent::text(value), XmlEvent::end_element(item)]
    /// }))?;
    /// assert_eq!(writer.finish_string()?, "<item>pen</item><item>ink</item>");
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
        self.writer.check_input()?;
        for event in events {
            self.push(event.borrow())?;
        }
        Ok(())
    }

    /// Checks that the output is complete, and returns the encoded bytes.
    ///
    /// The [`BytesView`] can hold more than one memory segment. Read it with methods such as
    /// [`BytesView::consume_all_slices`].
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::{BytesWriter, StringEventReader};
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_write_declaration(false);
    /// let mut writer = BytesWriter::with_options(options, &memory);
    /// let mut reader = StringEventReader::from_str("<a>1</a>");
    /// while let Some(event) = reader.next_event() {
    ///     writer.push(&event?)?;
    /// }
    /// let mut output = writer.finish_bytes()?;
    /// let mut bytes = Vec::new();
    /// output.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    /// assert_eq!(bytes, b"<a>1</a>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error in these cases:
    ///
    /// - An earlier push failed. The error is that first failure.
    /// - An element is still open.
    /// - The writer expects a document, and no `EndDocument` event arrived.
    pub fn finish_bytes(self) -> Result<BytesView> {
        Ok(self.writer.finish()?.consume_all())
    }

    /// Checks that the output is complete, and returns it as a string.
    ///
    /// The method joins the chunks and checks that they are UTF-8. It does not change the
    /// configured encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use bytesbuf::mem::GlobalPool;
    /// use exemel::model::{XmlEvent, XmlName};
    /// use exemel::stream::WriterOptions;
    /// use exemel::stream::adapters::BytesWriter;
    ///
    /// let memory = GlobalPool::new();
    /// let options = WriterOptions::new().with_fragments(true).with_write_bom(true);
    /// let mut writer = BytesWriter::with_utf8_options(options, &memory)?;
    /// let name = XmlName::new("a");
    /// writer.push(&XmlEvent::start_element(name))?;
    /// writer.push(&XmlEvent::end_element(name))?;
    /// assert_eq!(writer.finish_string()?, "\u{FEFF}<a></a>");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::finish_bytes`]. Also returns an error if the encoding is
    /// not UTF-8 or if the output is not valid UTF-8.
    pub fn finish_string(self) -> Result<String> {
        let encoding = self.writer.encoding();
        let mut output = self.finish_bytes()?;
        require_utf8(encoding)?;
        let mut bytes = Vec::with_capacity(output.len());
        output.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        String::from_utf8(bytes).map_err(|error| Error::from(error.utf8_error()))
    }
}

fn require_utf8(encoding: OutputEncoding) -> Result<()> {
    if encoding != OutputEncoding::Utf8 {
        return Err(Error::invalid_encoding(Position::START)
            .with_context("string event writing requires UTF-8 output encoding"));
    }
    Ok(())
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;

    #[test]
    fn string_writers_explain_why_non_utf8_output_cannot_be_collected_as_a_string() {
        for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
            let error = require_utf8(encoding).expect_err("campaign fixture must be rejected");
            assert!(error.is_invalid_encoding());
            assert_eq!(
                error.context(),
                Some("string event writing requires UTF-8 output encoding")
            );
        }
    }
}
