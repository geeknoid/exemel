//! Streaming XSD validation after a schema support check.

use crate::CompilationStep;
use crate::dom::Navigator;
use crate::reader::PushReader;
use crate::reader::decode_buffer::DecodeBuffer;
use crate::reader::encoding::borrow_complete_utf8;
use crate::stream::ReaderOptions;
use crate::stream::adapters::EventReader;
#[cfg(feature = "std")]
use crate::xsd::ByteValidator;
use crate::xsd::{CompilationError, Schema, SchemaOptions};
use alloc::sync::Arc;

/// A compiled XSD schema that validates XML without a document tree.
///
/// Create it with [`Self::compile`] before you read a document. It owns the compiled schema. It
/// validates any number of event streams or byte streams without a new support check. Event
/// validation works without `std`. Byte validation needs `std` and a new session for each
/// document.
///
/// Streaming validation supports a smaller part of XSD than [`Schema`]. [`Self::compile`] lists
/// that part. If a schema uses another construct, compilation fails. Validation never falls back
/// to document validation. Streaming validation gives no PSVI type annotations.
///
/// These rules apply to the instance documents:
///
/// - The `xsi:schemaLocation` and `xsi:noNamespaceSchemaLocation` hints have no effect.
/// - An `xsi:type` or `xsi:nil` attribute stops validation with an unsupported-feature error. It never changes or skips validation silently.
/// - A document type declaration or an unexpanded entity reference stops validation with an unsupported-feature error.
///
/// Identity constraints have these restrictions:
///
/// - A selector is `.` or a direct child name. A field is `.` or a direct attribute.
/// - Descendant, union, predicate, and child element fields are not supported.
/// - Qualified names use the namespace bindings of the constraint. Unprefixed selector names use `xpathDefaultNamespace`. Unprefixed attribute names have no namespace.
/// - A missing field makes a key invalid, but a `unique` or `keyref` tuple leaves the field out.
/// - Keys and pending references resolve when their activating element closes.
///
/// A `SchemaForStreaming` is `Send + Sync`, so many threads can validate with it at the same
/// time.
///
/// # Examples
///
/// If the schema needs constructs outside the streaming part, use [`Schema`]. For example, a
/// choice between child elements works with [`Schema`], but not with streaming validation:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{CompilationError, Schema, SchemaForStreaming};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="choice"><xs:complexType><xs:choice>
///     <xs:element name="a" type="xs:string"/>
///     <xs:element name="b" type="xs:string"/>
///   </xs:choice></xs:complexType></xs:element>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
/// let document = ReadOnlyDocument::parse(StringEventReader::from_str("<choice><a>yes</a></choice>"))?;
/// assert!(schema.validate(&document)?.is_valid());
///
/// let streaming = SchemaForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?);
/// assert!(matches!(streaming, Err(CompilationError::Streaming(_))));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Scoped threads can share one schema:
///
/// ```
/// use std::thread;
///
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::SchemaForStreaming;
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="n" type="xs:int"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = SchemaForStreaming::compile(source)?.into_result()?;
///
/// let from_worker = thread::scope(|scope| {
///     scope.spawn(|| schema.validate_reader(StringEventReader::from_str("<n>1</n>"))).join()
/// });
/// assert!(from_worker.map_err(|_| "the worker panicked")??.is_valid());
/// assert!(!schema.validate_reader(StringEventReader::from_str("<n>x</n>"))?.is_valid());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// Clones share compiled plans and keep their validation limits independent.
#[derive(Debug, Clone)]
pub struct SchemaForStreaming {
    pub(super) schema: Schema,
    pub(super) plans: Arc<super::validate::stream::Plans>,
}

impl SchemaForStreaming {
    /// Validates complete decoded XML text without building a document tree.
    ///
    /// Uses default parsing limits. Encoding declarations do not reinterpret the text.
    /// Schema violations appear in the returned report; use [`Self::validate_bytes`]
    /// when the input is raw encoded bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="label" type="xs:string"/>
    /// </xs:schema>"#;
    /// let schema = SchemaForStreaming::compile(ReadOnlyDocument::parse_str(xsd)?)?.into_result()?;
    ///
    /// // Use `validate_str` for decoded text and `validate_bytes` for encoded bytes.
    /// assert!(schema.validate_str("<label>café</label>")?.is_valid());
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><label>caf\xe9</label>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    ///
    /// // Schema violations are `Ok` reports; malformed XML returns `Err`.
    /// let report = schema.validate_str("<other>café</other>")?;
    /// assert!(!report.is_valid());
    /// assert!(!report.findings().is_empty());
    /// assert!(schema.validate_str("<label>unclosed").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing or assessment error. The streaming support restrictions still apply.
    pub fn validate_str(
        &self,
        input: impl AsRef<str>,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        let mut reader = crate::stream::adapters::StringEventReader::from_str(input.as_ref());
        let mut validator =
            super::validate::stream::EventValidator::native(&self.schema.inner, &self.plans);
        while let Some(event) = reader.next_raw_event() {
            validator.push(&event?, reader.interner())?;
        }
        validator.finish()
    }

