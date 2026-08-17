//! Caller-fed XSD instance validation without a document tree.

use crate::reader::event_input::EventInput;
use crate::stream::ReaderOptions;
use crate::xsd::{AssessmentError, EventValidator, SchemaForStreaming};
use core::fmt;

/// A session that validates XML bytes, one chunk at a time, without a document tree.
///
/// Get a session from [`SchemaForStreaming::byte_validator`] or one of the other
/// `byte_validator_*` methods. Use one session for each document. Push each chunk of bytes as it
/// arrives. Then call [`Self::finish`] at the end of the input to get the [`ValidationReport`].
/// The session does no I/O. Between two pushes, your code can wait for the next chunk without
/// a blocked reader thread.
///
/// The session finds the encoding in the same way as [`IoEventReader`]. A chunk can end at any
/// byte. It can split a character, a byte order mark, the XML declaration, or a tag.
///
/// # The verdict
///
/// - A successful push means only that the bytes so far did not fail. It is not a verdict.
/// - Call [`Self::finish`] at the end of the input. An empty chunk does not end the input.
/// - If you drop the session, the document gets no verdict.
/// - After an error, the session cannot continue. Each later call returns the same error.
/// - A schema violation is not an error. It appears in the report from [`Self::finish`].
///
/// # Memory
///
/// The session keeps no document tree, but its memory use is not constant. Large chunks,
/// incomplete XML, deep nesting, long values, and many distinct names all use memory. Identity
/// constraints also keep their keys and the references that are not resolved yet. Set the parse
/// limits with [`SchemaForStreaming::byte_validator_with_options`].
///
/// The session does not support external DTDs or entities that it cannot expand. This type needs
/// the `std` feature. It is `Send` but not `Sync`.
///
/// # Examples
///
/// Chunks of one byte split the XML declaration, every tag, and the two bytes of `ü`:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::SchemaForStreaming;
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="city" type="xs:string"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = SchemaForStreaming::compile(source)?.into_result()?;
///
/// let input = r#"<?xml version="1.0" encoding="UTF-8"?><city>Zürich</city>"#;
/// let mut session = schema.byte_validator();
/// for chunk in input.as_bytes().chunks(1) {
///     session.push(chunk)?;
/// }
/// assert!(session.finish()?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`SchemaForStreaming::byte_validator`]: crate::xsd::SchemaForStreaming::byte_validator
/// [`SchemaForStreaming::byte_validator_with_options`]: crate::xsd::SchemaForStreaming::byte_validator_with_options
/// [`ValidationReport`]: crate::xsd::ValidationReport
/// [`IoEventReader`]: crate::stream::adapters::IoEventReader
#[must_use = "finish is required for a validation verdict"]
pub struct ByteValidator<'a> {
    input: EventInput,
    events: EventValidator<'a>,
    failure: Option<AssessmentError>,
}

impl fmt::Debug for ByteValidator<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ByteValidator")
            .field("input", &self.input)
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

impl<'a> ByteValidator<'a> {
    pub(super) fn with_options(checked: &'a SchemaForStreaming, options: ReaderOptions) -> Self {
        Self {
            input: EventInput::new(options),
            events: EventValidator::native(checked),
            failure: None,
        }
    }

    pub(super) fn with_workspace(
        checked: &'a SchemaForStreaming,
        options: ReaderOptions,
        workspace: &'a mut super::ValidationWorkspace,
    ) -> Self {
        Self {
            input: EventInput::new(options),
            events: EventValidator::native_with_workspace(checked, workspace),
            failure: None,
        }
    }

    /// Validates the next chunk of XML bytes. The chunk can end at any byte.
    ///
    /// The session decodes UTF-8, UTF-16, and the other encodings that [`IoEventReader`]
    /// accepts. It keeps the bytes of an incomplete character until the next chunk or
    /// [`Self::finish`]. Malformed XML can fail before the end of the input. A schema violation
    /// does not fail the push. It appears in the final report.
    ///
    /// An empty chunk does not end the input. Call [`Self::finish`] even after an empty chunk.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="count" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let mut session = schema.byte_validator();
    /// session.push(b"<count>")?;
    /// session.push(b"")?;
    /// // The value is not an int, but each push succeeds.
    /// session.push(b"many</count>")?;
    /// assert!(!session.finish()?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`AssessmentError::Parse`] when the bytes cannot be decoded or parsed. Returns
    /// [`AssessmentError::Processing`] when a limit runs out or the input uses an unsupported
    /// feature. After an error, the session cannot continue. Each later push returns the first
    /// error again and uses no input.
    ///
    /// [`IoEventReader`]: crate::stream::adapters::IoEventReader
    pub fn push(&mut self, chunk: impl AsRef<[u8]>) -> Result<(), AssessmentError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = self.input.push(chunk.as_ref(), |event, names| {
            self.events.push_raw(event, names)
        });
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    /// Ends the input and returns the validation report of the document.
    ///
    /// This method checks that the XML is complete and that no required content is missing. It
    /// consumes the session, so you cannot push more chunks.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{AssessmentError, SchemaForStreaming};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="city" type="xs:string"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// // The input stops in the middle of the two bytes of `ü`.
    /// let mut session = schema.byte_validator();
    /// session.push(b"<city>Z\xC3")?;
    /// assert!(matches!(session.finish(), Err(AssessmentError::Parse(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of an earlier failed push. Returns [`AssessmentError::Parse`] when the
    /// bytes cannot be decoded or parsed, for example when the input ends in a character or an
    /// element. Returns [`AssessmentError::Processing`] when a limit runs out or the input uses an
    /// unsupported feature. Content that is not valid or missing gives a report, not an error.
    pub fn finish(mut self) -> Result<super::ValidationReport, AssessmentError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.input
            .finish(|event, names| self.events.push_raw(event, names))?;
        self.events.finish()
    }
}
