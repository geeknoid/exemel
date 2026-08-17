//! A reusable compiled XSD schema for instance validation.

use crate::CompilationStep;
use crate::dom::Navigator;
use crate::xsd::schema_compiler::SchemaCompiler;
use crate::xsd::validate::schema::Schema as CompiledSchema;
use crate::xsd::validate::{Psvi, ValidationErrors};
use crate::xsd::{CompilationError, SchemaOptions};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

/// A compiled XSD schema that validates any number of documents.
///
/// Create a schema with [`Self::compile`] or [`Self::compile_with_options`]. Answer each
/// [`DocumentRequest`](crate::compile::DocumentRequest) until the step is
/// [`CompilationStep::Complete`](crate::compile::CompilationStep::Complete). Then keep the schema
/// and reuse it for every document, because compilation costs much more than validation.
///
/// Validation borrows the document and does not change it. The schema keeps no values or type
/// annotations from earlier validations. Validation never loads schema documents. To use the
/// schema location hints of a document, pass them with [`SchemaOptions::with_hints`] when you
/// compile. A schema is `Send + Sync`, so many threads can validate with it at the same time.
/// See the [module documentation](crate::xsd) for the supported features and the limits.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::Schema;
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="title" type="xs:string"/>
/// </xs:schema>"#;
/// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
///     .into_result()?;
///
/// // Compile once, then validate many documents.
/// for (xml, valid) in [("<title>Dune</title>", true), ("<title><b/></title>", false)] {
///     let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
///     assert_eq!(schema.validate(&document)?.is_valid(), valid);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
/// Clones share compiled models and keep their validation limits independent.
#[derive(Debug, Clone)]
pub struct Schema {
    pub(super) inner: CompiledSchema,
    /// The schema-correctness problems (UPA, `final`, substitution groups), which depend only on
    /// the schema. Computed once here so validating N documents does not recompute them N times.
    schema_errors: Arc<Vec<String>>,
}

// Compiles only while `Schema` is `Send + Sync`.
const _: &(dyn Send + Sync) = &None::<Schema>;

impl Schema {
    /// Parses decoded XML text and validates it with this schema.
    ///
    /// Uses a temporary read-only document and default parsing limits.
    /// Encoding declarations do not reinterpret decoded text.
    /// Schema violations appear in the returned report; use [`Self::validate_bytes`]
    /// when the input is raw encoded bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="label" type="xs:NCName"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse_str(xsd)?)?.into_result()?;
    ///
    /// // Use `validate_str` for already-decoded text and `validate_bytes` for encoded bytes.
    /// assert!(schema.validate_str("<label>café</label>")?.is_valid());
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><label>caf\xe9</label>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    ///
    /// // Schema violations are `Ok` reports; malformed XML is an `Err`.
    /// let report = schema.validate_str("<label>not valid</label>")?;
    /// assert!(!report.is_valid());
    /// assert!(!report.findings().is_empty());
    /// assert!(schema.validate_str("<label>unclosed").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a parsing, document-capacity, or assessment error.
    pub fn validate_str(
        &self,
        input: impl AsRef<str>,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        let document = crate::dom::ReadOnlyDocument::parse_str(input)?;
        self.validate(&document)
    }

