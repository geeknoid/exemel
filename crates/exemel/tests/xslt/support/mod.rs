//! Helpers shared by the modules of the `xslt` integration test target.

#[cfg(feature = "std")]
pub(crate) mod streaming;

use std::cell::RefCell;

use exemel::compile::CompilationStep;
use exemel::dom::{Document, Navigator};
use exemel::xslt::{
    CompilationError, Stylesheet, StylesheetOptions, TransformationItem, TransformationOptions,
};
use exemel::{ErrorCategory, Result};

use crate::xslt_collected::CollectTransform as _;
use core::result;
use exemel::Error;
use exemel::Position;
#[cfg(feature = "std")]
use exemel::stream::adapters::EventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::DocTransformer;
#[cfg(feature = "std")]
use exemel::xslt::OutputFormat;
#[cfg(feature = "std")]
use exemel::xslt::StreamingTransformationOptions;
#[cfg(feature = "std")]
use exemel::xslt::StylesheetForStreaming;
use std::env;
#[cfg(feature = "std")]
use std::io;
use std::process;

#[cfg(feature = "std")]
pub(crate) trait StreamingWriter {
    fn write_events<'a>(
        &self,
        reader: &mut (impl EventReader<'a> + ?Sized),
        format: Option<OutputFormat>,
        writer: &mut (impl io::Write + ?Sized),
    ) -> Result<()>;
}

#[cfg(feature = "std")]
impl StreamingWriter for StylesheetForStreaming {
    fn write_events<'a>(
        &self,
        reader: &mut (impl EventReader<'a> + ?Sized),
        format: Option<OutputFormat>,
        writer: &mut (impl io::Write + ?Sized),
    ) -> Result<()> {
        let memory = bytesbuf::mem::GlobalPool::new();
        let options = format.map_or_else(StreamingTransformationOptions::default, |format| {
            StreamingTransformationOptions::new().with_output_format(format)
        });
        let mut session = self.transform_events_with_options(&options, &memory)?;
        while let Some(event) = reader.next_event() {
            let event = event?;
            for chunk in session.push(&event)? {
                let TransformationItem::Output(bytes) = chunk? else {
                    continue;
                };
                for (slice, _) in bytes.slices() {
                    writer.write_all(slice).map_err(|error| {
                        Error::invalid_encoding(Position::START).with_context(error.to_string())
                    })?;
                }
            }
        }
        session.finish()
    }
}

/// Unwraps the original error, or keeps the category of a budget failure such as
/// [`CompilationError::ResourceLimit`].
pub(crate) fn compilation_error(error: CompilationError) -> Error {
    match error {
        CompilationError::Streaming(error)
        | CompilationError::Stylesheet { error, .. }
        | CompilationError::Loading { error, .. } => error,
        _ => {
            Error::from_category(error.category(), Position::START).with_context(error.to_string())
        }
    }
}

/// Asserts that `result` failed in `category` with a context that contains `context`, and
/// returns the error. `label` identifies the case in a failure message.
#[track_caller]
pub(crate) fn assert_error<T>(
    result: Result<T>,
    category: ErrorCategory,
    context: &str,
    label: &str,
) -> Error {
    assert!(result.is_err(), "expected an error: {label}");
    let error = result.err().expect("the result is an error");
    assert_eq!(error.category(), category, "{label}: {error}");
    assert!(
        error.context().unwrap_or_default().contains(context),
        "{label}: {error}"
    );
    error
}

#[test]
fn assertion_failure_reports_the_call_site() {
    let expected = format!("{}:{}", file!(), line!() + 2);
    if env::var_os("EXEMEL_ASSERTION_CALLER_PROBE").is_some() {
        assert_error(Ok(()), ErrorCategory::InvalidInput, "probe", "caller probe");
    }
    let output = process::Command::new(env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "support::assertion_failure_reports_the_call_site",
            "--nocapture",
        ])
        .env("EXEMEL_ASSERTION_CALLER_PROBE", "1")
        .output()
        .expect("run the deliberate assertion failure in isolation");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("expected an error: caller probe"),
        "{stderr}"
    );
    assert!(stderr.contains(&expected), "{stderr}");
}

