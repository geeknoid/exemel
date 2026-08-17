//! Caller-fed encoded XML input.

use super::decode_buffer::DecodeBuffer;
use super::{
    AttributeDefaultDecl, DeclaredIdAttribute, PushReader, ReaderItems, ReaderOptions, XmlSpace,
};
use crate::{Error, Interner, Position, Result};

/// A reader session that parses encoded XML bytes that the caller pushes in chunks.
///
/// The reader does no I/O. The caller reads the bytes from any source and gives them to the
/// reader one chunk at a time. So the reader works in blocking code, in async code, and without
/// the `std` feature.
///
/// Use the reader in three steps:
///
/// 1. Call [`push`](Self::push) with the next chunk. It returns an operation, [`ReaderItems`].
/// 2. Call [`ReaderItems::next_item`] until it returns `None`.
/// 3. After the last chunk, call [`finish`](Self::finish) and drain that operation too.
///
/// The operation keeps the chunk until the operation ends. An empty chunk does not end the
/// input. If you drop an operation before it returns `None`, the reader cancels the session.
///
/// A chunk can end at any byte. The reader handles a split byte-order mark, character, XML
/// declaration, or tag. The reader decodes large chunks in bounded steps. It keeps decoded text
/// and unfinished constructs, not a decoded copy of the whole input chunk. It also keeps each
/// distinct name. [`ReaderOptions::with_max_distinct_names`] limits their number.
/// Each event borrows its names and text from the operation until the next call to `next_item`.
///
/// # Examples
///
/// Read a document in three chunks, one of them empty:
///
/// ```
/// use exemel::{model::EventKind, stream::{ByteReader, ReaderItem}};
/// let mut reader = ByteReader::new();
/// let mut names = Vec::new();
/// for chunk in [b"<r><it".as_slice(), b"", b"em/></r>"] {
///     let mut operation = reader.push(chunk)?;
///     while let Some(step) = operation.next_item() {
///         match step? {
///             ReaderItem::Event(event) => {
///                 if let EventKind::StartElement { name, .. } = event.kind() {
///                     names.push(name.local.to_owned());
///                 }
///             }
///             ReaderItem::Resource(request) => request.unavailable(),
///         }
///     }
/// }
/// let mut operation = reader.finish()?;
/// while let Some(step) = operation.next_item() {
///     if let ReaderItem::Resource(request) = step? {
///         request.unavailable();
///     }
/// }
/// assert_eq!(names, ["r", "item"]);
/// # Ok::<(), exemel::Error>(())
/// ```
#[derive(Debug)]
#[must_use = "finish the byte reader after draining all push operations"]
pub struct ByteReader {
    pub(super) reader: PushReader,
    pub(super) decoder: DecodeBuffer,
    pub(super) active: bool,
    pub(super) failure: Option<Error>,
}

impl Default for ByteReader {
    fn default() -> Self {
        Self::new()
    }
}

