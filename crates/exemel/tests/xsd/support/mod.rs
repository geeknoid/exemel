#![expect(clippy::panic, reason = "test code")]
//! Assertions shared by the XSD integration test binaries.
//!
//! Each file under `tests/` compiles as its own crate, so this module is
//! included by every binary that needs it rather than linked once.

#![expect(dead_code, reason = "each test binary uses a subset of these helpers")]

use core::result;
use exemel::compile::CompilationStep;
use exemel::compile::DocumentRequest;
use exemel::dom::{
    Navigator, ParserItem, ReadOnlyByteParser as ByteParser, ReadOnlyDocument,
    ReadOnlyDocument as Document, ReadOnlyEventParser as EventParser,
};
use exemel::stream::adapters::EventReader;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaForStreaming;
use exemel::xsd::{
    AssessmentError, CompilationError, Schema, SchemaOptions, ValidationErrorCategory,
    ValidationErrors,
};
use exemel::{Error as TestErrorSource, Result};
#[cfg(feature = "std")]
use std::io;
#[cfg(feature = "std")]
use std::path::Path;

#[path = "error.rs"]
mod test_xsd_error;
pub(crate) use test_xsd_error::TestXsdError;

pub(crate) fn parse_chunks(
    mut parser: ByteParser,
    chunks: impl IntoIterator<Item = impl AsRef<[u8]>>,
) -> Result<Document> {
    for chunk in chunks {
        let mut operation = parser.push(chunk)?;
        while let Some(item) = operation.next_item() {
            match item? {
                ParserItem::Resource(request) => request.unavailable(),
                _ => panic!("push must not complete the document"),
            }
        }
    }
    finish(parser)
}

pub(crate) fn finish(parser: ByteParser) -> Result<Document> {
    let mut completion = parser.finish()?;
    let ParserItem::Complete(doc) = completion.next_item().expect("document completion")? else {
        panic!("unexpected resource request");
    };
    assert!(completion.next_item().is_none());
    Ok(doc)
}

pub(crate) fn parse_events<'a>(events: &mut impl EventReader<'a>) -> Result<Document> {
    let mut parser = EventParser::new()?;
    while let Some(event) = events.next_event() {
        parser.push(&event?)?;
    }
    let mut completion = parser.finish()?;
    let ParserItem::Complete(doc) = completion.next_item().expect("document completion")? else {
        panic!("unexpected resource request");
    };
    assert!(completion.next_item().is_none());
    Ok(doc)
}

pub(crate) trait ValidateLoadedDocument {
    fn validate_loaded_document<N: Navigator>(
        &self,
        doc: Result<N>,
    ) -> result::Result<(), AssessmentError>;
}

impl ValidateLoadedDocument for Schema {
    fn validate_loaded_document<N: Navigator>(
        &self,
        doc: Result<N>,
    ) -> result::Result<(), AssessmentError> {
        let doc = doc.map_err(AssessmentError::Parse)?;
        self.validate(&doc)?
            .into_result()
            .map_err(AssessmentError::Processing)
    }
}

pub(crate) trait SchemaAnswer {
    fn into_document(self) -> Result<Option<Document>>;
}

impl SchemaAnswer for Option<String> {
    fn into_document(self) -> Result<Option<Document>> {
        self.map(|text| ReadOnlyDocument::parse(StringEventReader::from_str(&text)))
            .transpose()
    }
}

impl SchemaAnswer for Result<Option<String>> {
    fn into_document(self) -> Result<Option<Document>> {
        self?.into_document()
    }
}

#[track_caller]
pub(crate) fn request(
    step: CompilationStep<Schema, CompilationError>,
) -> DocumentRequest<'static, CompilationStep<Schema, CompilationError>, CompilationError> {
    match step {
        CompilationStep::Document(request) => request,
        CompilationStep::Complete(_) => panic!("expected a schema document request"),
    }
}

