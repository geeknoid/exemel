use super::SchematronOptions;
use alloc::string::String;

/// Options for a streaming schema: the compilation limits, the phase, and the work limit.
///
/// Pass the options by value to
/// [`SchematronForStreaming::compile_with_options`](super::SchematronForStreaming::compile_with_options).
/// The phase is fixed when the schema compiles, so every validation session uses it. The work
/// limit applies to each session separately. It defaults to 10,000,000 units.
///
/// # Examples
///
/// ```
/// use exemel::schematron::SchematronForStreamingOptions;
///
/// let options = SchematronForStreamingOptions::new()
///     .with_phase("strict")
///     .with_max_work(10_000);
/// assert_eq!(options.phase(), "strict");
/// assert_eq!(options.max_work(), 10_000);
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SchematronForStreamingOptions {
    pub(super) compilation_options: SchematronOptions,
    pub(super) phase: String,
    pub(super) max_work: u64,
}

impl Default for SchematronForStreamingOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl SchematronForStreamingOptions {
    /// Creates options with the default compilation limits, the `#DEFAULT` phase, and
    /// 10,000,000 work units.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::schematron::{SchematronForStreamingOptions, SchematronOptions};
    ///
    /// let options = SchematronForStreamingOptions::new();
    /// assert_eq!(options.phase(), "#DEFAULT");
    /// assert_eq!(options.max_work(), 10_000_000);
    /// assert_eq!(options.compilation_options(), &SchematronOptions::new());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            compilation_options: SchematronOptions::default(),
            phase: String::from("#DEFAULT"),
            max_work: super::validation_options::DEFAULT_MAX_WORK,
        }
    }

    /// Sets the schema and referenced-document compilation options.
    ///
    /// Replaces the limits used when compiling the schema and its referenced documents.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::schematron::{SchematronForStreamingOptions, SchematronOptions};
    ///
    /// let compilation = SchematronOptions::new().with_max_referenced_documents(4);
    /// let options = SchematronForStreamingOptions::new().with_compilation_options(compilation);
    /// assert_eq!(options.compilation_options().max_referenced_documents(), 4);
    /// ```
    #[must_use]
    pub fn with_compilation_options(mut self, options: SchematronOptions) -> Self {
        self.compilation_options = options;
        self
    }

    /// Returns the options with a new phase: `#DEFAULT`, `#ALL`, or the `id` of a phase.
    ///
    /// All validation sessions of the compiled schema use this phase. An unknown phase makes
    /// the compilation fail.
    #[must_use]
    pub fn with_phase(mut self, phase: impl AsRef<str>) -> Self {
        self.phase = phase.as_ref().into();
        self
    }

    /// Returns the options with a new work limit for each validation session.
    ///
    /// The default is 10,000,000 units. Tests, path and attribute scans, and created bytes
    /// share the limit for all pushes of one session.
    #[must_use]
    pub const fn with_max_work(mut self, limit: u64) -> Self {
        self.max_work = limit;
        self
    }

    /// Returns the work limit for each validation session.
    #[must_use]
    pub const fn max_work(&self) -> u64 {
        self.max_work
    }

    /// Returns the limits for the compilation of the schema.
    #[must_use]
    pub fn compilation_options(&self) -> &SchematronOptions {
        &self.compilation_options
    }

    /// Returns the phase that the compilation selects.
    #[must_use]
    pub fn phase(&self) -> &str {
        &self.phase
    }
}