    /// Validates complete encoded XML bytes without building a document tree.
    ///
    /// Encoding detection and default parsing limits match [`crate::stream::ByteReader`].
    /// Schema violations appear in the returned report. This method performs no I/O;
    /// use [`Self::validate_str`] when the input is already decoded Rust text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="label" type="xs:string"/>
    /// </xs:schema>"#;
    /// let schema = SchemaForStreaming::compile(ReadOnlyDocument::parse_str(xsd)?)?.into_result()?;
    ///
    /// // Non-UTF-8 bytes are decoded before validation; decoded text uses `validate_str`.
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><label>caf\xe9</label>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    /// assert!(schema.validate_str("<label>café</label>")?.is_valid());
    ///
    /// // Schema violations appear in the report; invalid byte sequences return `Err`.
    /// let report = schema.validate_bytes(b"<other>caf\xc3\xa9</other>")?;
    /// assert!(!report.is_valid());
    /// assert!(!report.findings().is_empty());
    /// assert!(schema.validate_bytes(b"<label>\xff</label>").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding, parsing, or assessment error. The streaming restrictions still apply.
    pub fn validate_bytes(
        &self,
        input: impl AsRef<[u8]>,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        let input = input.as_ref();
        let options = ReaderOptions::default();
        if let Some(text) = borrow_complete_utf8(input, options.declaration_limit()) {
            return self.validate_str(text);
        }
        let mut reader = PushReader::with_options(&options).with_source_size_checked_externally();
        let mut decoder = DecodeBuffer::new(options.max_document_size())
            .with_max_declaration_len(options.declaration_limit());
        let mut validator =
            super::validate::stream::EventValidator::native(&self.schema.inner, &self.plans);
        let mut drive = |decoder: &mut DecodeBuffer,
                         complete: bool|
         -> Result<(), super::AssessmentError> {
            while let Some(event) = reader.next_event_without_resources(decoder.text(), complete)? {
                validator.push(&event, reader.interner())?;
            }
            let consumed = reader.consumed();
            reader.release_consumed(decoder.text(), consumed);
            decoder.drain_consumed(consumed, reader.line_base());
            Ok(())
        };
        for part in input.chunks(
            // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, tag = "equivalent", reason = "Streaming byte decoding and incremental event parsing produce identical results for any positive chunk size.")]
            8192,
        ) {
            decoder.push_bytes(part)?;
            drive(&mut decoder, false)?;
        }
        decoder.finish()?;
        drive(&mut decoder, true)?;
        validator.finish()
    }