#[track_caller]
pub(crate) fn resolve<T, R: SchemaAnswer>(
    mut step: CompilationStep<T, CompilationError>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<T, CompilationError> {
    loop {
        match step {
            CompilationStep::Document(request) => {
                let answer = resolver(request.location()).into_document();
                step = match answer {
                    Ok(Some(doc)) => request.provide(doc),
                    Ok(None) => request.unavailable(),
                    Err(error) => request.fail(error),
                }?;
            }
            CompilationStep::Complete(schema) => return Ok(schema),
        }
    }
}

pub(crate) fn compile_str<R: SchemaAnswer>(
    input: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(
        ReadOnlyDocument::parse(StringEventReader::from_str(input.as_ref()))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)?,
        resolver,
    )
}

pub(crate) fn compile_streaming_str<R: SchemaAnswer>(
    input: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<SchemaForStreaming, CompilationError> {
    resolve(
        SchemaForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
            input.as_ref(),
        ))?)?,
        resolver,
    )
}

pub(crate) fn compile_streaming_str_with_options<R: SchemaAnswer>(
    input: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<SchemaForStreaming, CompilationError> {
    resolve(
        SchemaForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(input.as_ref()))?,
            options.clone(),
        )?,
        resolver,
    )
}

pub(crate) fn compile_str_with_options<R: SchemaAnswer>(
    input: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        ReadOnlyDocument::parse(StringEventReader::from_str(input.as_ref()))
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?,
        resolver,
    )
}

pub(crate) fn compile_slice<R: SchemaAnswer>(
    input: impl AsRef<[u8]>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_chunks(ByteParser::new()?, [input])
            .map_err(CompilationError::from)
            .and_then(Schema::compile)?,
        resolver,
    )
}

pub(crate) fn compile_slice_with_options<R: SchemaAnswer>(
    input: impl AsRef<[u8]>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_chunks(ByteParser::new()?, [input])
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?,
        resolver,
    )
}

pub(crate) fn compile_document<N: Navigator + Send + Sync + 'static, R: SchemaAnswer>(
    input: N,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(Schema::compile(input)?, resolver)
}

pub(crate) fn compile_document_with_options<
    N: Navigator + Send + Sync + 'static,
    R: SchemaAnswer,
>(
    input: N,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        Schema::compile_with_options(input, options.clone())?,
        resolver,
    )
}

pub(crate) fn compile_events<'a, R: SchemaAnswer>(
    events: &mut impl EventReader<'a>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_events(events)
            .map_err(CompilationError::from)
            .and_then(Schema::compile)?,
        resolver,
    )
}

pub(crate) fn compile_events_with_options<'a, R: SchemaAnswer>(
    events: &mut impl EventReader<'a>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_events(events)
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?,
        resolver,
    )
}

#[cfg(feature = "std")]
pub(crate) fn compile_reader<R: SchemaAnswer>(
    reader: impl io::Read,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_events(&mut IoEventReader::from_reader(reader))
            .map_err(CompilationError::from)
            .and_then(Schema::compile)?,
        resolver,
    )
}

#[cfg(feature = "std")]
pub(crate) fn compile_reader_with_options<R: SchemaAnswer>(
    reader: impl io::Read,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        parse_events(&mut IoEventReader::from_reader(reader))
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?,
        resolver,
    )
}

