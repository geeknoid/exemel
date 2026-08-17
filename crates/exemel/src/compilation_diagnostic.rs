use alloc::string::String;
use core::fmt;

use crate::{ErrorCategory, Position};

/// One compile finding: a message, a category, and optional source context.
///
/// The compile errors of the `xsd`, `schematron`, and `xslt` modules return these values from
/// their `diagnostics` methods. You can also build a diagnostic yourself, for example to report
/// a loader problem in the same shape.
///
/// A location is the document location that the caller or the compiler supplied. It is not
/// always an absolute URI. A path names a source element, not a byte range. Unknown context
/// stays absent. The compilers do not invent positions.
///
/// The [`Display`](core::fmt::Display) output is the location in quotes, then the path, then
/// the message, each part followed by `": "` when it is present.
///
/// # Examples
///
/// ```
/// use exemel::compile::CompilationDiagnostic;
/// use exemel::{ErrorCategory, Position};
///
/// let diagnostic = CompilationDiagnostic::new("unknown pattern")
///     .with_location("rules.sch")
///     .with_path("/schema[1]/phase[2]")
///     .with_position(Position::new(120, 7, 3));
///
/// assert_eq!(diagnostic.message(), "unknown pattern");
/// assert_eq!(diagnostic.category(), ErrorCategory::InvalidInput);
/// assert_eq!(diagnostic.position().map(|p| p.line), Some(7));
/// assert_eq!(
///     diagnostic.to_string(),
///     r#""rules.sch": /schema[1]/phase[2]: unknown pattern"#,
/// );
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CompilationDiagnostic {
    message: String,
    location: Option<String>,
    path: Option<String>,
    position: Option<Position>,
    category: ErrorCategory,
}

impl CompilationDiagnostic {
    /// Creates a diagnostic with the [`ErrorCategory::InvalidInput`] category and no context.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationDiagnostic;
    ///
    /// let diagnostic = CompilationDiagnostic::new("missing rule context");
    /// assert_eq!(diagnostic.location(), None);
    /// assert_eq!(diagnostic.to_string(), "missing rule context");
    /// ```
    #[must_use]
    pub fn new(message: impl AsRef<str>) -> Self {
        Self {
            message: message.as_ref().into(),
            location: None,
            path: None,
            position: None,
            category: ErrorCategory::InvalidInput,
        }
    }

    /// Returns the diagnostic with a source location. This does not resolve or load anything.
    #[must_use]
    pub fn with_location(mut self, location: impl AsRef<str>) -> Self {
        self.location = Some(location.as_ref().into());
        self
    }

    /// Returns the diagnostic with the path of the source element.
    #[must_use]
    pub fn with_path(mut self, path: impl AsRef<str>) -> Self {
        self.path = Some(path.as_ref().into());
        self
    }

    /// Returns the diagnostic with a known position in the source text.
    #[must_use]
    pub fn with_position(mut self, position: Position) -> Self {
        self.position = Some(position);
        self
    }

    /// Returns the diagnostic with a different category.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::compile::CompilationDiagnostic;
    /// use exemel::ErrorCategory;
    ///
    /// let diagnostic = CompilationDiagnostic::new("too many includes")
    ///     .with_category(ErrorCategory::ResourceLimit);
    /// assert_eq!(diagnostic.category(), ErrorCategory::ResourceLimit);
    /// ```
    #[must_use]
    pub fn with_category(mut self, category: ErrorCategory) -> Self {
        self.category = category;
        self
    }

    /// Returns the message text without the location and path prefixes.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the source location, if it is known.
    #[must_use]
    pub fn location(&self) -> Option<&str> {
        self.location.as_deref()
    }

    /// Returns the path of the source element, if it is known.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    /// Returns the position in the source text, if it is known.
    #[must_use]
    pub const fn position(&self) -> Option<Position> {
        self.position
    }

    /// Returns the category. Use it instead of the message text to sort errors in code.
    #[must_use]
    pub const fn category(&self) -> ErrorCategory {
        self.category
    }
}

impl fmt::Display for CompilationDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(location) = self.location() {
            write!(f, "{location:?}: ")?;
        }

        if let Some(path) = self.path() {
            write!(f, "{path}: ")?;
        }
        f.write_str(self.message())
    }
}
