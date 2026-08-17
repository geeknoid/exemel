//! Helpers shared by the Schematron integration tests.

#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::compile::CompilationStep;
use exemel::dom::{Navigator, ReadOnlyDocument, ReadOnlyDocument as Document};
use exemel::schematron::{CompilationError, Schematron};

use crate::schematron_collected::CollectValidation;
use exemel::schematron::SchematronForStreaming;
use exemel::schematron::SchematronForStreamingOptions;
use exemel::schematron::ValidationReport;
use exemel::stream::adapters::StringEventReader;

pub(crate) trait SourceAnswer {
    fn into_resolution(self) -> exemel::Result<Option<String>>;
}

impl SourceAnswer for Option<String> {
    fn into_resolution(self) -> exemel::Result<Option<String>> {
        Ok(self)
    }
}

impl SourceAnswer for exemel::Result<Option<String>> {
    fn into_resolution(self) -> exemel::Result<Option<String>> {
        self
    }
}

fn compile_document(
    doc: impl Navigator + Send + 'static,
    mut resolver: impl FnMut(&str) -> exemel::Result<Option<Document>>,
) -> Result<Schematron, CompilationError> {
    finish_compilation(Schematron::compile(doc)?, &mut resolver)
}

fn finish_compilation<T>(
    mut step: CompilationStep<T, CompilationError>,
    mut resolver: impl FnMut(&str) -> exemel::Result<Option<Document>>,
) -> Result<T, CompilationError> {
    loop {
        match step {
            CompilationStep::Complete(schema) => return Ok(schema),
            CompilationStep::Document(request) => {
                let answer = resolver(request.location());
                step = match answer {
                    Ok(Some(document)) => request.provide(document)?,
                    Ok(None) => request.unavailable()?,
                    Err(error) => request.fail(error)?,
                };
            }
        }
    }
}

pub(crate) fn compile_schema<R: SourceAnswer>(
    xml: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
) -> Result<Schematron, CompilationError> {
    compile_document(
        ReadOnlyDocument::parse(StringEventReader::from_str(xml.as_ref()))?,
        |href| {
            resolver(href)
                .into_resolution()?
                .map(|xml| ReadOnlyDocument::parse(StringEventReader::from_str(xml.as_ref())))
                .transpose()
        },
    )
}

pub(crate) fn compile_streaming_schema<R: SourceAnswer>(
    xml: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
) -> Result<SchematronForStreaming, CompilationError> {
    compile_streaming_schema_with_phase(xml, resolver, "#DEFAULT")
}

pub(crate) fn compile_streaming_schema_with_phase<R: SourceAnswer>(
    xml: impl AsRef<str>,
    resolver: impl Fn(&str) -> R,
    phase: impl AsRef<str>,
) -> Result<SchematronForStreaming, CompilationError> {
    let options = SchematronForStreamingOptions::new().with_phase(phase);
    finish_compilation(
        SchematronForStreaming::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(xml.as_ref()))?,
            options,
        )?,
        |href| {
            resolver(href)
                .into_resolution()?
                .map(|xml| ReadOnlyDocument::parse(StringEventReader::from_str(xml.as_ref())))
                .transpose()
        },
    )
}

pub(crate) fn validate_documents(
    schema: &Schematron,
    doc: &(dyn Navigator + Sync),
    phase: Option<&str>,
    resolver: impl Fn(&str) -> Option<String>,
) -> exemel::Result<ValidationReport> {
    use exemel::schematron::{ValidationItem, ValidationOptions};
    let options = ValidationOptions::new().with_phase(phase.unwrap_or("#DEFAULT"));
    let mut messages = Vec::new();
    for item in schema.validate_with_options(doc, options) {
        match item? {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => match resolver(request.location()) {
                Some(xml) => match ReadOnlyDocument::parse(StringEventReader::from_str(&xml)) {
                    Ok(doc) => request.provide(doc)?,
                    Err(error) => request.fail(error)?,
                },
                None => request.unavailable()?,
            },
        }
    }
    Ok(messages.into_iter().collect())
}

pub(crate) const ORDER_SCHEMA: &str = r#"<?xml version="1.0"?>
<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern>
    <rule context="order">
      <assert test="@id" id="order-id">An order must have an id attribute.</assert>
      <assert test="count(line) &gt;= 1">An order must have at least one line, but has <value-of select="count(line)"/>.</assert>
    </rule>
    <rule context="line">
      <report test="@qty = 0" role="warning">Line <name/> has zero quantity.</report>
    </rule>
  </pattern>
</schema>"#;

pub(crate) const SCH: &str = "http://purl.oclc.org/dsdl/schematron";

pub(crate) const SVRL_NS: &str = "http://purl.oclc.org/dsdl/svrl";

pub(crate) fn validate(schema: &str, xml: &str) -> ValidationReport {
    let sch = compile_schema(schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    sch.collect_validation(&doc).unwrap()
}

pub(crate) fn validate_with(sch: &Schematron, xml: &str) -> ValidationReport {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    sch.collect_validation(&doc).unwrap()
}