#[cfg(feature = "std")]
pub(crate) fn compile_file<R: SchemaAnswer>(
    path: impl AsRef<Path>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<Schema, CompilationError> {
    resolve(
        IoEventReader::from_file(path)
            .and_then(ReadOnlyDocument::parse)
            .map_err(CompilationError::from)
            .and_then(Schema::compile)?,
        resolver,
    )
}

#[cfg(feature = "std")]
pub(crate) fn compile_file_with_options<R: SchemaAnswer>(
    path: impl AsRef<Path>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<Schema, CompilationError> {
    resolve(
        IoEventReader::from_file(path)
            .and_then(ReadOnlyDocument::parse)
            .map_err(CompilationError::from)
            .and_then(|document| Schema::compile_with_options(document, options.clone()))?,
        resolver,
    )
}

/// Compile a schema for a single instance when the test exercises validation rather than reuse.
#[track_caller]
pub(crate) fn compile_and_validate<R: SchemaAnswer>(
    schema: impl AsRef<str>,
    xml: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
) -> result::Result<(), TestXsdError> {
    compile_str(schema, resolver)
        .map_err(TestXsdError::Schema)?
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            xml.as_ref(),
        )))
        .map_err(TestXsdError::from)
}

/// Render each validation finding separately without losing diagnostic boundaries.
#[track_caller]
pub(crate) fn invalid_messages(error: impl Into<TestXsdError>) -> Vec<String> {
    match error.into() {
        TestXsdError::Invalid(errors) => errors.iter().map(ToString::to_string).collect(),
        other => panic!("expected validation findings, got {other:?}"),
    }
}

/// Asserts that `xml` is valid against `schema`.
#[track_caller]
pub(crate) fn ok(schema: &str, xml: &str) {
    let r = compile_and_validate(schema, xml, |_| None);
    assert!(r.is_ok(), "expected valid: {xml}; got {r:?}");
}

/// Asserts that `xml` is rejected by `schema`.
#[track_caller]
pub(crate) fn bad(schema: &str, xml: &str) {
    bad_instance(schema, xml);
}

/// Asserts schema compilation fails with the expected schema diagnostic.
#[track_caller]
pub(crate) fn bad_schema(schema: &str, expected: &str) {
    let error = compile_str(schema, |_| None).expect_err("expected invalid schema");
    assert!(
        matches!(error, CompilationError::Schema(_)),
        "expected schema diagnostics; got {error:?}"
    );
    assert!(
        error.to_string().contains(expected),
        "expected {expected:?}; got {error}"
    );
}

/// Asserts rejection of an instance, not a failure to compile its valid schema.
#[track_caller]
pub(crate) fn bad_instance(schema: &str, xml: &str) {
    invalid_findings(compile_and_validate(schema, xml, |_| None));
}

#[track_caller]
pub(crate) fn is_invalid_instance(error: TestXsdError) -> bool {
    invalid_findings(Err::<(), _>(error));
    true
}

#[track_caller]
pub(crate) fn is_schema_error(error: TestXsdError) -> bool {
    let TestXsdError::Schema(CompilationError::Schema(diagnostics)) = error else {
        panic!("expected schema compilation diagnostics; got {error:?}");
    };
    assert!(!diagnostics.is_empty(), "expected schema diagnostics");
    true
}

/// Asserts that `xml` is rejected by `schema` with a `category` finding at `path`.
#[track_caller]
pub(crate) fn bad_with(schema: &str, xml: &str, category: ValidationErrorCategory, path: &str) {
    rejected_with(compile_and_validate(schema, xml, |_| None), category, path);
}

/// Asserts that a validation `result` rejects the instance with a `category` finding at `path`.
#[track_caller]
pub(crate) fn rejected_with<E: Into<TestXsdError>>(
    result: result::Result<(), E>,
    category: ValidationErrorCategory,
    path: &str,
) {
    let errors = invalid_findings(result);
    assert!(
        errors
            .iter()
            .any(|error| error.category() == category && error.path() == Some(path)),
        "expected a finding of category {category:?} at {path}; got {errors:?}"
    );
}

/// The findings of a rejected instance. A resource-limit or unsupported-feature abort is not a
/// validity verdict, so it fails the assertion.
#[track_caller]
pub(crate) fn invalid_findings<E: Into<TestXsdError>>(
    result: result::Result<(), E>,
) -> ValidationErrors {
    let error = result
        .map_err(Into::into)
        .expect_err("expected invalid instance");
    let TestXsdError::Invalid(errors) = error else {
        panic!("expected instance validation findings; got {error:?}");
    };
    assert!(
        !errors.iter().any(|error| matches!(
            error.category(),
            ValidationErrorCategory::ResourceLimit | ValidationErrorCategory::UnsupportedFeature
        )),
        "expected a validity verdict, not an operational abort; got {errors:?}"
    );
    errors
}

