use super::{Decoder, ElementDecoder, ElementState, Error, Limits, ReadOptions};
use crate::Position;
#[cfg(feature = "std")]
use crate::stream::adapters::IoEventReader;
use crate::stream::adapters::{EventReader, StringEventReader};
use crate::stream::{ByteReader, ResourceRequest};
#[cfg(feature = "std")]
use std::io;

/// A Rust type that the library can read from XML events without a document tree.
///
/// The trait reads a value from a stream of events.
/// It builds no document tree, so memory use depends on the mapped value and not on the input size.
/// With the `derive` feature, write `#[derive(FromXmlEvents)]` on a struct or an enum.
/// Implement the trait by hand only when you need a custom XML shape.
///
/// Pick the method that fits your input:
///
/// - [`Self::from_xml_str`] reads a complete UTF-8 string.
/// - [`Self::from_bytes`] reads complete encoded bytes, for example UTF-16 or ISO-8859-1.
/// - `from_reader` reads a blocking `std::io::Read` source. It needs the `std` feature.
/// - [`Self::from_events`] reads from an event reader that you configure.
/// - [`Self::read_element`] reads one element from the middle of a stream.
/// - [`Self::decoder`] returns a [`Decoder`] that accepts one event at a time.
///
/// The document methods require document boundary events and exactly one root element.
/// The subtree methods ([`Self::read_element`] and [`Self::element_decoder`]) read one element without document boundaries.
/// Events can be temporary, because the decoder owns the field values that it builds.
/// For values that borrow input text, use [`FromXmlEventsBorrowed`](super::FromXmlEventsBorrowed) instead.
///
/// All methods that parse text require a normalized reader configuration.
/// This means that the reader resolves namespaces, expands entities, and does not recover from errors.
/// Methods that take an event reader from you cannot check this, so you must configure the reader that way.
///
/// # Examples
///
/// Scalar types such as integers, `bool`, and `String` implement the trait.
/// The root element can have any name:
///
/// ```
/// use exemel::serialization::FromXmlEvents;
///
/// assert_eq!(u32::from_xml_str("<count>42</count>")?, 42);
/// assert_eq!(String::from_xml_str("<name>Ada &amp; Grace</name>")?, "Ada & Grace");
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
///
/// A manual implementation creates an [`ElementState`].
/// Here, `ROOT_LOCAL` makes the document methods reject other root names:
///
/// ```
/// use exemel::model::XmlEvent;
/// use exemel::serialization::{Context, ElementState, FromXmlEvents, PublicState};
///
/// #[derive(Debug, PartialEq)]
/// struct Temperature(f64);
///
/// impl FromXmlEvents for Temperature {
///     const ROOT_LOCAL: Option<&'static str> = Some("temperature");
///
///     fn element_state() -> impl ElementState<Self> {
///         let mut degrees = f64::element_state();
///         PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
///             Ok(degrees.push_event(event, context)?.map(Temperature))
///         })
///     }
/// }
///
/// assert_eq!(Temperature::from_xml_str("<temperature>21.5</temperature>")?, Temperature(21.5));
/// assert!(Temperature::from_xml_str("<pressure>1</pressure>").is_err());
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait FromXmlEvents: Sized {
    #[doc(hidden)]
    const IS_OPTION: bool = false;
    /// The local name that the document root must have, or `None` to accept any name.
    ///
    /// The document methods and [`Self::decoder`] check this name.
    /// The subtree methods and nested fields do not check it.
    const ROOT_LOCAL: Option<&'static str> = None;
    /// The namespace URI that the document root must have, or `None` to accept any namespace.
    ///
    /// The same methods that check [`Self::ROOT_LOCAL`] check this namespace.
    const ROOT_NAMESPACE: Option<&'static str> = None;

    /// Creates the mapping state for one element.
    ///
    /// The state receives the events of one element, from its start tag to its end tag.
    /// It does not check the element name.
    /// The other methods of the trait build on this method.
    /// A manual implementation must supply only this method.
    fn element_state() -> impl ElementState<Self>;

    /// Creates a decoder for a complete document, with the default [`Limits`].
    ///
    /// Use a decoder when your code receives events one at a time, for example from a network session.
    /// The decoder checks the root name against [`Self::ROOT_LOCAL`] and [`Self::ROOT_NAMESPACE`].
    /// See [`Decoder`] for the push loop.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut decoder = u32::decoder();
    /// let mut reader = StringEventReader::from_str("<count>42</count>");
    /// while let Some(event) = reader.next_event() {
    ///     if decoder.push(&event?).is_err() {
    ///         break;
    ///     }
    /// }
    /// assert_eq!(decoder.finish()?, 42);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    fn decoder() -> Decoder<Self, impl ElementState<Self>> {
        Decoder::new(Self::element_state(), Limits::default(), true)
    }

    /// Creates a decoder for a complete document, with the limits that you supply.
    #[must_use]
    fn decoder_with_limits(limits: Limits) -> Decoder<Self, impl ElementState<Self> + use<Self>> {
        Decoder::new(Self::element_state(), limits, true)
    }

    /// Creates a decoder for exactly one element, with the default [`Limits`].
    ///
    /// The decoder accepts no document boundary events and does not check the root name.
    /// Use it for an element inside a larger stream.
    #[must_use]
    fn element_decoder() -> ElementDecoder<Self, impl ElementState<Self>> {
        ElementDecoder::new(Self::element_state(), Limits::default())
    }

    /// Creates a decoder for exactly one element, with the limits that you supply.
    #[must_use]
    fn element_decoder_with_limits(
        limits: Limits,
    ) -> ElementDecoder<Self, impl ElementState<Self> + use<Self>> {
        ElementDecoder::new(Self::element_state(), limits)
    }

    /// Reads one complete document from an event reader that you configure.
    ///
    /// The method reads events until the reader ends or an error occurs.
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    /// Use this method when you need reader options that the string helpers do not accept.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str("<enabled>true</enabled>");
    /// assert!(bool::from_events(&mut reader)?);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first parser or mapping error unchanged.
    /// Also returns an error if the document is incomplete or the root name does not match.
    fn from_events<'a>(reader: &mut (impl EventReader<'a> + ?Sized)) -> Result<Self, Error> {
        Self::from_events_with_limits(reader, Limits::default())
    }

    /// Reads one complete document from an event reader, with the limits that you supply.
    ///
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Errors
    ///
    /// Returns the first parser, mapping, or limit error unchanged.
    fn from_events_with_limits<'a>(
        reader: &mut (impl EventReader<'a> + ?Sized),
        limits: Limits,
    ) -> Result<Self, Error> {
        let mut decoder = Self::decoder_with_limits(limits);
        while let Some(event) = reader.next_event() {
            match event {
                Ok(event) => {
                    if decoder.push(&event).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    decoder.fail(error);
                    break;
                }
            }
        }
        decoder.finish()
    }

    /// Reads one element that starts at the next event of the reader.
    ///
    /// The method stops at the end tag of that element.
    /// It does not read the rest of the document, so you can continue to use the reader.
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Examples
    ///
    /// Read the two `price` children of an `order` element:
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str(
    ///     "<order><price>5</price><price>7</price></order>",
    /// );
    /// reader.next_event().transpose()?; // The start of the document.
    /// reader.next_event().transpose()?; // The start tag of `order`.
    /// let first = u32::read_element(&mut reader)?;
    /// let second = u32::read_element(&mut reader)?;
    /// assert_eq!(first + second, 12);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first input or mapping error unchanged.
    /// Also returns an error if the input ends before the end tag, or if no element follows.
    fn read_element<'a>(reader: &mut (impl EventReader<'a> + ?Sized)) -> Result<Self, Error> {
        Self::read_element_with_limits(reader, Limits::default())
    }

    /// Reads one element that starts at the next event, with the limits that you supply.
    ///
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Errors
    ///
    /// Returns the first input, mapping, or limit error unchanged.
    fn read_element_with_limits<'a>(
        reader: &mut (impl EventReader<'a> + ?Sized),
        limits: Limits,
    ) -> Result<Self, Error> {
        let mut decoder = Self::element_decoder_with_limits(limits);
        {
            let start = reader
                .next_event()
                .transpose()?
                .ok_or_else(|| Error::mapping("missing mapped element"))?;
            if decoder.push(&start).is_err() {
                return decoder.finish();
            }
        }
        while !decoder.is_complete() {
            match reader.next_event() {
                Some(Ok(event)) => {
                    if decoder.push(&event).is_err() {
                        break;
                    }
                }
                Some(Err(error)) => {
                    decoder.fail(error);
                    break;
                }
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The recorded mutant polls an exhausted reader forever while the element is incomplete.")]
                None => break,
            }
        }
        decoder.finish()
    }

    /// Reads a value from a complete UTF-8 document, without a document tree.
    ///
    /// The method uses the default [`ReadOptions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    ///
    /// let values = Vec::<u32>::from_xml_str("<list><item>1</item><item>2</item></list>")?;
    /// assert_eq!(values, [1, 2]);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parser error, a mapping error, or an error for an incomplete document.
    fn from_xml_str(input: impl AsRef<str>) -> Result<Self, Error> {
        Self::from_xml_str_with_options(input, &ReadOptions::default())
    }

    /// Reads a value from a complete UTF-8 document, with the parser options and limits that you supply.
    ///
    /// # Examples
    ///
    /// A mapping limit stops a list that has too many items:
    ///
    /// ```
    /// use exemel::serialization::{Error, FromXmlEvents, Limit, Limits, ReadOptions};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let options = ReadOptions::new().with_limits(Limits::default().with_collection_entries(2));
    /// let xml = "<list><item>1</item><item>2</item><item>3</item></list>";
    /// let Err(error) = Vec::<u32>::from_xml_str_with_options(xml, &options) else {
    ///     return Err("the limit did not stop the list".into());
    /// };
    /// assert!(matches!(
    ///     error.cause(),
    ///     Error::LimitExceeded { limit: Limit::CollectionEntries, .. }
    /// ));
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first parser or mapping error, including an error in XML after the root element.
    /// Also returns an error if the reader options do not resolve namespaces,
    /// do not expand entities, or enable recovery.
    fn from_xml_str_with_options(
        input: impl AsRef<str>,
        options: &ReadOptions,
    ) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        Self::from_events_with_limits(
            &mut StringEventReader::from_str_with_options(input.as_ref(), options.reader_options()),
            *options.limits(),
        )
    }

    /// Reads a value from complete encoded XML bytes, without a document tree.
    ///
    /// The method accepts the encodings that [`ByteReader`] supports.
    /// It uses the default [`ReadOptions`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    ///
    /// let xml = b"<?xml version='1.0' encoding='ISO-8859-1'?><city>Z\xfcrich</city>";
    /// assert_eq!(String::from_bytes(xml)?, "Z\u{fc}rich");
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding, parser, or mapping error, or an error for an incomplete document.
    fn from_bytes(input: impl AsRef<[u8]>) -> Result<Self, Error> {
        Self::from_bytes_with_options(input, &ReadOptions::default())
    }

    /// Reads a value from complete encoded XML bytes, with the parser options and limits that you supply.
    ///
    /// The method does not load external resources.
    /// If the document requests one, for example an external entity, the method returns an error.
    /// To answer resource requests, use [`Self::from_byte_chunks`] with a reader that you configure.
    ///
    /// # Errors
    ///
    /// Returns the first encoding, parser, or mapping error unchanged.
    /// Also returns an error for a resource request, or for reader options that are not normalized.
    fn from_bytes_with_options(
        input: impl AsRef<[u8]>,
        options: &ReadOptions,
    ) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        let input = input.as_ref();
        if input.len() <= options.reader_options().max_document_size()
            && let Some(text) = crate::reader::encoding::borrow_complete_utf8(
                input,
                options.reader_options().declaration_limit(),
            )
        {
            let reader_options = options.reader_options().with_max_document_size(
                // #[gamma::skip(expr.decrement, tag = "equivalent", reason = "This complete UTF-8 slice was already length checked. Rust slices are at most isize::MAX bytes, below both usize::MAX and usize::MAX minus one; other parser limits remain unchanged.")]
                usize::MAX,
            );
            return Self::from_events_with_limits(
                &mut StringEventReader::from_str_with_options(text, &reader_options),
                *options.limits(),
            );
        }
        Self::from_byte_chunks(
            ByteReader::with_options(options.reader_options()),
            [input],
            *options.limits(),
            |request| {
                request.fail(
                    crate::Error::invalid_state(Position::START)
                        .with_context("resource requests require a caller-supplied handler"),
                )
            },
        )
    }

    /// Reads a value from byte chunks, with a reader and a resource handler that you supply.
    ///
    /// An empty chunk does not end the input. The method ends the input after the last chunk.
    /// The method drains every push operation and the final operation of the reader.
    /// The handler must answer or fail each resource request.
    /// If the handler leaves a request unanswered, parsing stops with an error.
    /// For resources that arrive asynchronously, drive a [`ByteReader`] and a [`Decoder`] yourself.
    /// The reader must resolve namespaces, expand entities, and disable recovery.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::{FromXmlEvents, Limits};
    /// use exemel::stream::ByteReader;
    ///
    /// let chunks = [b"<count>4".as_slice(), b"", b"2</count>"];
    /// let count = u32::from_byte_chunks(
    ///     ByteReader::new(), chunks, Limits::default(),
    ///     |request| { request.unavailable(); Ok(()) },
    /// )?;
    /// assert_eq!(count, 42);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first parser, resource handler, or mapping error unchanged.
    /// Also returns an error for an incomplete document.
    fn from_byte_chunks(
        reader: ByteReader,
        chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
        limits: Limits,
        resource: impl FnMut(ResourceRequest<'_>) -> crate::Result<()>,
    ) -> Result<Self, Error> {
        super::loading::decode_byte_chunks(
            reader,
            chunks,
            Self::decoder_with_limits(limits),
            resource,
        )
    }

    /// Reads a value from a blocking input source, without a document tree.
    ///
    /// The method reads the source in blocks and does not load it into one buffer.
    /// You can pass `&mut source` to keep ownership of the source.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::FromXmlEvents;
    ///
    /// let input = std::io::Cursor::new(b"<port>8080</port>");
    /// assert_eq!(u16::from_reader(input)?, 8080);
    /// # Ok::<(), exemel::serialization::Error>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an I/O, parser, or mapping error, including an error in XML after the root element.
    #[cfg(feature = "std")]
    fn from_reader(source: impl io::Read) -> Result<Self, Error> {
        Self::from_reader_with_options(source, &ReadOptions::default())
    }

    /// Reads a value from a blocking input source, with the parser options and limits that you supply.
    ///
    /// For an event reader that you configure, use [`Self::from_events_with_limits`].
    /// You can pass `&mut source` to keep ownership of the source.
    ///
    /// # Errors
    ///
    /// Returns the first I/O, parser, or mapping error unchanged.
    /// Also returns an error for reader options that are not normalized.
    #[cfg(feature = "std")]
    fn from_reader_with_options(
        source: impl io::Read,
        options: &ReadOptions,
    ) -> Result<Self, Error> {
        options.reader_options().check_normalized()?;
        Self::from_events_with_limits(
            &mut IoEventReader::from_reader_with_options(source, options.reader_options()),
            *options.limits(),
        )
    }
}
