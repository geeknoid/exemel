use alloc::string::{String, ToString};

/// Default validation work, as `ValidationOptions` documents. It matches the XSD default work
/// limit, so both validators stop runaway `XPath` at the same scale; callers can raise it.
pub(super) const DEFAULT_MAX_WORK: u64 = 10_000_000;

/// Options for one document validation: the phase, the auxiliary-document limits, and the
/// work limit.
///
/// Pass the options by value to
/// [`Schematron::validate_with_options`](super::Schematron::validate_with_options). A phase is a
/// named set of active patterns. You choose how to parse and load documents, so you also set
/// the parse limits of the main document. The auxiliary-document limits do not count the main
/// document. They count the XML of each auxiliary document, written as UTF-8, not its original
/// source bytes. The validator counts each distinct URI once.
///
/// The defaults are as follows:
///
/// - Phase: `#DEFAULT`, the `defaultPhase` of the schema, or all patterns if it has none.
/// - Auxiliary documents: 256 distinct documents and 32 MiB of XML.
/// - Work: 10,000,000 units.
///
/// A fixed limit of 64 MiB also applies to all data that the validation creates. This data
/// includes `XPath` values, finding metadata, locations, rendered text, and internal name
/// tables. The limit does not measure live memory or the findings that you keep. If the
/// validation reaches it, the validation ends with an error. The separate work limit counts
/// `XPath` node visits, iteration, and created data. The XSD validator uses the same default
/// work limit.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::{Schematron, ValidationOptions};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::ErrorCategory;
///
/// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
/// let instance = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?;
///
/// let options = ValidationOptions::new().with_phase("#ALL").with_max_referenced_documents(2);
/// assert_eq!(schema.validate_with_options(&instance, options).count(), 1);
///
/// // With no work allowed, the first call to `next` returns an error.
/// let options = ValidationOptions::new().with_max_work(0);
/// let error = schema.validate_with_options(&instance, options).next().ok_or("no item")?;
/// assert_eq!(error.err().map(|e| e.category()), Some(ErrorCategory::ResourceLimit));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ValidationOptions {
    pub(super) phase: String,
    pub(super) resource_bytes: usize,
    pub(super) resources: usize,
    pub(super) work: u64,
}

impl Default for ValidationOptions {
    fn default() -> Self {
        Self {
            phase: "#DEFAULT".to_string(),
            resource_bytes: super::DEFAULT_MAX_RESOURCE_BYTES,
            resources: super::DEFAULT_MAX_RESOURCES,
            work: DEFAULT_MAX_WORK,
        }
    }
}

impl ValidationOptions {
    /// Creates options with the defaults.
    ///
    /// The defaults are the `#DEFAULT` phase, 256 auxiliary documents, 32 MiB of auxiliary
    /// XML, and 10,000,000 work units.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::schematron::ValidationOptions;
    ///
    /// let options = ValidationOptions::new();
    /// assert_eq!(options.phase(), "#DEFAULT");
    /// assert_eq!(options.max_referenced_documents(), 256);
    /// assert_eq!(options.max_referenced_serialized_bytes(), 32 * 1024 * 1024);
    /// assert_eq!(options.max_work(), 10_000_000);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the options with a new phase: `#DEFAULT`, `#ALL`, or the `id` of a phase.
    ///
    /// `#ALL` makes all patterns active. If the schema has no phase with the name, the first
    /// call to `next` on the validator returns an error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::schematron::{Schematron, ValidationOptions};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str("<schema/>"))?)?
    ///     .into_result()?;
    /// let instance = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>"))?;
    /// let options = ValidationOptions::new().with_phase("missing");
    /// let first = schema.validate_with_options(&instance, options).next().ok_or("no item")?;
    /// assert!(first.is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn with_phase(mut self, phase: impl AsRef<str>) -> Self {
        self.phase = phase.as_ref().to_string();
        self
    }

    /// Returns the options with a new total size limit for auxiliary documents.
    ///
    /// The limit counts bytes of XML written as UTF-8, and it does not count the main document.
    #[must_use]
    pub const fn with_max_referenced_serialized_bytes(mut self, limit: usize) -> Self {
        self.resource_bytes = limit;
        self
    }

    /// Returns the options with a new limit on the number of distinct auxiliary documents.
    ///
    /// With a limit of zero, the first document request fails.
    #[must_use]
    pub const fn with_max_referenced_documents(mut self, limit: usize) -> Self {
        self.resources = limit;
        self
    }

    /// Returns the options with a new work limit for the whole validation.
    ///
    /// The units count `XPath` node visits, created items, and created bytes. All expressions
    /// and all auxiliary-document requests share the limit. With a limit of zero, the first
    /// counted step fails with a [`ResourceLimit`](crate::ErrorCategory::ResourceLimit) error.
    /// The [type documentation](Self) shows an example.
    #[must_use]
    pub const fn with_max_work(mut self, limit: u64) -> Self {
        self.work = limit;
        self
    }

    /// Returns the work limit for the whole validation.
    #[must_use]
    pub const fn max_work(&self) -> u64 {
        self.work
    }

    /// Returns the selected phase.
    #[must_use]
    pub fn phase(&self) -> &str {
        &self.phase
    }

    /// Returns the total size limit for auxiliary documents, in bytes of XML written as UTF-8.
    #[must_use]
    pub const fn max_referenced_serialized_bytes(&self) -> usize {
        self.resource_bytes
    }

    /// Returns the limit on the number of distinct auxiliary documents.
    #[must_use]
    pub const fn max_referenced_documents(&self) -> usize {
        self.resources
    }
}