pub(crate) const ORDER_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="order">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="id" type="xs:positiveInteger"/>
        <xs:element name="note" type="xs:string" minOccurs="0"/>
        <xs:element name="item" maxOccurs="unbounded">
          <xs:complexType>
            <xs:sequence>
              <xs:element name="sku" type="xs:string"/>
              <xs:element name="qty" type="xs:int"/>
            </xs:sequence>
            <xs:attribute name="priority" type="xs:string" use="required"/>
          </xs:complexType>
        </xs:element>
      </xs:sequence>
      <xs:attribute name="currency" type="Currency"/>
    </xs:complexType>
  </xs:element>
  <xs:simpleType name="Currency">
    <xs:restriction base="xs:string">
      <xs:enumeration value="USD"/>
      <xs:enumeration value="EUR"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#;

pub(crate) fn order_errors(xml: &str) -> Vec<String> {
    match compile_and_validate(ORDER_SCHEMA, xml, |_| None) {
        Ok(()) => panic!("expected invalid, but validation passed"),
        Err(e) => invalid_messages(e),
    }
}

pub(crate) fn order_ok(xml: &str) {
    let r = compile_and_validate(ORDER_SCHEMA, xml, |_| None);
    assert!(r.is_ok(), "expected valid, got {r:?}");
}

pub(crate) fn complete(step: CompilationStep<Schema, CompilationError>) -> Schema {
    let CompilationStep::Complete(schema) = step else {
        panic!("expected automatic schema completion");
    };
    schema
}

#[track_caller]
pub(crate) fn compile_and_validate_configured<R: SchemaAnswer>(
    xsd: impl AsRef<str>,
    xml: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
    options: &SchemaOptions,
) -> result::Result<(), TestXsdError> {
    compile_str_with_options(xsd, resolver, options)
        .map_err(TestXsdError::Schema)?
        .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            xml.as_ref(),
        )))
        .map_err(TestXsdError::from)
}

#[expect(clippy::unwrap_used, reason = "test code")]
pub(crate) fn messages(xsd: &str, xml: &str) -> Vec<String> {
    invalid_messages(compile_and_validate(xsd, xml, |_| None).unwrap_err())
}

pub(crate) fn identity_schema(base: &str, attribute: bool) -> String {
    let declaration = if attribute {
        format!(r#"<xs:complexType><xs:attribute name="a" type="xs:{base}"/></xs:complexType>"#)
    } else {
        format!(r#"<xs:simpleType><xs:restriction base="xs:{base}"/></xs:simpleType>"#)
    };
    let field = if attribute { "@a" } else { "." };
    wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="v" maxOccurs="unbounded">{declaration}</xs:element>
        </xs:sequence></xs:complexType><xs:unique name="u">
        <xs:selector xpath="v"/><xs:field xpath="{field}"/></xs:unique></xs:element>"#
    ))
}

pub(crate) fn wrap_in_schema(body: &str) -> String {
    format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
}

/// Build a schema whose single `v` element carries `pattern` as its `xs:pattern` facet.
pub(crate) fn schema_with_pattern(pattern: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="v">
            <xs:simpleType>
              <xs:restriction base="xs:string">
                <xs:pattern value="{pattern}"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:element>
        </xs:schema>"#
    )
}

/// Build a schema whose single `v` element restricts `ty` with `facets`.
pub(crate) fn schema_with_type(ty: &str, facets: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:simpleType><xs:restriction base="{ty}">{facets}</xs:restriction></xs:simpleType>
  </xs:element>
</xs:schema>"#
    )
}
