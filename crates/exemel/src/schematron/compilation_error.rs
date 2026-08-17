use crate::dom::{Navigator, NodeRef};
use crate::{CompilationStep, Error, Position};
use alloc::string::String;
use alloc::vec::Vec;
use core::{error::Error as StdError, fmt};

use crate::CompilationDiagnostic;
use alloc::format;
use alloc::vec;

/// The compilation limit that a [`CompilationError::ResourceLimit`] error names.
///
/// You set the main and referenced document limits with
/// [`SchematronOptions`](super::SchematronOptions). The other limits are fixed. References can
/// nest 16 levels deep, and abstract rules 64 levels deep. The expansion can use 100,000 work
/// units and 32 MiB of content. A schema can have 4,294,967,296 `let` fragments.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{CompilationError, CompilationResource, Schematron, SchematronOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str("<schema><pattern/></schema>"))?;
/// let options = SchematronOptions::new().with_max_main_document_serialized_bytes(8);
/// let error = Schematron::compile_with_options(source, &options).err().ok_or("expected an error")?;
/// let CompilationError::ResourceLimit { resource, limit, location } = error else {
///     return Err("expected a resource limit".into());
/// };
/// assert_eq!(resource, CompilationResource::MainDocumentSerializedBytes);
/// assert_eq!(limit, 8);
/// assert_eq!(location, None);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompilationResource {
    /// The size of the main schema, in bytes of XML written as UTF-8.
    MainDocumentSerializedBytes,
    /// The number of distinct referenced documents, without the main schema.
    ReferencedDocuments,
    /// The total size of the referenced documents, in bytes of XML written as UTF-8.
    ReferencedSerializedBytes,
    /// The nesting depth of `include` and external `extends` references.
    ReferenceDepth,
    /// The nesting depth of abstract rules that extend other abstract rules.
    AbstractRuleDepth,
    /// The number of `let` elements with element content that the engine can address.
    LetFragments,
    /// The total number of source nodes that the compiler visits to find and expand
    /// references.
    ExpansionWork,
    /// The total number of source content bytes that the expansion processes.
    ExpansionBytes,
}

/// An error that stops the compilation of a Schematron schema.
///
/// [`Schematron::compile`](super::Schematron::compile), the streaming compile methods, and the
/// answers to a [`DocumentRequest`](crate::compile::DocumentRequest) return this type.
/// Validation returns [`crate::Result`] values instead, and the findings of a validation are
/// not errors. An unsupported query binding and invalid `XPath` are schema defects. No
/// category promises complete coverage of ISO Schematron.
///
/// Match on the variants, and do not parse the [`Display`](core::fmt::Display) text. The enum
/// is non-exhaustive, so a `match` needs a fallback arm. [`Self::category`] comes from the
/// cause, not from the text. [`core::error::Error::source`] returns the loading and navigator
/// failures, and `Display` does not repeat them.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{CompilationError, Schematron};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::ErrorCategory;
///
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id = ">No id.</assert></rule></pattern></schema>"#,
/// ))?;
/// let error = Schematron::compile(source).err().ok_or("expected an error")?;
/// assert!(matches!(error, CompilationError::Schema(_)));
/// assert_eq!(error.category(), ErrorCategory::InvalidInput);
/// let diagnostics = error.diagnostics();
/// assert!(diagnostics[0].path().is_some_and(|path| path.starts_with("/schema[1]/pattern[1]")));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum CompilationError {
    /// The schema has defects. Each diagnostic has source context when the compiler knows it.
    Schema(Vec<CompilationDiagnostic>),
    /// The schema or the selected phase is outside the streaming subset.
    Streaming(Error),
    /// You answered a request with a loading or parse failure. The error is unchanged.
    Loading {
        /// The requested `href`, or `None` for the main schema.
        location: Option<String>,
        /// The original error, with its category, position, and context.
        error: Error,
    },
    /// The compilation went over a configured or fixed limit.
    ResourceLimit {
        /// The limit that the compilation went over.
        resource: CompilationResource,
        /// The configured or fixed maximum in bytes, documents, levels, or fragments, as
        /// `resource` tells. It is not the measured usage.
        limit: usize,
        /// The requested source `href`, if the compiler knows it.
        location: Option<String>,
    },
    /// The compiler failed to write a navigator as XML to measure its size.
    Navigator {
        /// The requested source `href`, if the compiler knows it.
        location: Option<String>,
        /// The original error.
        error: Error,
    },
}

