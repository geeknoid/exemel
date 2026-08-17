use crate::serialization::Limits;

/// The mapping limits of a projection: one set for the whole document and one set for each selected value.
///
/// The document depth and scalar limits also apply to the elements that the path skips.
/// The document collection-entry limit is the maximum number of selected elements.
/// It does not limit the collections inside a value.
/// The value limits start again for each selected element.
/// The document limits and the reader limits never reset.
/// The default uses [`Limits::default`] for both sets.
///
/// # Examples
///
/// ```
/// use exemel::serialization::Limits;
/// use exemel::serialization::projection::Options;
///
/// let options = Options::default().with_value_limits(Limits::default().with_depth(8));
/// assert_eq!(options.value_limits().depth(), 8);
/// ```
///
/// The document collection-entry limit stops the session after too many matches:
///
/// ```
/// use exemel::serialization::{Error, Limit, Limits};
/// use exemel::serialization::projection::{LoadOptions, Options, Projection};
/// use exemel::model::XmlName;
///
/// let options = Options::default().with_document_limits(Limits::default().with_collection_entries(2));
/// let load = LoadOptions::new().with_projection_options(options);
/// let path = [XmlName::new("r"), XmlName::new("v")];
/// let error = Projection::<u8>::new(&path)
///     .project_str_with_options("<r><v>1</v><v>2</v><v>3</v></r>", &load)
///     .err()
///     .ok_or("expected an error")?;
/// assert!(matches!(error.cause(), Error::LimitExceeded { limit: Limit::CollectionEntries, .. }));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Options {
    pub(super) document: Limits,
    pub(super) value: Limits,
}

impl Options {
    /// Creates the default projection limits.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Creates options that use `limits` for the whole document and for each selected value.
    #[must_use]
    pub fn with_limits(limits: Limits) -> Self {
        Self {
            document: limits,
            value: limits,
        }
    }

    /// Sets the limits for the whole document, including the maximum number of selected elements.
    #[must_use]
    pub fn with_document_limits(mut self, limits: Limits) -> Self {
        self.document = limits;
        self
    }

    /// Sets the limits that apply to each selected element separately.
    #[must_use]
    pub fn with_value_limits(mut self, limits: Limits) -> Self {
        self.value = limits;
        self
    }

    /// Returns the limits for the whole document.
    ///
    /// The collection-entry limit of this set is the maximum number of selected elements.
    #[must_use]
    pub const fn document_limits(&self) -> &Limits {
        &self.document
    }

    /// Returns the limits that apply to each selected element separately.
    #[must_use]
    pub const fn value_limits(&self) -> &Limits {
        &self.value
    }
}