    /// Parses encoded XML bytes and validates them with this schema.
    ///
    /// Uses a temporary read-only document. Encoding detection and default parsing limits
    /// match [`crate::stream::ByteReader`]. Schema violations appear in the returned report;
    /// use [`Self::validate_str`] when the input is already decoded Rust text.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="label" type="xs:NCName"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse_str(xsd)?)?.into_result()?;
    ///
    /// // Non-UTF-8 bytes are decoded before validation; decoded text uses `validate_str`.
    /// let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><label>caf\xe9</label>";
    /// assert!(schema.validate_bytes(latin1)?.is_valid());
    /// assert!(schema.validate_str("<label>café</label>")?.is_valid());
    ///
    /// // Schema violations appear in the report; invalid byte sequences return `Err`.
    /// let report = schema.validate_bytes(b"<label>not valid</label>")?;
    /// assert!(!report.is_valid());
    /// assert!(!report.findings().is_empty());
    /// assert!(schema.validate_bytes(b"<label>\xff</label>").is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an encoding, parsing, document-capacity, or assessment error.
    pub fn validate_bytes(
        &self,
        input: impl AsRef<[u8]>,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        let document = crate::dom::ReadOnlyDocument::parse_bytes(input)?;
        self.validate(&document)
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    pub(crate) fn model_vector_slack(&self) -> [usize; 7] {
        let mut stats = crate::xsd::validate::model_vector_slack(&self.inner);
        stats[0] +=
            (self.schema_errors.capacity() - self.schema_errors.len()) * size_of::<String>();
        stats[4] += 1;
        stats
    }

    /// Returns this schema with a new work limit for each validation.
    ///
    /// The default limit is 10,000,000 units. One document validation shares the limit between
    /// all `XPath` expressions, `pattern` facet matching, and content model searches. `XPath`
    /// expressions charge node visits, generated items, and materialized bytes. Each validation
    /// starts with the full limit, also when you reuse the schema or a workspace. XML parsing
    /// limits are separate.
    ///
    /// Identity constraints also charge field evaluation, value copies, and tuple comparisons
    /// against this work limit. Their cumulative storage has separate byte and entry limits;
    /// see [`Self::with_max_identity_tuple_bytes`] and [`Self::with_max_identity_tuple_entries`].
    ///
    /// # Examples
    ///
    /// If a validation uses up the limit, it stops with
    /// [`AssessmentError::Processing`](super::AssessmentError::Processing):
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{AssessmentError, Schema};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="code"><xs:simpleType><xs:restriction base="xs:string">
    ///     <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
    ///   </xs:restriction></xs:simpleType></xs:element>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?
    ///     .with_max_validation_work(1);
    /// assert_eq!(schema.max_validation_work(), 1);
    ///
    /// let document = ReadOnlyDocument::parse(StringEventReader::from_str("<code>AB-12</code>"))?;
    /// assert!(matches!(schema.validate(&document), Err(AssessmentError::Processing(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_max_validation_work(mut self, limit: u64) -> Self {
        self.inner.validation_work_limit = limit;
        self
    }

    /// Returns the work limit for each validation.
    ///
    /// See [`Self::with_max_validation_work`].
    #[must_use]
    pub fn max_validation_work(&self) -> u64 {
        self.inner.validation_work_limit
    }

    /// Sets the cumulative identity-tuple storage allowance per validation (default: 16 MiB).
    /// Includes temporary values, field storage, and membership indexes. Released storage is
    /// not refunded. Exceeding the allowance returns a resource-limit failure before copying.
    #[must_use]
    pub fn with_max_identity_tuple_bytes(mut self, limit: usize) -> Self {
        self.inner.identity_tuple_bytes = limit;
        self
    }

    /// Returns the cumulative identity-tuple byte allowance.
    #[must_use]
    pub fn max_identity_tuple_bytes(&self) -> usize {
        self.inner.identity_tuple_bytes
    }

    /// Sets the cumulative identity tuple, field, and index entry allowance (default: 100,000).
    /// Exceeding it returns a resource-limit failure before allocating.
    #[must_use]
    pub fn with_max_identity_tuple_entries(mut self, limit: usize) -> Self {
        self.inner.identity_tuple_entries = limit;
        self
    }

    /// Returns the cumulative identity tuple, field, and index entry allowance.
    #[must_use]
    pub fn max_identity_tuple_entries(&self) -> usize {
        self.inner.identity_tuple_entries
    }

