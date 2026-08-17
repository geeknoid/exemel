use alloc::{string::String, vec::Vec};
use bytesbuf::{BytesView, mem::Memory};
#[cfg(feature = "std")]
use std::io;

use super::{Error, EventEncoder, EventSource, Limits, StreamWriteError, WriteOptions};
use crate::XmlName;
#[cfg(feature = "std")]
use crate::stream::adapters::IoEventWriter;
use crate::stream::{EventWriter, OutputEncoding};
use crate::writer::PushWriter;

/// A Rust type that the library can write as XML events without a document tree.
///
/// The trait produces the events of a value one at a time, on demand.
/// It builds no document tree and does not collect the whole output before it starts.
/// With the `derive` feature, write `#[derive(ToXmlEvents)]` on a struct or an enum.
/// Implement the trait by hand only when you need a custom XML shape.
///
/// Each method takes the root element name as an [`XmlName`], because the value does not always know its name.
/// A derived type with a container `rename` overrides that name. See [`Self::ROOT_LOCAL`].
///
/// Pick the method that fits your output:
///
/// - [`Self::to_xml_string`] returns the document as a `String`.
/// - [`Self::to_bytes`] returns the document as bytes, in the encoding of the [`WriteOptions`].
/// - [`Self::to_chunks`] passes output chunks to a callback, with a memory provider that you supply.
/// - `to_writer` writes to a blocking `std::io::Write` destination. It needs the `std` feature.
/// - [`Self::encoder`] returns an [`EventEncoder`] that lends one event at a time.
///
/// The encoder borrows the value and the strings of the root name.
/// Use [`Self::element_encoder`] for one element without document boundary events.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::ToXmlEvents;
///
/// let value = 42_u32;
/// let root = XmlName::new("count");
/// let xml = value.to_xml_string(root)?;
/// assert!(xml.contains("<count>42</count>"));
/// assert_eq!(value.to_bytes(root)?, xml.as_bytes());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait ToXmlEvents {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// The local name that replaces the supplied root local name, or `None` to keep it.
    ///
    /// The document methods ([`Self::encoder`], `to_*`) apply this override.
    /// The element methods ([`Self::element_encoder`], [`Self::element_source`]) do not.
    /// The derive sets it from a container `rename`.
    const ROOT_LOCAL: Option<&'static str> = None;
    /// The namespace URI that replaces the supplied root namespace, or `None` to keep it.
    ///
    /// The same methods that apply [`Self::ROOT_LOCAL`] apply this override.
    const ROOT_NAMESPACE: Option<&'static str> = None;
    /// The namespace prefix that replaces the supplied root prefix, or `None` to keep it.
    ///
    /// The same methods that apply [`Self::ROOT_LOCAL`] apply this override.
    const ROOT_PREFIX: Option<&'static str> = None;

    /// Creates an [`EventSource`] that produces the events of one element with the name `name`.
    ///
    /// The source produces events on demand.
    /// The container root overrides ([`Self::ROOT_LOCAL`] and the others) do not apply here.
    /// The other methods of the trait build on this method.
    /// A manual implementation must supply only this method.
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a;

    /// Writes one element synchronously without collecting an event sequence.
    ///
    /// Generated mappings override this method. Handwritten mappings use their existing source.
    #[doc(hidden)]
    fn write_direct(
        &self,
        name: XmlName<'_>,
        writer: &mut super::DirectWriter<'_>,
    ) -> Result<(), Error> {
        writer.write_source(self.element_source(name))
    }

    /// Creates an encoder that produces a complete document, with the default [`Limits`].
    ///
    /// The encoder borrows the value until you drop the encoder.
    /// Each `ROOT_*` constant that is not `None` overrides the matching part of `root`.
    /// The other parts come from `root`.
    ///
    /// # Examples
    ///
    /// Count the events of a document:
    ///
    /// ```
    /// use exemel::model::{EventKind, XmlName};
    /// use exemel::serialization::ToXmlEvents;
    ///
    /// let values = vec![1_u32, 2];
    /// let mut encoder = values.encoder(XmlName::new("list"));
    /// let mut starts = 0;
    /// while let Some(event) = encoder.next_event()? {
    ///     if matches!(event.kind(), EventKind::StartElement { .. }) {
    ///         starts += 1;
    ///     }
    /// }
    /// assert_eq!(starts, 3); // `list` and two `item` elements
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    fn encoder<'a>(&'a self, root: XmlName<'a>) -> EventEncoder<impl EventSource + 'a> {
        let root = XmlName {
            local: Self::ROOT_LOCAL.unwrap_or(root.local),
            namespace: Self::ROOT_NAMESPACE.or(root.namespace),
            prefix: Self::ROOT_PREFIX.or(root.prefix),
        };
        EventEncoder::new(self.element_source(root), true, Limits::default())
    }

    /// Creates an encoder that produces one element without document boundary events.
    ///
    /// The encoder uses `name` as it is. The `ROOT_*` overrides do not apply.
    /// Use it to insert the element into a larger event stream.
    fn element_encoder<'a>(&'a self, name: XmlName<'a>) -> EventEncoder<impl EventSource + 'a> {
        EventEncoder::new(self.element_source(name), false, Limits::default())
    }

    /// Creates an encoder that produces a complete document, with the limits that you supply.
    ///
    /// The root name follows the same override rules as [`Self::encoder`].
    fn encoder_with_limits<'a>(
        &'a self,
        root: XmlName<'a>,
        limits: Limits,
    ) -> EventEncoder<impl EventSource + 'a + use<'a, Self>> {
        let root = XmlName {
            local: Self::ROOT_LOCAL.unwrap_or(root.local),
            namespace: Self::ROOT_NAMESPACE.or(root.namespace),
            prefix: Self::ROOT_PREFIX.or(root.prefix),
        };
        EventEncoder::new(self.element_source(root), true, limits)
    }

    /// Creates an encoder that produces one element, with the limits that you supply.
    fn element_encoder_with_limits<'a>(
        &'a self,
        name: XmlName<'a>,
        limits: Limits,
    ) -> EventEncoder<impl EventSource + 'a + use<'a, Self>> {
        EventEncoder::new(self.element_source(name), false, limits)
    }

    /// Writes a complete document to a blocking output destination.
    ///
    /// The method flushes the destination on success.
    /// If an error occurs, the destination can hold partial output.
    /// The method keeps no state to retry a failed write.
    /// To retry writes, drive an encoder and an [`IoEventWriter`] yourself.
    /// You can pass `&mut destination` to keep ownership of the destination.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlEvents;
    ///
    /// let mut output = Vec::new();
    /// "Ada".to_writer(XmlName::new("name"), &mut output)?;
    /// assert!(output.ends_with(b"<name>Ada</name>"));
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping, writer, encoding, write, or flush error.
    #[cfg(feature = "std")]
    fn to_writer(&self, root: XmlName<'_>, writer: impl io::Write) -> Result<(), Error> {
        self.to_writer_with_options(root, writer, &WriteOptions::default())
    }

    /// Writes a complete document to a blocking destination, with the writer options and limits that you supply.
    ///
    /// As with [`Self::to_writer`], an error can leave partial output, and the method cannot retry a failed write.
    /// You can pass `&mut destination` to keep ownership of the destination.
    ///
    /// # Errors
    ///
    /// Returns a mapping, writer, encoding, write, or final flush error unchanged.
    /// An I/O error stays available as the source of the [`crate::Error`] in [`Error::Parse`].
    /// If the writer options enable fragment mode, the method returns an error before it writes anything.
    #[cfg(feature = "std")]
    fn to_writer_with_options(
        &self,
        root: XmlName<'_>,
        writer: impl io::Write,
        options: &WriteOptions,
    ) -> Result<(), Error> {
        options.check_document()?;
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut sink =
            IoEventWriter::with_options(writer, options.writer_options().clone(), &memory);
        let mut encoder = self.encoder_with_limits(root, *options.limits());
        while let Some((event, names)) = encoder.next_raw()? {
            sink.push_raw(event, names)?;
        }
        sink.finish().map_err(Error::Parse)
    }

    /// Writes a complete document to a byte vector in UTF-8.
    ///
    /// The method uses the default [`WriteOptions`].
    ///
    /// # Errors
    ///
    /// Returns a mapping or writer error.
    fn to_bytes(&self, root: XmlName<'_>) -> Result<Vec<u8>, Error> {
        self.to_bytes_with_options(root, &WriteOptions::default())
    }

    /// Writes a complete document to a byte vector, with the writer options and limits that you supply.
    ///
    /// The output uses the encoding of the writer options, for example UTF-16.
    /// The method does not need the `std` feature.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::{ToXmlEvents, WriteOptions};
    /// use exemel::stream::{OutputEncoding, WriterOptions};
    ///
    /// let writer = WriterOptions::new().with_encoding(OutputEncoding::Utf16Le);
    /// let options = WriteOptions::new().with_writer_options(writer);
    /// let bytes = 7_u8.to_bytes_with_options(XmlName::new("n"), &options)?;
    /// assert_eq!(bytes[..4], [b'<', 0, b'?', 0]); // Two bytes for each character
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping, encoding, or writer error.
    /// If the writer options enable fragment mode, the method returns an error before it maps the value.
    fn to_bytes_with_options(
        &self,
        root: XmlName<'_>,
        options: &WriteOptions,
    ) -> Result<Vec<u8>, Error> {
        options.check_document()?;
        let mut sink = PushWriter::with_options(options.writer_options());
        sink.start_document(None)?;
        let root = XmlName {
            local: Self::ROOT_LOCAL.unwrap_or(root.local),
            namespace: Self::ROOT_NAMESPACE.or(root.namespace),
            prefix: Self::ROOT_PREFIX.or(root.prefix),
        };
        let mut writer = super::DirectWriter::new(&mut sink, *options.limits());
        self.write_direct(root, &mut writer)
            .map_err(|error| options.limits().mapping_name_error(error))?;
        if writer.context().depth() != 0 {
            return Err(Error::mapping("incomplete generated XML element"));
        }
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "DirectWriter updates writer.context() and PushWriter in lockstep, so checking writer.context().depth() == 0 guarantees PushWriter::end_document sees depth == 0 and returns Ok(()).")]
        sink.end_document()?;
        sink.finish().map_err(Error::Parse)
    }

    /// Writes a complete document to a `String`.
    ///
    /// The method uses the default [`WriteOptions`], so the output starts with an XML declaration.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlEvents;
    ///
    /// let xml = vec!["red", "blue"].to_xml_string(XmlName::new("colors"))?;
    /// assert!(xml.starts_with("<?xml"));
    /// assert!(xml.ends_with("<colors><item>red</item><item>blue</item></colors>"));
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping or writer error.
    fn to_xml_string(&self, root: XmlName<'_>) -> Result<String, Error> {
        self.to_xml_string_with_options(root, &WriteOptions::default())
    }

    /// Writes a complete document to a `String`, with the writer options and limits that you supply.
    ///
    /// The method does not change the encoding of the writer options.
    /// For another encoding, use [`Self::to_bytes_with_options`].
    ///
    /// # Examples
    ///
    /// Leave out the XML declaration:
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::{ToXmlEvents, WriteOptions};
    /// use exemel::stream::WriterOptions;
    ///
    /// let writer = WriterOptions::new().with_write_declaration(false);
    /// let options = WriteOptions::new().with_writer_options(writer);
    /// assert_eq!(true.to_xml_string_with_options(XmlName::new("on"), &options)?, "<on>true</on>");
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping, encoding, or writer error.
    /// If the writer options enable fragment mode or select an encoding other than UTF-8,
    /// the method returns an error before it maps the value.
    fn to_xml_string_with_options(
        &self,
        root: XmlName<'_>,
        options: &WriteOptions,
    ) -> Result<String, Error> {
        options.check_document()?;
        if options.writer_options().encoding() != OutputEncoding::Utf8 {
            return Err(Error::mapping("string output requires UTF-8 encoding"));
        }
        Ok(
            String::from_utf8(self.to_bytes_with_options(root, options)?)
                .expect("the writer emits only valid UTF-8 in the UTF-8 encoding"),
        )
    }

    /// Writes a complete document as owned chunks, with a memory provider that you supply.
    ///
    /// The method drains every writer operation before it asks the encoder for the next event.
    /// The callback receives each full chunk during encoding, and the final partial chunk at the end.
    /// If the callback returns an error, the method stops. The chunks that the callback received stay valid.
    /// The method finishes the writer before it returns success.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlName;
    /// use exemel::serialization::ToXmlEvents;
    ///
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut output = Vec::new();
    /// 42_u32.to_chunks(XmlName::new("count"), &memory, |mut chunk| {
    ///     chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
    ///     Ok::<(), std::convert::Infallible>(())
    /// })?;
    /// assert!(output.ends_with(b"<count>42</count>"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a mapping or writer error as [`StreamWriteError::Encode`].
    /// Returns a callback error as [`StreamWriteError::Sink`].
    fn to_chunks<E>(
        &self,
        root: XmlName<'_>,
        memory: &(dyn Memory + Sync),
        output: impl FnMut(BytesView) -> Result<(), E>,
    ) -> Result<(), StreamWriteError<E>> {
        self.to_chunks_with_options(root, &WriteOptions::default(), memory, output)
    }

    /// Writes a complete document as owned chunks, with the writer options and limits that you supply.
    ///
    /// The chunks have the same ownership and error behavior as in [`Self::to_chunks`].
    ///
    /// # Errors
    ///
    /// Returns a mapping or writer error as [`StreamWriteError::Encode`].
    /// Returns a callback error as [`StreamWriteError::Sink`].
    /// If the writer options enable fragment mode, the method returns an error before it calls the encoder or the callback.
    fn to_chunks_with_options<E>(
        &self,
        root: XmlName<'_>,
        options: &WriteOptions,
        memory: &(dyn Memory + Sync),
        mut output: impl FnMut(BytesView) -> Result<(), E>,
    ) -> Result<(), StreamWriteError<E>> {
        options.check_document()?;
        let mut encoder = self.encoder_with_limits(root, *options.limits());
        let mut writer = EventWriter::with_options(options.writer_options().clone(), memory);
        while let Some(frame) = encoder.next_event()? {
            let chunks = writer.push(&frame).expect(
                "the writer accepts input until the document ends or an earlier chunk fails",
            );
            for chunk in chunks {
                let chunk = chunk.map_err(|error| StreamWriteError::Encode(Error::Parse(error)))?;
                output(chunk).map_err(StreamWriteError::Sink)?;
            }
        }
        let last = writer
            .finish()
            .expect("the encoder ends only after the writer accepted a complete document");
        if let Some(chunk) = last {
            output(chunk).map_err(StreamWriteError::Sink)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::ToXmlEvents;
    use crate::model::XmlName;
    use crate::serialization::{DirectWriter, Error, EventSource};
    use alloc::string::ToString;
    use alloc::vec::Vec;

    struct IncompleteDirect;

    impl ToXmlEvents for IncompleteDirect {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            ().element_source(name)
        }

        fn write_direct(
            &self,
            name: XmlName<'_>,
            writer: &mut DirectWriter<'_>,
        ) -> Result<(), Error> {
            writer.start(name, Vec::new())
        }
    }

    #[test]
    fn to_bytes_rejects_incomplete_direct_writer_output() {
        let error = IncompleteDirect
            .to_bytes(XmlName::new("v"))
            .expect_err("unclosed direct writer element must fail");
        assert_eq!(error.to_string(), "incomplete generated XML element");
    }
}