    /// Returns this schema with a new work limit for each validation session.
    ///
    /// The default limit is 10,000,000 units. One session shares the limit between all pushes.
    /// Events, attribute values, character data, and `pattern` facet matching use it. XML
    /// parsing limits are separate. The streaming part of XSD has no `XPath` assertions or type
    /// alternatives.
    ///
    /// # Examples
    ///
    /// If a session uses up the limit, it stops with
    /// [`AssessmentError::Processing`](super::AssessmentError::Processing):
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{AssessmentError, SchemaForStreaming};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?
    ///     .into_result()?
    ///     .with_max_validation_work(4);
    /// assert_eq!(schema.max_validation_work(), 4);
    ///
    /// let result = schema.validate_reader(StringEventReader::from_str("<n>12345</n>"));
    /// assert!(matches!(result, Err(AssessmentError::Processing(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_max_validation_work(mut self, limit: u64) -> Self {
        self.schema = self.schema.with_max_validation_work(limit);
        self
    }

    /// Returns the work limit for each validation session.
    ///
    /// See [`Self::with_max_validation_work`].
    #[must_use]
    pub fn max_validation_work(&self) -> u64 {
        self.schema.max_validation_work()
    }

    /// Sets the cumulative identity-tuple byte allowance (default: 16 MiB).
    /// Includes temporary values and indexes; released storage is not refunded.
    #[must_use]
    pub fn with_max_identity_tuple_bytes(mut self, limit: usize) -> Self {
        self.schema = self.schema.with_max_identity_tuple_bytes(limit);
        self
    }

    /// Returns the cumulative identity-tuple byte allowance.
    #[must_use]
    pub fn max_identity_tuple_bytes(&self) -> usize {
        self.schema.max_identity_tuple_bytes()
    }

    /// Sets the cumulative identity tuple, field, and index entry allowance (default: 100,000).
    #[must_use]
    pub fn with_max_identity_tuple_entries(mut self, limit: usize) -> Self {
        self.schema = self.schema.with_max_identity_tuple_entries(limit);
        self
    }

    /// Returns the cumulative identity tuple, field, and index entry allowance.
    #[must_use]
    pub fn max_identity_tuple_entries(&self) -> usize {
        self.schema.max_identity_tuple_entries()
    }

    /// Validates all events from an event reader and returns a report.
    ///
    /// The method reads to the end of the input and then finishes validation. It builds no
    /// document tree. It stops at the first reader error or assessment error. The method works
    /// without `std`.
    ///
    /// The reader must give namespace-resolved events with expanded entities, without parser
    /// recovery. The events must include `StartDocument` and `EndDocument`. Configure parsing
    /// limits on the reader, because this method cannot read them. For strings, use
    /// [`StringEventReader::from_str`](crate::stream::adapters::StringEventReader::from_str).
    /// With `std`, use `IoEventReader::from_file` or `IoEventReader::from_reader` for blocking
    /// byte sources. You can pass a reader by value or through `&mut`, also as a trait object.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let valid = schema.validate_reader(StringEventReader::from_str("<n>42</n>"))?;
    /// assert!(valid.is_valid());
    /// let invalid = schema.validate_reader(StringEventReader::from_str("<n>many</n>"))?;
    /// assert!(!invalid.is_valid());
    /// assert!(!invalid.findings().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`AssessmentError::Parse`](super::AssessmentError::Parse) if the reader fails, or
    /// if the XML is incomplete or has content after the root element. Returns
    /// [`AssessmentError::Processing`](super::AssessmentError::Processing) if a limit or an
    /// unsupported feature stops validation. A document that breaks the schema gives a report,
    /// not an error.
    pub fn validate_reader<'a>(
        &self,
        mut reader: impl EventReader<'a>,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        let mut validator = self.validate_events();
        while let Some(event) = reader.next_event() {
            validator.push(&event?)?;
        }
        validator.finish()
    }

    fn from_schema(schema: Schema) -> Result<Self, CompilationError> {
        schema
            .check_streaming()
            .map_err(CompilationError::Streaming)?;
        let plans = super::validate::stream::Plans::new(&schema.inner);
        Ok(Self {
            schema,
            plans: Arc::new(plans),
        })
    }

    /// Starts compiling an XSD schema document for streaming validation.
    ///
    /// The streaming part of XSD covers these constructs:
    ///
    /// - The atomic types `string`, `token`, `boolean`, `integer`, `int`, and `decimal`, with their supported facets.
    /// - Declared attributes.
    /// - Direct sequences that are not ambiguous.
    /// - Restricted identity constraints. See [`SchemaForStreaming`] for the rules.
    ///
    /// Other constructs need document validation with [`Schema`]. Answer each document request
    /// as for [`Schema::compile`], until the step is `Complete`. The streaming support check runs
    /// before the compiler returns the finished schema.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{CompilationError, SchemaForStreaming};
    ///
    /// let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:include schemaLocation="types.xsd"/>
    /// </xs:schema>"#;
    /// let types = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n"><xs:simpleType><xs:restriction base="xs:int">
    ///     <xs:minInclusive value="1"/>
    ///   </xs:restriction></xs:simpleType></xs:element>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(main))?;
    /// let CompilationStep::Document(request) = SchemaForStreaming::compile(source)? else {
    ///     return Err("expected a request for types.xsd".into());
    /// };
    /// let types = ReadOnlyDocument::parse(StringEventReader::from_str(types))?;
    /// let schema = request.provide(types)?.into_result()?;
    /// assert!(schema.validate_reader(StringEventReader::from_str("<n>42</n>"))?.is_valid());
    /// assert!(!schema.validate_reader(StringEventReader::from_str("<n>0</n>"))?.is_valid());
    ///
    /// // The `xs:date` type is outside the streaming part of XSD.
    /// let dates = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="day" type="xs:date"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(dates))?;
    /// assert!(matches!(SchemaForStreaming::compile(source), Err(CompilationError::Streaming(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Schema::compile`]. If the schema uses a construct outside the
    /// streaming part, it returns [`CompilationError::Streaming`] before you read any document.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, SchemaOptions::default())
    }

    /// Starts compiling an XSD schema document for streaming validation with your options.
    ///
    /// The [`SchemaOptions`] select the schema rules and the compilation limits. They do not
    /// configure document parsing or the loading of schema documents. See [`Self::compile`] for
    /// the supported part of XSD.
    ///
    /// # Examples
    ///
    /// The lenient pattern grammar accepts `{,3}` as "zero to three times":
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{RegexProfile, SchemaForStreaming, SchemaOptions};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="code"><xs:simpleType><xs:restriction base="xs:string">
    ///     <xs:pattern value="[0-9]{,3}"/>
    ///   </xs:restriction></xs:simpleType></xs:element>
    /// </xs:schema>"#;
    /// let options = SchemaOptions::default().with_regex_profile(RegexProfile::Lenient);
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile_with_options(source, options)?.into_result()?;
    ///
    /// assert!(schema.validate_reader(StringEventReader::from_str("<code>12</code>"))?.is_valid());
    /// assert!(!schema.validate_reader(StringEventReader::from_str("<code>1234</code>"))?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::compile`].
    pub fn compile_with_options(
        doc: impl Navigator + Send + 'static,
        options: SchemaOptions,
    ) -> Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Schema::compile_with_options(doc, options)?.try_map(Self::from_schema)
    }

    /// Starts a session that validates XML events one at a time.
    ///
    /// The session builds no document tree. Push each event with [`EventValidator::push`], from
    /// `StartDocument` to `EndDocument`. Then call [`EventValidator::finish`] to get the report.
    /// Configure parsing limits on the code that produces the events. See [`EventValidator`] for
    /// an example.
    ///
    /// [`EventValidator`]: super::EventValidator
    /// [`EventValidator::push`]: super::EventValidator::push
    /// [`EventValidator::finish`]: super::EventValidator::finish
    pub fn validate_events(&self) -> super::EventValidator<'_> {
        super::EventValidator::new(self)
    }

    /// Starts an event session that reuses the pattern buffers in `workspace`.
    ///
    /// The session borrows the workspace until it finishes or you drop it. After the session
    /// ends, the workspace keeps only buffer capacity, not document state. This is also true
    /// after a failure or a drop. The capacity grows to fit the largest pattern until you call
    /// [`ValidationWorkspace::clear`](super::ValidationWorkspace::clear). The event rules are the
    /// same as for [`Self::validate_events`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{SchemaForStreaming, ValidationWorkspace};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="code"><xs:simpleType><xs:restriction base="xs:string">
    ///     <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
    ///   </xs:restriction></xs:simpleType></xs:element>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let mut workspace = ValidationWorkspace::default();
    /// for (xml, valid) in [("<code>AB-12</code>", true), ("<code>ab-12</code>", false)] {
    ///     let mut validator = schema.validate_events_with_workspace(&mut workspace);
    ///     let mut reader = StringEventReader::from_str(xml);
    ///     while let Some(event) = reader.next_event() {
    ///         validator.push(&event?)?;
    ///     }
    ///     assert_eq!(validator.finish()?.is_valid(), valid);
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// One workspace cannot serve two active sessions:
    ///
    /// ```compile_fail,E0499
    /// use exemel::xsd::{SchemaForStreaming, ValidationWorkspace};
    ///
    /// fn simultaneous(schema: &SchemaForStreaming, workspace: &mut ValidationWorkspace) {
    ///     let first = schema.validate_events_with_workspace(workspace);
    ///     let second = schema.validate_events_with_workspace(workspace);
    ///     drop((first, second));
    /// }
    /// ```
    pub fn validate_events_with_workspace<'a>(
        &'a self,
        workspace: &'a mut super::ValidationWorkspace,
    ) -> super::EventValidator<'a> {
        super::EventValidator::with_workspace(self, workspace)
    }

    /// Starts a session that validates XML byte chunks (`std`).
    ///
    /// Push each chunk with [`ByteValidator::push`]. After the last chunk, call
    /// [`ByteValidator::finish`]. A successful `push` is not a result for the whole document, so
    /// `finish` is required. The session uses the default [`ReaderOptions`]. To set parsing
    /// options and limits, use [`Self::byte_validator_with_options`]. This method reads no input.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let mut validator = schema.byte_validator();
    /// validator.push(b"<n>4")?;
    /// // An application can wait for the next chunk here.
    /// validator.push(b"2</n>")?;
    /// assert!(validator.finish()?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "std")]
    pub fn byte_validator(&self) -> ByteValidator<'_> {
        ByteValidator::with_options(self, ReaderOptions::default())
    }

    /// Starts a byte session that reuses the pattern buffers in `workspace` (`std`).
    ///
    /// Parser buffers and document state stay in the session. When the session finishes, fails,
    /// or is dropped, the workspace keeps its pattern buffer capacity. Call
    /// [`ValidationWorkspace::clear`](super::ValidationWorkspace::clear) to release that
    /// capacity. The input rules are the same as for [`Self::byte_validator`].
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{SchemaForStreaming, ValidationWorkspace};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let mut workspace = ValidationWorkspace::default();
    /// for chunk in [b"<n>1</n>", b"<n>2</n>"] {
    ///     let mut validator = schema.byte_validator_with_workspace(&mut workspace);
    ///     validator.push(chunk)?;
    ///     assert!(validator.finish()?.is_valid());
    /// }
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[cfg(feature = "std")]
    pub fn byte_validator_with_workspace<'a>(
        &'a self,
        workspace: &'a mut super::ValidationWorkspace,
    ) -> ByteValidator<'a> {
        ByteValidator::with_workspace(self, ReaderOptions::default(), workspace)
    }

    /// Starts a byte session with your parsing options that reuses the buffers in `workspace` (`std`).
    ///
    /// The session borrows the workspace until it finishes or you drop it. See
    /// [`Self::byte_validator_with_options`] for the accepted options and
    /// [`Self::byte_validator_with_workspace`] for the workspace rules.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::byte_validator_with_options`].
    #[cfg(feature = "std")]
    pub fn byte_validator_with_options_and_workspace<'a>(
        &'a self,
        options: &ReaderOptions,
        workspace: &'a mut super::ValidationWorkspace,
    ) -> crate::Result<ByteValidator<'a>> {
        options.check_normalized()?;
        Ok(ByteValidator::with_workspace(self, *options, workspace))
    }

    /// Starts a byte session with your XML parsing options and limits (`std`).
    ///
    /// The options configure the XML parser. They do not change the schema rules, the streaming
    /// part of XSD, or the [`SchemaOptions`] of the compilation. A document type declaration and
    /// an unexpanded entity reference stay unsupported. For event validation, configure your
    /// event reader instead.
    ///
    /// # Examples
    ///
    /// If a document is larger than the size limit, the session stops with an error:
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::ReaderOptions;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="note" type="xs:string"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let options = ReaderOptions::default().with_max_document_size(16);
    /// let mut validator = schema.byte_validator_with_options(&options)?;
    /// assert!(validator.push(b"<note>This note is too long.</note>").is_err());
    /// // After a failure, `finish` returns the same error.
    /// assert!(validator.finish().is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an [`Error`](crate::Error) before any input if the options turn off namespaces,
    /// ask for entity reference events, or turn on parser recovery.
    #[cfg(feature = "std")]
    pub fn byte_validator_with_options(
        &self,
        options: &ReaderOptions,
    ) -> crate::Result<ByteValidator<'_>> {
        options.check_normalized()?;
        Ok(ByteValidator::with_options(self, *options))
    }
}

#[cfg(test)]
mod tests {
    use super::SchemaForStreaming;
    use crate::dom::ReadOnlyDocument;

    #[test]
    fn validate_bytes_non_utf8_chunks_completion_and_work_limit_errors() {
        let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#;
        let schema =
            SchemaForStreaming::compile(ReadOnlyDocument::parse_str(xsd).expect("schema parses"))
                .expect("compile step succeeds")
                .into_result()
                .expect("schema compiles");

        let mut large = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r>".to_vec();
        large.extend(core::iter::repeat_n(b'a', 9_000));
        large.push(0xe9);
        large.extend_from_slice(b"</r>");
        assert!(
            schema
                .validate_bytes(&large)
                .expect("large document validates")
                .is_valid()
        );

        let truncated = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r>";
        let _ = schema
            .validate_bytes(truncated)
            .expect_err("truncated input fails");

        let unclosed_comment = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r/><!--";
        let _ = schema
            .validate_bytes(unclosed_comment)
            .expect_err("unclosed comment fails");

        let tiny = schema.with_max_validation_work(1);
        let small = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><r>ok</r>";
        let _ = tiny
            .validate_bytes(small)
            .expect_err("exhausted work budget fails");
    }
}
