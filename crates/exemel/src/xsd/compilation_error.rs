use crate::dom::{Navigator, NodeRef};
use crate::{CompilationStep, Error, Position};
use alloc::string::String;
use alloc::vec::Vec;
use core::{error::Error as StdError, fmt};

use crate::CompilationDiagnostic;
use alloc::format;
use alloc::vec;

/// The compilation limit that a [`CompilationError::ResourceLimit`] reports.
///
/// You set most of these limits with [`SchemaOptions`]. They limit the schema documents, their
/// total size, the document requests, the component expansions, and the pattern instructions.
/// The depth of type derivation and the depth of content models use fixed limits. The enum is
/// non-exhaustive, so include a wildcard arm in a `match`.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{CompilationError, CompilationResource, Schema, SchemaOptions};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="note" type="xs:string"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
///
/// // The schema text is longer than 16 bytes.
/// let options = SchemaOptions::default().with_max_schema_serialized_bytes(16);
/// let error = Schema::compile_with_options(source, options).err().ok_or("expected an error")?;
/// let CompilationError::ResourceLimit { resource, limit, .. } = error else {
///     return Err(error.into());
/// };
/// assert_eq!(resource, CompilationResource::SchemaSerializedBytes);
/// assert_eq!(limit, 16);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`SchemaOptions`]: crate::xsd::SchemaOptions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompilationResource {
    /// The number of schema documents, including the main document.
    SchemaDocuments,
    /// The total size of all schema documents, written as UTF-8 text, including the main document.
    SchemaSerializedBytes,
    /// The number of distinct requested locations, including the locations that you mark as
    /// unavailable.
    SchemaRequests,
    /// The depth of a chain of type derivations. The fixed limit is 200.
    TypeDerivationDepth,
    /// The nesting depth of `xs:sequence`, `xs:choice`, and `xs:all` groups. The fixed limit is 100.
    CompositorDepth,
    /// The total work to expand components and copy content models in all schema documents.
    ComponentExpansions,
    /// The total number of instructions in the distinct compiled `xs:pattern` facets.
    RegexInstructions,
    /// Schema-wide Unique Particle Attribution construction and collision-check work.
    UpaWork,
}

/// An error that stops the compilation of an XSD schema.
///
/// [`Schema::compile`], [`SchemaForStreaming::compile`], their `compile_with_options` forms, and
/// the answers to a [`DocumentRequest`] return this error. Match the variant to tell an error in
/// the schema from a loading failure or a limit. Use [`Self::category`] for a general
/// [`ErrorCategory`], and [`Self::diagnostics`] for a list of messages in one shape.
///
/// `Display` describes the error. It does not repeat the loading or navigator error.
/// [`core::error::Error::source`] returns that original error. A `?` that converts your
/// [`Error`] into this type gives [`Self::Loading`] without a location.
/// [`DocumentRequest::fail`] keeps the location of the request.
///
/// The schema errors are separate diagnostics, not categories that the library guesses from
/// text. The compiler does not reject every unsupported construct in the same way, and it does
/// not give each one a feature category. Validation reports its findings with a different type,
/// [`ValidationErrors`].
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{CompilationError, Schema};
/// use exemel::ErrorCategory;
///
/// fn explain(error: &CompilationError) -> String {
///     match error {
///         CompilationError::Schema(diagnostics) => format!("{} schema errors", diagnostics.len()),
///         CompilationError::Streaming(findings) => format!("not for streaming: {findings}"),
///         CompilationError::Loading { location, error } => {
///             format!("cannot load {location:?}: {error}")
///         }
///         CompilationError::ResourceLimit { resource, limit, .. } => {
///             format!("{resource:?} is over its limit of {limit}")
///         }
///         CompilationError::Navigator { location, error } => {
///             format!("cannot read {location:?}: {error}")
///         }
///         // CompilationError is non-exhaustive.
///         other => other.to_string(),
///     }
/// }
///
/// // The type `Missing` is not defined.
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="item" type="Missing"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let error = Schema::compile(source).err().ok_or("expected an error")?;
///
/// assert!(matches!(error, CompilationError::Schema(_)));
/// assert_eq!(error.category(), ErrorCategory::InvalidInput);
/// println!("{}", explain(&error));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Schema::compile`]: crate::xsd::Schema::compile
/// [`SchemaForStreaming::compile`]: crate::xsd::SchemaForStreaming::compile
/// [`DocumentRequest`]: crate::compile::DocumentRequest
/// [`DocumentRequest::fail`]: crate::compile::DocumentRequest::fail
/// [`ErrorCategory`]: crate::ErrorCategory
/// [`ValidationErrors`]: crate::xsd::ValidationErrors
#[derive(Debug)]
#[non_exhaustive]
pub enum CompilationError {
    /// The schema has one or more errors. Each diagnostic has a location and a path only when
    /// the compiler knows them.
    Schema(Vec<CompilationDiagnostic>),
    /// Streaming validation does not support the schema. Only [`SchemaForStreaming`] returns
    /// this variant.
    ///
    /// [`SchemaForStreaming`]: crate::xsd::SchemaForStreaming
    Streaming(crate::xsd::ValidationErrors),
    /// Your code failed to load or parse a schema document. The original error is unchanged.
    Loading {
        /// The requested location, or `None` for the main document that you parsed.
        location: Option<String>,
        /// The original loading or parse error, with its kind and position.
        error: Error,
    },
    /// Compilation went past one of its limits.
    ResourceLimit {
        /// The limit that compilation went past.
        resource: CompilationResource,
        /// The configured or fixed value of the limit.
        limit: usize,
        /// The requested location, when the error happened while a referenced document loaded.
        location: Option<String>,
    },
    /// Writing a schema document failed while the compiler measured its size.
    ///
    /// The compiler writes each navigator that you supply as XML text to count its bytes.
    Navigator {
        /// The requested location, or `None` for the main document.
        location: Option<String>,
        /// The original error of the writer.
        error: Error,
    },
}

