use crate::Error;
use crate::xsd::ValidationErrors;
use core::error::Error as StdError;
use core::fmt;

/// An error that stops an XSD validation before it completes.
///
/// Tree validation and streaming validation return this error instead of a
/// [`ValidationReport`]. A document that does not match its schema is not an error. It gives a
/// report with findings.
///
/// Use [`Self::category`] in program logic, not the display text. The error is transparent.
/// `Display` writes the wrapped error, and [`core::error::Error::source`] returns the source of
/// the wrapped error. Match the variant to get the wrapped error.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{AssessmentError, SchemaForStreaming};
/// use exemel::ErrorCategory;
///
/// fn explain(error: &AssessmentError) {
///     match error {
///         AssessmentError::Parse(error) => println!("The XML input failed: {error}"),
///         AssessmentError::Processing(errors) => {
///             for finding in errors {
///                 println!("{:?}: {} at {:?}", finding.category(), finding.message(), finding.path());
///             }
///         }
///         // AssessmentError is non-exhaustive.
///         other => println!("Validation failed: {other}"),
///     }
/// }
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="n" type="xs:int"/>
/// </xs:schema>"#;
/// let compile = || -> Result<SchemaForStreaming, Box<dyn std::error::Error>> {
///     let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
///     Ok(SchemaForStreaming::compile(source)?.into_result()?)
/// };
///
/// // The end tag does not match the start tag.
/// let schema = compile()?;
/// let input = StringEventReader::from_str("<n>1</m>");
/// let error = schema.validate_reader(input).err().ok_or("expected an error")?;
/// assert!(matches!(error, AssessmentError::Parse(_)));
/// explain(&error);
///
/// // The work limit is too small for the document.
/// let schema = compile()?.with_max_validation_work(1);
/// let input = StringEventReader::from_str("<n>1</n>");
/// let error = schema.validate_reader(input).err().ok_or("expected an error")?;
/// assert!(matches!(error, AssessmentError::Processing(_)));
/// assert_eq!(error.category(), ErrorCategory::ResourceLimit);
/// explain(&error);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`ValidationReport`]: crate::xsd::ValidationReport
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum AssessmentError {
    /// The input cannot be read, decoded, or parsed, or its events do not form a well-formed
    /// document.
    Parse(Error),
    /// A limit ran out, or the input uses a feature that this kind of validation does not
    /// support.
    ///
    /// At least one finding has the category [`ResourceLimit`] or [`UnsupportedFeature`].
    ///
    /// [`ResourceLimit`]: crate::xsd::ValidationErrorCategory::ResourceLimit
    /// [`UnsupportedFeature`]: crate::xsd::ValidationErrorCategory::UnsupportedFeature
    Processing(ValidationErrors),
}

impl fmt::Display for AssessmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => error.fmt(f),
            Self::Processing(errors) => errors.fmt(f),
        }
    }
}

impl StdError for AssessmentError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Parse(error) => error.source(),
            Self::Processing(errors) => errors.source(),
        }
    }
}

impl From<ValidationErrors> for AssessmentError {
    fn from(errors: ValidationErrors) -> Self {
        Self::Processing(errors)
    }
}

impl From<Error> for AssessmentError {
    fn from(error: Error) -> Self {
        Self::Parse(error)
    }
}

impl AssessmentError {
    /// Returns the general category of the error, without parsing the message text.
    ///
    /// A parse error keeps the category of its [`Error`]. A processing error gives
    /// [`ErrorCategory::ResourceLimit`] when a limit ran out, and
    /// [`ErrorCategory::UnsupportedFeature`] for an unsupported feature. Other processing errors
    /// give [`ErrorCategory::InvalidInput`].
    ///
    /// [`ErrorCategory::ResourceLimit`]: crate::ErrorCategory::ResourceLimit
    /// [`ErrorCategory::UnsupportedFeature`]: crate::ErrorCategory::UnsupportedFeature
    /// [`ErrorCategory::InvalidInput`]: crate::ErrorCategory::InvalidInput
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        match self {
            Self::Parse(error) => error.category(),
            Self::Processing(errors) => errors
                .operational_category()
                .unwrap_or(crate::ErrorCategory::InvalidInput),
        }
    }
}