pub(crate) fn compile(xml: impl AsRef<str>) -> Result<Stylesheet> {
    Stylesheet::compile(Document::parse(StringEventReader::from_str(xml.as_ref()))?)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .map_err(compilation_error)
}

#[cfg(feature = "std")]
pub(crate) fn compile_streaming(xml: impl AsRef<str>) -> Result<StylesheetForStreaming> {
    StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(xml.as_ref()))?)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .map_err(compilation_error)
}

pub(crate) fn compile_with_options(
    xml: impl AsRef<str>,
    options: &StylesheetOptions,
) -> Result<Stylesheet> {
    Stylesheet::compile_with_options(
        Document::parse(StringEventReader::from_str(xml.as_ref()))?,
        options.clone(),
    )
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .map_err(compilation_error)
}

pub(crate) fn compile_with_loader<N: Navigator + Send + Sync + 'static>(
    xml: impl AsRef<str>,
    options: &StylesheetOptions,
    load: &dyn Fn(&str) -> Option<N>,
) -> Result<Stylesheet> {
    finish_compilation(
        Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(xml.as_ref()))?,
            options.clone(),
        )
        .map_err(compilation_error)?,
        load,
    )
    .map_err(compilation_error)
}

pub(crate) fn finish_compilation<T, N: Navigator + Send + Sync + 'static>(
    mut step: CompilationStep<T, CompilationError>,
    load: &dyn Fn(&str) -> Option<N>,
) -> result::Result<T, CompilationError> {
    loop {
        step = match step {
            CompilationStep::Complete(sheet) => return Ok(sheet),
            CompilationStep::Document(request) => match load(request.location()) {
                Some(document) => request.provide(document)?,
                None => request.unavailable()?,
            },
        };
    }
}

pub(crate) fn transform_str(sheet: impl AsRef<str>, source: impl AsRef<str>) -> Result<String> {
    Ok(finish_documents(
        compile(sheet)?.transform(
            &Document::parse(StringEventReader::from_str(source.as_ref()))?,
            crate::xslt_collected::memory(),
        ),
        &|_| None,
    )?
    .into_output())
}

pub(crate) fn transform_str_with_options(
    sheet: impl AsRef<str>,
    source: impl AsRef<str>,
    stylesheet_options: &StylesheetOptions,
    options: &TransformationOptions<'_>,
) -> Result<crate::xslt_collected::CollectedResult> {
    transform_str_with_documents(sheet, source, stylesheet_options, options, &|_| None)
}

pub(crate) fn transform_str_with_documents(
    sheet: impl AsRef<str>,
    source: impl AsRef<str>,
    stylesheet_options: &StylesheetOptions,
    options: &TransformationOptions<'_>,
    load: &dyn Fn(&str) -> Option<String>,
) -> Result<crate::xslt_collected::CollectedResult> {
    let sheet = finish_parsed_compilation(
        Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(sheet.as_ref()))?,
            stylesheet_options.clone(),
        )
        .map_err(compilation_error)?,
        &|location| {
            load(location)
                .map(|xml| Document::parse(StringEventReader::from_str(xml.as_ref())))
                .transpose()
        },
    )?;
    finish_documents(
        sheet.transform_with_options(
            &Document::parse(StringEventReader::from_str(source.as_ref()))?,
            options.clone(),
            crate::xslt_collected::memory(),
        ),
        load,
    )
}

pub(crate) fn finish_parsed_compilation(
    mut step: CompilationStep<Stylesheet, CompilationError>,
    load: &dyn Fn(&str) -> Result<Option<Document>>,
) -> Result<Stylesheet> {
    loop {
        step = match step {
            CompilationStep::Complete(sheet) => return Ok(sheet),
            CompilationStep::Document(request) => match load(request.location())? {
                Some(document) => request.provide(document).map_err(compilation_error)?,
                None => request.unavailable().map_err(compilation_error)?,
            },
        };
    }
}