impl ByteReader {
    /// Creates a reader with the default configuration.
    ///
    /// The default configuration is [`ReaderOptions::default`]. The reader skips external
    /// resources and makes no resource requests.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::{ByteReader, ReaderItem};
    ///
    /// let mut reader = ByteReader::new();
    /// let mut events = 0;
    /// {
    ///     let mut operation = reader.push("<note/>")?;
    ///     while let Some(item) = operation.next_item() {
    ///         events += usize::from(matches!(item?, ReaderItem::Event(_)));
    ///     }
    /// }
    /// let mut operation = reader.finish()?;
    /// while let Some(item) = operation.next_item() {
    ///     events += usize::from(matches!(item?, ReaderItem::Event(_)));
    /// }
    /// assert_eq!(events, 4);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn new() -> Self {
        Self::with_options(&ReaderOptions::default())
    }

    /// Creates a reader with the given configuration.
    ///
    /// The reader copies the configuration, so the borrow ends when this function returns. The
    /// reader skips external resources and makes no resource requests.
    ///
    /// # Examples
    ///
    /// Stop a document that nests elements too deeply:
    ///
    /// ```
    /// use exemel::stream::{ByteReader, ReaderOptions};
    ///
    /// let options = ReaderOptions::default().with_max_depth(2);
    /// let mut reader = ByteReader::with_options(&options);
    /// let mut operation = reader.push("<a><b><c/></b></a>")?;
    /// let mut failure = None;
    /// while let Some(item) = operation.next_item() {
    ///     failure = item.err().or(failure);
    /// }
    /// assert!(failure.is_some_and(|error| error.is_depth_limit_exceeded()));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_options(options: &ReaderOptions) -> Self {
        // The decoder enforces the source-byte ceiling. Decoded UTF-8 has a different size.
        Self::from_parser(
            PushReader::with_options(options).with_source_size_checked_externally(),
            options,
        )
    }

    /// Creates a reader that asks the caller for external resources.
    ///
    /// When the document refers to an external DTD subset or an external entity, the operation
    /// returns [`ReaderItem::Resource`](crate::stream::ReaderItem::Resource). Answer the
    /// [`ResourceRequest`](crate::stream::ResourceRequest) before you call `next_item` again.
    /// The reader does not ask for the external subset when the configuration prohibits DTDs.
    /// [`ReaderOptions::max_resource_requests`] limits the number of requests.
    ///
    /// # Examples
    ///
    /// Give the reader the text of an external entity:
    ///
    /// ```
    /// use exemel::model::EventKind;
    /// use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
    ///
    /// let xml = r#"<!DOCTYPE note [<!ENTITY body SYSTEM "body.txt">]><note>&body;</note>"#;
    /// let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    /// let mut text = String::new();
    /// let mut operation = reader.push(xml)?;
    /// while let Some(item) = operation.next_item() {
    ///     match item? {
    ///         ReaderItem::Resource(request) if request.system_id() == "body.txt" => {
    ///             request.provide("Hello");
    ///         }
    ///         ReaderItem::Resource(request) => request.unavailable(),
    ///         ReaderItem::Event(event) => {
    ///             if let EventKind::Text(part) = event.kind() {
    ///                 text.push_str(part);
    ///             }
    ///         }
    ///     }
    /// }
    /// assert_eq!(text, "Hello");
    /// # Ok::<(), exemel::Error>(())
    /// ```
    pub fn with_resource_requests(options: &ReaderOptions) -> Self {
        Self::from_parser(
            PushReader::with_resource_requests(options).with_source_size_checked_externally(),
            options,
        )
    }

    fn from_parser(reader: PushReader, options: &ReaderOptions) -> Self {
        Self {
            reader,
            decoder: DecodeBuffer::new(options.max_document_size())
                .with_max_declaration_len(options.declaration_limit()),
            active: false,
            failure: None,
        }
    }

    /// Returns the configuration copied when this reader was created.
    #[must_use]
    pub const fn options(&self) -> &ReaderOptions {
        self.reader.options()
    }

    /// The names associated with this reader's events.
    #[must_use]
    pub(crate) fn interner(&self) -> &Interner {
        self.reader.interner()
    }

    /// Returns the `xml:space` setting in scope after the last event.
    ///
    /// An `xml:space="preserve"` attribute asks applications to keep all whitespace in the
    /// element. Call this method between operations, because an operation borrows the reader.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::model::XmlSpace;
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// {
    ///     let mut operation = reader.push(r#"<doc><code xml:space="preserve">"#)?;
    ///     while let Some(item) = operation.next_item() {
    ///         item?;
    ///     }
    /// }
    /// assert_eq!(reader.xml_space(), XmlSpace::Preserve);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn xml_space(&self) -> XmlSpace {
        self.reader.xml_space()
    }

    /// Inspect ID declarations without allocating a collection.
    pub(crate) fn raw_declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = DeclaredIdAttribute> + '_ {
        self.reader.declared_id_attributes()
    }

    /// Inspect default declarations without copying their text.
    pub(super) fn raw_attribute_defaults(&self) -> impl Iterator<Item = AttributeDefaultDecl<'_>> {
        self.reader.attribute_defaults()
    }

    /// Returns the `ID` attribute declarations that the reader found in the DTD so far.
    ///
    /// The items borrow their names from the reader, so nothing is copied. Call this method
    /// between operations, or use [`ReaderItems::declared_id_attributes`] during one.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// let xml = "<!DOCTYPE shelf [<!ATTLIST book code ID #REQUIRED>]><shelf/>";
    /// {
    ///     let mut operation = reader.push(xml)?;
    ///     while let Some(item) = operation.next_item() {
    ///         item?;
    ///     }
    /// }
    /// let id = reader.declared_id_attributes().next().ok_or("missing ID declaration")?;
    /// assert_eq!((id.element(), id.attribute()), ("book", "code"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn declared_id_attributes(
        &self,
    ) -> impl Iterator<Item = crate::model::DeclaredIdAttribute<'_>> {
        self.raw_declared_id_attributes()
            .map(|decl| crate::model::DeclaredIdAttribute::from_raw(decl, self.interner()))
    }

    /// Returns the default attribute values that the reader found in the DTD so far.
    ///
    /// The items borrow their names and values from the reader, so nothing is copied. Call this
    /// method between operations, or use [`ReaderItems::attribute_defaults`] during one.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// let xml = r#"<!DOCTYPE shelf [<!ATTLIST book lang CDATA "en">]><shelf/>"#;
    /// {
    ///     let mut operation = reader.push(xml)?;
    ///     while let Some(item) = operation.next_item() {
    ///         item?;
    ///     }
    /// }
    /// let default = reader.attribute_defaults().next().ok_or("missing default")?;
    /// assert_eq!((default.attribute(), default.value()), ("lang", "en"));
    /// # Ok(())
    /// # }
    /// ```
    pub fn attribute_defaults(
        &self,
    ) -> impl Iterator<Item = crate::model::AttributeDefaultDecl<'_>> {
        self.raw_attribute_defaults()
            .map(|decl| crate::model::AttributeDefaultDecl::from_raw(decl, self.interner()))
    }

    /// Returns the first error of the session, or `None` if no error occurred.
    ///
    /// The session keeps this error. Every later `push` or `finish` returns it again. A resource
    /// request that the caller dropped without an answer is also a failure.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// {
    ///     let mut operation = reader.push("<a></b>")?;
    ///     while let Some(item) = operation.next_item() {
    ///         if item.is_err() {
    ///             break;
    ///         }
    ///     }
    /// }
    /// assert!(reader.failure().is_some_and(|error| error.is_mismatched_end_tag()));
    /// # Ok::<(), exemel::Error>(())
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.failure.as_ref().or_else(|| self.reader.failure())
    }

    /// Returns an operation that parses the next chunk of encoded bytes.
    ///
    /// The chunk can be owned, such as a `Vec<u8>`, or borrowed, such as a `&[u8]` or a
    /// `&str`. An owned chunk moves into the operation, and a borrowed chunk stays borrowed until
    /// the operation ends. The operation retains that input chunk until it finishes, but decodes
    /// large chunks in bounded steps and compacts consumed text as you drain events. The decoded
    /// buffer therefore holds only the current decoding window and any unfinished construct, not
    /// a decoded copy of the whole input chunk.
    ///
    /// Drain the operation through `None` before you push the next chunk. An empty chunk does
    /// not end the input.
    ///
    /// # Examples
    ///
    /// Push an owned chunk:
    ///
    /// ```
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// let chunk: Vec<u8> = b"<note>Hi</note>".to_vec();
    /// let mut operation = reader.push(chunk)?;
    /// let mut items = 0;
    /// while let Some(item) = operation.next_item() {
    ///     item?;
    ///     items += 1;
    /// }
    /// assert_eq!(items, 4);
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// A borrowed chunk cannot change while its operation uses it:
    ///
    /// ```compile_fail,E0502
    /// use exemel::stream::ByteReader;
    /// let mut reader = ByteReader::new();
    /// let mut bytes = b"<r/>".to_vec();
    /// let mut operation = reader.push(&bytes).unwrap();
    /// bytes.clear();
    /// let _ = operation.next_item();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier operation failed. Returns a
    /// [`Cancelled`](crate::ErrorCategory::Cancelled) error if the caller dropped an earlier
    /// operation before it returned `None`. Parse errors appear while you drain the operation.
    pub fn push<B: AsRef<[u8]>>(&mut self, bytes: B) -> Result<ReaderItems<'_, B>> {
        self.check_ready()?;
        self.active = true;
        Ok(ReaderItems::push(self, bytes))
    }

    /// Returns an operation that ends the input and parses the rest of the document.
    ///
    /// This method takes the reader by value, so the session ends here. Drain the operation
    /// through `None`. The document is complete and well-formed only if no item is an error.
    ///
    /// # Examples
    ///
    /// Find a document that ends too early:
    ///
    /// ```
    /// use exemel::stream::ByteReader;
    ///
    /// let mut reader = ByteReader::new();
    /// {
    ///     let mut operation = reader.push("<note>Hi")?;
    ///     while let Some(item) = operation.next_item() {
    ///         item?;
    ///     }
    /// }
    /// let mut operation = reader.finish()?;
    /// let mut failure = None;
    /// while let Some(item) = operation.next_item() {
    ///     failure = item.err().or(failure);
    /// }
    /// assert!(failure.is_some());
    /// # Ok::<(), exemel::Error>(())
    /// ```
    ///
    /// A reader can finish only once:
    ///
    /// ```compile_fail,E0382
    /// use exemel::stream::ByteReader;
    /// let reader = ByteReader::new();
    /// let _ = reader.finish();
    /// let _ = reader.finish();
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the first error of the session if an earlier operation failed or the caller
    /// dropped one too early. Errors for a truncated encoding or incomplete XML appear while you
    /// drain the returned operation.
    pub fn finish(mut self) -> Result<ReaderItems<'static, [u8; 0]>> {
        self.check_ready()?;
        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dec10:4d11fff5f69a finish consumes the reader into an owned operation. The active flag is not consulted again until next_item clears it; dropping the unfinished owned operation still records cancellation.")]
        self.active =
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "Dec10:bde7af3e9d32 finish consumes the reader into an owned operation. The active flag is not consulted again until next_item clears it; dropping the unfinished owned operation still records cancellation.")]
        true;
        Ok(ReaderItems::finish(self))
    }

    pub(super) fn record_failure(&mut self, error: Error) -> Error {
        let first = self.failure().cloned().unwrap_or(error);
        self.failure = Some(first.clone());
        first
    }

    pub(super) fn cancel(&mut self) -> Error {
        self.record_failure(
            Error::cancelled(Position::START).with_context("reader operation was abandoned"),
        )
    }

    fn check_ready(&mut self) -> Result<()> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        if self.active {
            return Err(self.cancel());
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "std"))]
#[path = "../../tests/reader/support/split_matrix.rs"]
mod split_matrix;

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use super::*;

    #[test]
    fn name_capacity_error_is_retained_by_the_byte_reader() {
        let mut reader = ByteReader::new();
        let names = reader.interner().len();
        reader.reader.set_name_capacity_limits(names, usize::MAX);
        let error = {
            let mut operation = reader.push("<new/>").unwrap();
            let error = loop {
                match operation.next_item() {
                    Some(Ok(_)) => {}
                    Some(Err(error)) => break error,
                    None => panic!("full name storage must report an error"),
                }
            };
            assert!(operation.next_item().is_none());
            error
        };
        assert!(error.is_capacity_exceeded());
        assert_eq!(reader.failure(), Some(&error));
        assert_eq!(reader.push("").unwrap_err(), error);
        assert_eq!(reader.finish().unwrap_err(), error);
    }
}
