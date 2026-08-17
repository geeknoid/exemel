use alloc::string::String;
use core::{error::Error as StdError, fmt};

use crate::CompilationDiagnostic;
use crate::{CompilationStep, Error, Position};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

/// The resource that a compilation used up, in a [`CompilationError::ResourceLimit`] error.
///
/// Some limits come from [`StylesheetOptions`](crate::xslt::StylesheetOptions). The others are
/// fixed limits of the engine.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{CompilationError, CompilationResource, Stylesheet, StylesheetOptions};
///
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:template match="/"><report>A long report title</report></xsl:template>
///     </xsl:stylesheet>"#))?;
/// let options = StylesheetOptions::new().with_max_stylesheet_tree_bytes(16);
///
/// let Err(error) = Stylesheet::compile_with_options(stylesheet, options) else {
///     return Err("the stylesheet must go over the limit".into());
/// };
/// let CompilationError::ResourceLimit { resource, limit, .. } = error else {
///     return Err("expected a resource-limit error".into());
/// };
/// assert_eq!(resource, CompilationResource::StylesheetTreeBytes);
/// assert_eq!(limit, 16);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum CompilationResource {
    /// The number of include and import requests, including repeated locations.
    StylesheetRequests,
    /// The tree data of all stylesheet modules together, including the main stylesheet.
    StylesheetTreeBytes,
    /// The nesting depth of include and import references.
    ReferenceDepth,
    /// The number of stylesheet nodes that the engine can store.
    NavigatorNodes,
    /// The number of import precedence levels that the engine can store.
    ImportPrecedence,
}

/// The error that stops the compilation of a stylesheet.
///
/// Match on the variants, not on the text of the error. A `Stylesheet` or `Loading` error keeps
/// the original error as its [`source`](core::error::Error::source). Its `Display` text does not
/// repeat the original error. The fixed limits on stored nodes and import precedence give a
/// `ResourceLimit` error.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{CompilationError, Stylesheet};
///
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:template match="/"><xsl:value-of select="1 +"/></xsl:template>
///     </xsl:stylesheet>"#))?;
///
/// let Err(error) = Stylesheet::compile(stylesheet) else {
///     return Err("the expression is not valid".into());
/// };
/// assert!(matches!(error, CompilationError::Stylesheet { location: None, .. }));
/// assert!(std::error::Error::source(&error).is_some());
/// assert!(!error.diagnostics().is_empty());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum CompilationError {
    /// The stylesheet is outside the subset of the streaming engine.
    Streaming(Error),
    /// A declaration or an expression of the stylesheet is not valid.
    Stylesheet {
        /// The location of the module that contains the error, if known.
        location: Option<String>,
        /// The original error, with its kind, context, and position.
        error: Error,
    },
    /// Your loading or parsing failed, or a required module is missing.
    Loading {
        /// The requested location, or `None` for the main stylesheet that you parsed.
        location: Option<String>,
        /// The original loading or parsing error.
        error: Error,
    },
    /// The compilation used up a configured or fixed limit.
    ResourceLimit {
        /// The resource that went over its limit.
        resource: CompilationResource,
        /// The configured or fixed maximum, not the amount used.
        limit: usize,
        /// The location of the module that went over the limit, if known.
        location: Option<String>,
    },
}

impl CompilationError {
    /// Returns the category of the error, which does not depend on the text of the error.
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        match self {
            Self::Streaming(error)
            | Self::Stylesheet { error, .. }
            | Self::Loading { error, .. } => error.category(),
            Self::ResourceLimit { .. } => crate::ErrorCategory::ResourceLimit,
        }
    }

    /// Returns the findings in the diagnostic form that all compilers share.
    ///
    /// Each diagnostic keeps the module location when the error has one. See
    /// [`CompilationDiagnostic`](crate::compile::CompilationDiagnostic).
    #[must_use]
    pub fn diagnostics(&self) -> Vec<CompilationDiagnostic> {
        let (mut diagnostics, location) = match self {
            Self::Streaming(error) => return error.diagnostics(),
            Self::Stylesheet { error, location } | Self::Loading { error, location } => {
                (error.diagnostics(), location)
            }
            Self::ResourceLimit { location, .. } => (
                vec![CompilationDiagnostic::new(format!("{self}")).with_category(self.category())],
                location,
            ),
        };
        if let Some(location) = location {
            diagnostics = diagnostics
                .into_iter()
                .map(|diagnostic| diagnostic.with_location(location))
                .collect();
        }
        diagnostics
    }

    #[cfg(any(feature = "dsig-xslt", test))]
    pub(crate) fn into_error(self) -> Error {
        let error = match &self {
            Self::Streaming(error)
            | Self::Stylesheet { error, .. }
            | Self::Loading { error, .. } => error.clone(),
            Self::ResourceLimit { .. } => {
                Error::resource_limit(crate::Position::START).with_context(format!("{self}"))
            }
        };
        error.with_source(self)
    }

    pub(super) fn stylesheet(error: Error) -> Self {
        Self::Stylesheet {
            location: None,
            error,
        }
    }

    pub(super) fn at(mut self, location: String) -> Self {
        let stored = match &mut self {
            Self::Streaming(_) => return self,
            Self::Stylesheet { location, .. }
            | Self::Loading { location, .. }
            | Self::ResourceLimit { location, .. } => location,
        };
        if stored.is_none() && !location.is_empty() {
            *stored = Some(location);
        }
        self
    }
}