impl CompilationError {
    /// Returns the general category of the error, without parsing the message text.
    ///
    /// A schema error is [`ErrorCategory::InvalidInput`]. A limit is
    /// [`ErrorCategory::ResourceLimit`]. A streaming rejection is usually
    /// [`ErrorCategory::UnsupportedFeature`]. A loading or navigator error keeps the category of
    /// its original error.
    ///
    /// [`ErrorCategory::InvalidInput`]: crate::ErrorCategory::InvalidInput
    /// [`ErrorCategory::ResourceLimit`]: crate::ErrorCategory::ResourceLimit
    /// [`ErrorCategory::UnsupportedFeature`]: crate::ErrorCategory::UnsupportedFeature
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        match self {
            Self::Schema(_) => crate::ErrorCategory::InvalidInput,
            Self::Streaming(errors) => errors
                .operational_category()
                .unwrap_or(crate::ErrorCategory::UnsupportedFeature),
            Self::Loading { error, .. } | Self::Navigator { error, .. } => error.category(),
            Self::ResourceLimit { .. } => crate::ErrorCategory::ResourceLimit,
        }
    }

    /// Returns the error as a list of diagnostics in the shape that all compilers share.
    ///
    /// Each diagnostic keeps the location and the path that the error knows.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::Schema;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="item" type="Missing"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let error = Schema::compile(source).err().ok_or("expected an error")?;
    ///
    /// for diagnostic in error.diagnostics() {
    ///     println!("{} at {:?}", diagnostic.message(), diagnostic.path());
    /// }
    /// assert!(!error.diagnostics().is_empty());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn diagnostics(&self) -> Vec<CompilationDiagnostic> {
        match self {
            Self::Schema(diagnostics) => diagnostics.clone(),
            Self::Streaming(errors) => errors
                .iter()
                .map(|error| {
                    let diagnostic =
                        CompilationDiagnostic::new(error.message()).with_category(self.category());
                    match error.path() {
                        Some(path) => diagnostic.with_path(path),
                        None => diagnostic,
                    }
                })
                .collect(),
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
            Self::Streaming(errors) => errors.fmt(f),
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
                f.write_str("schema loading failed")?;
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
                    CompilationResource::SchemaDocuments
                    | CompilationResource::SchemaSerializedBytes => "cumulative schema",
                    CompilationResource::SchemaRequests => "cumulative resolver request",
                    CompilationResource::TypeDerivationDepth => "type derivation depth",
                    CompilationResource::CompositorDepth => "content-model compositor depth",
                    CompilationResource::ComponentExpansions => "component expansion",
                    CompilationResource::RegexInstructions => "compiled regex instruction",
                    CompilationResource::UpaWork => "UPA work",
                };
                write!(
                    f,
                    "XSD {description} limit exceeded ({resource:?}, maximum {limit})"
                )?;
                if let Some(location) = location {
                    write!(f, " at {location:?}")?;
                }
                Ok(())
            }
            Self::Navigator { location, .. } => {
                f.write_str("schema navigator serialization failed")?;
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
            Self::Streaming(errors) => errors.source(),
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

pub(super) fn element_path(node: NodeRef<'_, dyn Navigator + '_>) -> String {
    let steps = node.diagnostic_path_steps();
    format!("/{}", steps.join("/"))
}

impl<T> CompilationStep<T, CompilationError> {
    /// Returns the compiled schema, or an error when a document request is still open.
    ///
    /// Use this method when the schema needs no other documents, or when you answered all the
    /// requests. When a request is still open, this method stops the compilation.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{CompilationError, Schema};
    ///
    /// // A standalone schema compiles in one step.
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="note" type="xs:string"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let _schema = Schema::compile(source)?.into_result()?;
    ///
    /// // This schema requests another document, so `into_result` fails.
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:include schemaLocation="types.xsd"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let error = Schema::compile(source)?.into_result().err().ok_or("expected an error")?;
    /// let CompilationError::Loading { location, .. } = error else {
    ///     return Err(error.into());
    /// };
    /// assert_eq!(location.as_deref(), Some("types.xsd"));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`CompilationError::Loading`] when a document request is still open. Its
    /// `location` is the location of the open request.
    pub fn into_result(self) -> Result<T, CompilationError> {
        match self {
            Self::Complete(schema) => Ok(schema),
            Self::Document(request) => Err(CompilationError::Loading {
                location: Some(request.location().into()),
                error: Error::well_formedness(Position::START)
                    .with_context("XSD schema document needs an answer"),
            }),
        }
    }
}