    /// Starts compiling an XSD schema document with the default [`SchemaOptions`].
    ///
    /// The compiler takes ownership of the document, so the document must not borrow local
    /// data. The document can be a [`ReadOnlyDocument`](crate::dom::ReadOnlyDocument) or any
    /// other navigator. The result is a [`CompilationStep`](crate::compile::CompilationStep).
    /// It is `Complete` with the schema, or `Document` with a request for a referenced schema
    /// document. Answer each request with
    /// [`DocumentRequest::provide`](crate::compile::DocumentRequest::provide),
    /// [`DocumentRequest::unavailable`](crate::compile::DocumentRequest::unavailable), or
    /// [`DocumentRequest::fail`](crate::compile::DocumentRequest::fail). Each answer returns the
    /// next step. If you drop a request, compilation stops and releases its documents. Each
    /// answer can use a different navigator type.
    ///
    /// The compiler resolves each reference against the base URI of the schema that contains it.
    /// The base URI comes from [`Navigator::base_uri`], inherited `xml:base`, and external
    /// entity origins. If no base URI is known, the `schemaLocation` text stays unchanged. A
    /// supplied document uses its own base URI, or the requested location if it has none. Its
    /// references resolve against that URI.
    ///
    /// The compiler asks for each distinct location once. It asks for sibling references before
    /// nested references, and for hints after the schema references. The compiler does no file
    /// or network access. The compilation limits count the main document. They measure UTF-8
    /// XML text, not the original encoded bytes.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationStep;
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::Schema;
    ///
    /// let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:include schemaLocation="child.xsd"/>
    /// </xs:schema>"#;
    /// let child = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="item" type="xs:string"/>
    /// </xs:schema>"#;
    ///
    /// let mut step = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(main))?)?;
    /// let schema = loop {
    ///     step = match step {
    ///         CompilationStep::Document(request) => {
    ///             assert_eq!(request.location(), "child.xsd");
    ///             request.provide(ReadOnlyDocument::parse(StringEventReader::from_str(child))?)?
    ///         }
    ///         CompilationStep::Complete(schema) => break schema,
    ///     };
    /// };
    ///
    /// let item = ReadOnlyDocument::parse(StringEventReader::from_str("<item>pen</item>"))?;
    /// assert!(schema.validate(&item)?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`CompilationError`] in these cases:
    ///
    /// - The schema breaks an XSD rule ([`CompilationError::Schema`]).
    /// - A compilation limit is exceeded ([`CompilationError::ResourceLimit`]).
    /// - The navigator cannot read the document ([`CompilationError::Navigator`]).
    ///
    /// The answer to a later request can also return these errors, because a later document can
    /// show more problems. Diagnostics hold a source location and a path only when they are
    /// known. Compilation from a navigator gives no byte positions.
    pub fn compile(
        doc: impl Navigator + Send + 'static,
    ) -> Result<CompilationStep<Self, CompilationError>, CompilationError> {
        Self::compile_with_options(doc, SchemaOptions::default())
    }