pub(crate) fn finish_documents<S: Navigator + ?Sized>(
    step: DocTransformer<'_, S>,
    load: &dyn Fn(&str) -> Option<String>,
) -> Result<crate::xslt_collected::CollectedResult> {
    finish_parsed_documents(step, &|location| {
        load(location)
            .map(|xml| Document::parse(StringEventReader::from_str(xml.as_ref())))
            .transpose()
    })
}

pub(crate) fn finish_parsed_documents<S: Navigator + ?Sized>(
    step: DocTransformer<'_, S>,
    load: &dyn Fn(&str) -> Result<Option<Document>>,
) -> Result<crate::xslt_collected::CollectedResult> {
    crate::xslt_collected::collect(step, load)
}

pub(crate) fn resolver(
    resolve: &dyn Fn(&str) -> Option<String>,
) -> impl Fn(&str) -> Option<Document> + '_ {
    |uri| {
        resolve(uri).map(|xml| {
            Document::parse(StringEventReader::from_str(&xml)).expect("valid resolved stylesheet")
        })
    }
}

/// The opening tag of a minimal version-1.0 stylesheet, for tests that build a sheet by
/// interpolation.
pub(crate) const HEADER: &str =
    r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">"#;

/// Transforms `source` with `sheet`, panicking on error, and drops the default XML declaration so
/// tests can compare against the payload alone.
#[track_caller]
pub(crate) fn xslt(sheet: &str, source: &str) -> String {
    strip_default_decl(transform_str(sheet, source).expect("stylesheet transforms source"))
}

/// Removes the default XML declaration that the serializer emits.
pub(crate) fn strip_default_decl(s: impl Into<String>) -> String {
    let s = s.into();
    match s.strip_prefix(r#"<?xml version="1.0"?>"#) {
        Some(rest) => rest.to_string(),
        None => s,
    }
}

pub(crate) const XSL: &str = "http://www.w3.org/1999/XSL/Transform";

/// Like [`HEADER`], but also declares the `p` prefix for `urn:p`.
pub(crate) const P_NAMESPACE_HEADER: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">"#;

/// Wraps `body` in an `xsl:stylesheet` element that carries the extra `attrs`.
pub(crate) fn stylesheet_with_attributes(attrs: &str, body: &str) -> String {
    format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{XSL}"{attrs}>{body}</xsl:stylesheet>"#)
}

/// Wraps `body` in a stylesheet whose XML output omits the declaration.
pub(crate) fn xml_output_stylesheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml" omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
    )
}

/// Transforms `source` and asserts that the streamed bytes match the collected output.
#[track_caller]
pub(crate) fn checked_output(sheet: &Stylesheet, source: &Document) -> String {
    let expected = sheet
        .collect_transform(source)
        .expect("transform succeeds")
        .output;
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut bytes = Vec::new();
    for item in sheet.transform(source, &memory) {
        if let TransformationItem::Output(mut chunk) = item.expect("transform succeeds") {
            chunk.consume_all_slices(|part| bytes.extend_from_slice(part));
        }
    }
    assert_eq!(bytes, expected.as_bytes());
    expected
}

/// A resolver that records every URI it is asked for, so a test can assert on the *request*
/// (base-URI resolution) and not only on the transform's output.
pub(crate) struct RecordingResolver {
    files: Vec<(String, String)>,
    seen: RefCell<Vec<String>>,
}

impl RecordingResolver {
    pub(crate) fn new(files: &[(&str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
            seen: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn get(&self, uri: &str) -> Option<String> {
        self.seen.borrow_mut().push(uri.to_string());
        self.files
            .iter()
            .find(|(k, _)| k == uri)
            .map(|(_, v)| v.clone())
    }

    pub(crate) fn asked(&self, uri: &str) -> bool {
        self.seen.borrow().iter().any(|u| u == uri)
    }
}