impl fmt::Display for CompilationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let location = match self {
            Self::Streaming(error) => return error.fmt(f),
            Self::Stylesheet { location, .. } => {
                f.write_str("XSLT stylesheet error")?;
                location
            }
            Self::Loading { location, .. } => {
                f.write_str("XSLT stylesheet loading failed")?;
                location
            }
            Self::ResourceLimit {
                resource,
                limit,
                location,
            } => {
                write!(
                    f,
                    "XSLT compilation limit exceeded ({resource:?}, maximum {limit})"
                )?;
                location
            }
        };
        if let Some(location) = location {
            write!(f, " at {location:?}")?;
        }
        Ok(())
    }
}

impl StdError for CompilationError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Streaming(error) => error.source(),
            Self::Stylesheet { error, .. } | Self::Loading { error, .. } => Some(error),
            Self::ResourceLimit { .. } => None,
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

impl<T> CompilationStep<T, CompilationError> {
    /// Returns the compiled stylesheet, or an error if the step is a request.
    ///
    /// Use this method when the stylesheet has no `xsl:include` or `xsl:import` elements, or when
    /// you do not want to answer requests. It drops a pending request, which stops the compilation.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::{CompilationError, Stylesheet};
    ///
    /// let stylesheet = Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:import href="base.xsl"/>
    ///     </xsl:stylesheet>"#))?;
    ///
    /// let Err(error) = Stylesheet::compile(stylesheet)?.into_result() else {
    ///     return Err("the import needs an answer".into());
    /// };
    /// assert!(matches!(
    ///     error,
    ///     CompilationError::Loading { location: Some(location), .. } if location == "base.xsl"
    /// ));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`CompilationError::Loading`] error with the location of the request that has no
    /// answer.
    pub fn into_result(self) -> Result<T, CompilationError> {
        match self {
            Self::Complete(stylesheet) => Ok(stylesheet),
            Self::Document(request) => Err(CompilationError::Loading {
                location: Some(request.location().into()),
                error: Error::well_formedness(Position::START)
                    .with_context("XSLT stylesheet module needs an answer"),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::panic, reason = "test assertions")]

    use super::{CompilationError, CompilationResource, Error, Position, StdError};
    use alloc::string::{String, ToString};

    #[test]
    fn converted_compilation_errors_preserve_causes_and_first_module_locations() {
        let original = Error::malformed_tag(Position::START).with_context("broken stylesheet");
        for error in [
            CompilationError::Streaming(original.clone()),
            CompilationError::stylesheet(original.clone()),
            CompilationError::from(original.clone()),
        ] {
            let error = error
                .at(String::new())
                .at("first.xsl".into())
                .at("second.xsl".into());
            match &error {
                CompilationError::Streaming(error) => assert_eq!(error, &original),
                CompilationError::Stylesheet { location, .. }
                | CompilationError::Loading { location, .. } => {
                    assert_eq!(location.as_deref(), Some("first.xsl"));
                }
                CompilationError::ResourceLimit { .. } => unreachable!(),
            }
            let converted = error.into_error();
            assert!(converted.is_malformed_tag());
            assert_eq!(converted.position(), original.position());
            assert_eq!(converted.context(), original.context());
            let Some(cause) = converted
                .source()
                .and_then(|source| source.downcast_ref::<CompilationError>())
            else {
                panic!("converted error must retain its compilation cause");
            };
            let expected = match cause {
                CompilationError::Streaming(_) => None,
                _ => Some(original.to_string()),
            };
            assert_eq!(cause.source().map(ToString::to_string), expected);
        }
        let error = CompilationError::ResourceLimit {
            resource: CompilationResource::StylesheetRequests,
            limit: 3,
            location: None,
        }
        .at("first.xsl".into())
        .at("second.xsl".into());
        let diagnostic = error.to_string();
        let converted = error.into_error();
        assert_eq!(converted.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(converted.context(), Some(diagnostic.as_str()));
        let Some(cause) = converted
            .source()
            .and_then(|source| source.downcast_ref::<CompilationError>())
        else {
            panic!("converted limit must retain its compilation cause");
        };
        assert!(matches!(
            cause,
            CompilationError::ResourceLimit {
                resource: CompilationResource::StylesheetRequests,
                limit: 3,
                location: Some(location),
            } if location == "first.xsl"
        ));
        assert!(cause.source().is_none());
    }
}