    /// Starts compiling an XSD schema document with your [`SchemaOptions`].
    ///
    /// The options select the XSD version, the pattern grammar, the hints, and the compilation
    /// limits. They do not configure XML parsing or document loading. Your application parses
    /// each document and decides how to answer each request. See [`Self::compile`] for the
    /// request steps and [`SchemaOptions`] for the defaults.
    ///
    /// # Examples
    ///
    /// A request limit of zero accepts a schema without references and rejects every request:
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{CompilationError, CompilationResource, Schema, SchemaOptions, SchemaVersion};
    ///
    /// let options = SchemaOptions::default()
    ///     .with_version(SchemaVersion::Xsd10)
    ///     .with_max_schema_requests(0);
    ///
    /// let standalone = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="item" type="xs:string"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(standalone))?;
    /// // The schema without references compiles.
    /// Schema::compile_with_options(source, options.clone())?.into_result()?;
    ///
    /// let with_include = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:include schemaLocation="types.xsd"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(with_include))?;
    /// let error = Schema::compile_with_options(source, options).err().ok_or("no error")?;
    /// assert!(matches!(
    ///     error,
    ///     CompilationError::ResourceLimit { resource: CompilationResource::SchemaRequests, .. }
    /// ));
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
        SchemaCompiler::with_options(doc, options)?.advance()
    }

    /// Wrap a freshly compiled schema, precomputing its schema-correctness errors.
    pub(super) fn new(
        inner: CompiledSchema,
        upa_prechecked: bool,
    ) -> Result<Self, CompilationError> {
        let schema_errors =
            crate::xsd::validate::schema_correctness_errors(&inner, upa_prechecked)?;
        Ok(Self {
            inner,
            schema_errors: Arc::new(schema_errors),
        })
    }

    /// Validates a document against this schema and returns a report.
    ///
    /// The method borrows the document and does not change it, so you can keep using the
    /// document afterward. The document can be any navigator, also a borrowed trait object. It
    /// does not need to be owned, `Send`, `Sync`, or `'static`. For text, bytes, or a reader,
    /// parse a document first. To validate without a document tree, compile a
    /// [`SchemaForStreaming`](super::SchemaForStreaming) instead. Its event methods work without
    /// `std`, and its byte methods need `std`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="item" type="xs:int"/>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let document = ReadOnlyDocument::parse(StringEventReader::from_str("<item>42</item>"))?;
    /// assert!(schema.validate(&document)?.is_valid());
    /// // The document is still available after validation.
    /// let item = document.document_element().ok_or("no root element")?;
    /// assert_eq!(item.local_name(), "item");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`AssessmentError::Processing`](super::AssessmentError::Processing) if a limit or
    /// an unsupported feature stops validation. A document that breaks the schema is not an
    /// error. It gives a report in which
    /// [`ValidationReport::is_valid`](super::ValidationReport::is_valid) returns `false`. A valid
    /// report does not mean complete W3C conformance. See the
    /// [supported features](crate::xsd#supported-xml-schema-features).
    pub fn validate(
        &self,
        doc: &(impl Navigator + ?Sized),
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        super::ValidationReport::from_assessment(crate::xsd::validate::check_instance_precomputed(
            &self.inner,
            &self.schema_errors,
            doc,
        ))
    }

    /// Validates a document and reuses the buffers in `workspace`.
    ///
    /// The workspace keeps the buffers for pattern matching and `xs:all` groups between calls.
    /// The findings and the document state stay local to this call. You can reuse the workspace
    /// after a valid, invalid, or failed validation, also with another schema. The method does
    /// no XML parsing.
    ///
    /// # Examples
    ///
    /// One workspace serves two schemas, one after the other:
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{Schema, ValidationWorkspace};
    ///
    /// let compile = |xsd: &str| -> Result<Schema, Box<dyn std::error::Error>> {
    ///     let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    ///     Ok(Schema::compile(source)?.into_result()?)
    /// };
    /// let numbers = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="value" type="xs:int"/></xs:schema>"#)?;
    /// let words = compile(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="value" type="xs:NCName"/></xs:schema>"#)?;
    ///
    /// let mut workspace = ValidationWorkspace::default();
    /// let document = ReadOnlyDocument::parse(StringEventReader::from_str("<value>12</value>"))?;
    /// assert!(numbers.validate_with_workspace(&document, &mut workspace)?.is_valid());
    /// assert!(!words.validate_with_workspace(&document, &mut workspace)?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::validate`].
    pub fn validate_with_workspace(
        &self,
        doc: &(impl Navigator + ?Sized),
        workspace: &mut super::ValidationWorkspace,
    ) -> Result<super::ValidationReport, super::AssessmentError> {
        super::ValidationReport::from_assessment(super::validate::check_instance_with_scratch(
            &self.inner,
            &self.schema_errors,
            doc,
            &mut workspace.scratch,
            &mut workspace.all_counts,
        ))
    }

    /// Validates a document and returns the schema type of each element and attribute.
    ///
    /// If the document is valid, [`ValidationReport::value`](super::ValidationReport::value)
    /// returns a [`Psvi`] value. Look up types in it with handles from this document. A handle
    /// from another document does not identify a node in the result. Keep the document unchanged
    /// while you read the annotations. The method does not change the document, does not add
    /// default values, and does not return every property of the W3C PSVI. See [`Psvi`] for the
    /// meaning of PSVI.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{Schema, TypeKind};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    ///     targetNamespace="urn:shop" xmlns="urn:shop" elementFormDefault="qualified">
    ///   <xs:element name="order" type="OrderType"/>
    ///   <xs:complexType name="OrderType">
    ///     <xs:sequence><xs:element name="total" type="xs:decimal"/></xs:sequence>
    ///     <xs:attribute name="id" type="xs:int"/>
    ///   </xs:complexType>
    /// </xs:schema>"#;
    /// let schema = Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?)?
    ///     .into_result()?;
    ///
    /// let xml = r#"<order xmlns="urn:shop" id="7"><total>9.50</total></order>"#;
    /// let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml))?;
    /// let report = schema.validate_psvi(&document)?;
    /// let annotations = report.value().ok_or("the order is not valid")?;
    ///
    /// let order = document.document_element().ok_or("no root element")?;
    /// let order_type = annotations.element_type(order.handle()).ok_or("no element type")?;
    /// assert_eq!(order_type.name.as_deref(), Some("OrderType"));
    /// assert_eq!(order_type.namespace.as_deref(), Some("urn:shop"));
    /// assert_eq!(order_type.kind, TypeKind::Complex);
    ///
    /// let id = order.first_attribute().ok_or("no attribute")?;
    /// let id_type = annotations.attribute_type(id.handle()).ok_or("no attribute type")?;
    /// assert_eq!(id_type.name.as_deref(), Some("int"));
    ///
    /// let invalid = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<order xmlns="urn:shop"/>"#))?;
    /// assert!(schema.validate_psvi(&invalid)?.value().is_none());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::validate`]. An invalid document gives a report without
    /// annotations.
    pub fn validate_psvi(
        &self,
        doc: &(impl Navigator + ?Sized),
    ) -> Result<super::ValidationReport<Psvi>, super::AssessmentError> {
        super::ValidationReport::from_assessment(
            crate::xsd::validate::check_instance_psvi_precomputed(
                &self.inner,
                &self.schema_errors,
                doc,
            ),
        )
    }

    pub(super) fn check_streaming(&self) -> Result<(), ValidationErrors> {
        crate::xsd::validate::stream::preflight(&self.inner, &self.schema_errors)
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
    use super::Schema;
    use crate::dom::ReadOnlyDocument as Document;
    use crate::stream::adapters::StringEventReader;
    use crate::xsd::CompilationError;
    #[cfg(all(feature = "std", feature = "internal-bench"))]
    use alloc::string::String;
    use alloc::sync::Arc;

    const PATTERN_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="codes"><xs:complexType><xs:sequence>
        <xs:element name="code" maxOccurs="unbounded"><xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
          </xs:restriction>
        </xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;

    fn compiled_pattern_schema() -> Schema {
        let step = crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(PATTERN_SCHEMA))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)
            .expect("pattern schema compiles");
        let crate::CompilationStep::Complete(schema) = step else {
            panic!("pattern schema has no references");
        };
        schema
    }

    #[test]
    fn con75_schema_clones_share_models_but_keep_validation_limits_independent() {
        let schema = compiled_pattern_schema();
        let limited = schema
            .clone()
            .with_max_validation_work(0)
            .with_max_identity_tuple_bytes(1)
            .with_max_identity_tuple_entries(2);
        assert!(schema.inner.shares_components(&limited.inner));
        let document = Document::parse(StringEventReader::from_str(
            "<codes><code>AB-12</code></codes>",
        ))
        .expect("document");
        assert!(schema.validate(&document).expect("validation").is_valid());
        limited
            .validate(&document)
            .expect_err("clone-local work limit");
        assert_ne!(schema.max_validation_work(), limited.max_validation_work());
        assert_ne!(
            schema.max_identity_tuple_bytes(),
            limited.max_identity_tuple_bytes()
        );
        assert_ne!(
            schema.max_identity_tuple_entries(),
            limited.max_identity_tuple_entries()
        );

        let source = Document::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="n" type="xs:int"/></xs:schema>"#,
        )).expect("schema");
        let streaming = crate::xsd::SchemaForStreaming::compile(source)
            .expect("compile")
            .into_result()
            .expect("complete");
        let limited = streaming.clone().with_max_validation_work(0);
        assert!(Arc::ptr_eq(&streaming.plans, &limited.plans));
        assert!(
            streaming
                .validate_reader(StringEventReader::from_str("<n>4</n>"))
                .expect("validation")
                .is_valid()
        );
        limited
            .validate_reader(StringEventReader::from_str("<n>4</n>"))
            .expect_err("clone-local streaming work limit");
        drop(streaming);
        assert!(
            !limited
                .with_max_validation_work(10_000)
                .validate_reader(StringEventReader::from_str("<n>x</n>"))
                .expect("validation")
                .is_valid()
        );
    }

    #[cfg(all(feature = "std", feature = "internal-bench"))]
    #[test]
    fn model_vector_slack_counts_the_schema_error_list_as_one_more_vector() {
        let mut schema = compiled_pattern_schema();
        Arc::get_mut(&mut schema.schema_errors)
            .expect("unique schema")
            .reserve(16);
        Arc::get_mut(&mut schema.schema_errors)
            .expect("unique schema")
            .push(String::from("fixture"));
        let model = crate::xsd::validate::model_vector_slack(&schema.inner);
        let errors =
            (schema.schema_errors.capacity() - schema.schema_errors.len()) * size_of::<String>();
        assert!(errors > 0);
        let stats = schema.model_vector_slack();
        assert_eq!(stats[0], model[0] + errors);
        assert_eq!(stats[4], model[4] + 1);
        assert_eq!(stats[1..4], model[1..4]);
        assert_eq!(stats[5..], model[5..]);
    }

    #[test]
    fn parsed_pattern_instances_preserve_validation_verdicts() {
        let schema = compiled_pattern_schema();
        for (instance, valid) in [
            ("<codes><code>AB-12</code><code>CD-34</code></codes>", true),
            ("<codes>\n  <code>AB-12</code>\n</codes>", true),
            ("<codes><code>AB-1!</code></codes>", false),
            (
                "<codes><code>AB-12</code><other>CD-34</other></codes>",
                false,
            ),
            (
                r#"<codes><code>AB-12</code><code id="unexpected">CD-34</code></codes>"#,
                false,
            ),
            ("<codes><code>AB-<![CDATA[12]]></code></codes>", true),
        ] {
            let doc = Document::parse(StringEventReader::from_str(instance)).unwrap();
            assert_eq!(
                schema
                    .validate(&doc)
                    .expect("assessment completed")
                    .into_result()
                    .is_ok(),
                valid,
                "{instance:?}"
            );
        }
    }
}