impl CompilationError {
    /// Returns the error category, which does not depend on the message text.
    ///
    /// A [`Schema`](Self::Schema) error is `InvalidInput`, and a
    /// [`ResourceLimit`](Self::ResourceLimit) error is `ResourceLimit`. The other variants use
    /// the category of the error that they hold.
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        match self {
            Self::Schema(_) => crate::ErrorCategory::InvalidInput,
            Self::Streaming(error)
            | Self::Loading { error, .. }
            | Self::Navigator { error, .. } => error.category(),
            Self::ResourceLimit { .. } => crate::ErrorCategory::ResourceLimit,
        }
    }

    /// Returns the compilation diagnostics for this error.
    ///
    /// Each [`CompilationDiagnostic`] includes whatever source context the compiler knows.
    /// A [`Schema`](Self::Schema) error returns a copy of its diagnostics. A
    /// [`Loading`](Self::Loading) error adds the requested location to each diagnostic. A
    /// limit error or a navigator error returns one diagnostic with the message. The
    /// [type documentation](Self) shows an example.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<CompilationDiagnostic> {
        match self {
            Self::Schema(diagnostics) => diagnostics.clone(),
            Self::Streaming(error) => error.diagnostics(),
            Self::Loading { location, error } => error
                .diagnostics()
                .into_iter()
                .map(|diagnostic| match location {
                    Some(location) => diagnostic.with_location(location),
                    None => diagnostic,
                })
                .collect(),
            Self::ResourceLimit { location, .. } | Self::Navigator { location, .. } => {
                let message = match self {
                    Self::Navigator { error, .. } => format!("{self}: {error}"),
                    _ => format!("{self}"),
                };
                let diagnostic = CompilationDiagnostic::new(message).with_category(self.category());
                vec![match location {
                    Some(location) => diagnostic.with_location(location),
                    None => diagnostic,
                }]
            }
        }
    }
}

impl fmt::Display for CompilationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Streaming(error) => error.fmt(f),
            Self::Schema(diagnostics) => {
                for (index, diagnostic) in diagnostics.iter().enumerate() {
                    if index != 0 {
                        f.write_str("; ")?;
                    }
                    diagnostic.fmt(f)?;
                }
                Ok(())
            }
            Self::Loading { location, .. } => {
                f.write_str("Schematron resolver failed")?;
                if let Some(location) = location {
                    write!(f, " at {location:?}")?;
                }
                Ok(())
            }
            Self::ResourceLimit {
                resource,
                limit,
                location,
            } => {
                let description = match resource {
                    CompilationResource::MainDocumentSerializedBytes => "document size",
                    CompilationResource::ReferencedDocuments => "referenced-document count",
                    CompilationResource::ReferencedSerializedBytes => "referenced-document byte",
                    CompilationResource::ReferenceDepth => "reference depth",
                    CompilationResource::AbstractRuleDepth => "abstract-rule depth",
                    CompilationResource::LetFragments => "let-fragment count",
                    CompilationResource::ExpansionWork => "expansion work",
                    CompilationResource::ExpansionBytes => "expanded content byte",
                };
                write!(
                    f,
                    "Schematron {description} limit exceeded ({resource:?}, maximum {limit})"
                )?;
                if let Some(location) = location {
                    write!(f, " at {location:?}")?;
                }
                Ok(())
            }
            Self::Navigator { location, .. } => {
                f.write_str("Schematron navigator serialization failed")?;
                if let Some(location) = location {
                    write!(f, " at {location:?}")?;
                }
                Ok(())
            }
        }
    }
}

impl StdError for CompilationError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Streaming(error) => error.source(),
            Self::Loading { error, .. } | Self::Navigator { error, .. } => Some(error),
            Self::Schema(_) | Self::ResourceLimit { .. } => None,
        }
    }
}

impl From<Error> for CompilationError {
    fn from(error: Error) -> Self {
        Self::Loading {
            location: None,
            error,
        }
    }
}

pub(super) type CompilationResult<T> = Result<T, CompilationError>;

#[cfg(test)]
impl CompilationError {
    pub(super) fn schema_message(&self) -> Option<String> {
        match self {
            Self::Schema(diagnostics) => diagnostics.first().map(|d| d.message().into()),
            _ => None,
        }
    }
}

pub(super) fn diagnostic_at(
    node: NodeRef<'_, impl Navigator + ?Sized>,
    message: impl AsRef<str>,
) -> CompilationDiagnostic {
    let steps = node.diagnostic_path_steps();
    CompilationDiagnostic::new(message).with_path(format!("/{}", steps.join("/")))
}

impl<T> CompilationStep<T, CompilationError> {
    /// Returns the compiled schema, or an error if the step is a request.
    ///
    /// Use it for a schema that has no `include` or external `extends`. If the step is a
    /// request, the method stops the compilation.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{CompilationError, Schematron};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let standalone = ReadOnlyDocument::parse(StringEventReader::from_str("<schema/>"))?;
    /// assert!(Schematron::compile(standalone)?.into_result().is_ok());
    ///
    /// let with_include = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<schema><include href="rules.sch"/></schema>"#))?;
    /// let error = Schematron::compile(with_include)?.into_result().err().ok_or("expected an error")?;
    /// assert!(matches!(error, CompilationError::Loading { location: Some(ref href), .. } if href == "rules.sch"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`CompilationError::Loading`] error with the location of the request that
    /// has no answer.
    pub fn into_result(self) -> Result<T, CompilationError> {
        match self {
            Self::Complete(schema) => Ok(schema),
            Self::Document(request) => Err(CompilationError::Loading {
                location: Some(request.location().into()),
                error: Error::well_formedness(Position::START)
                    .with_context("Schematron schema document needs an answer"),
            }),
        }
    }
}
