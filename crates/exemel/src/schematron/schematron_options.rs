//! Trust limits for Schematron compilation.

use crate::stream::ReaderOptions;

/// Resource limits for the compilation of a Schematron schema.
///
/// Pass the options to [`Schematron::compile_with_options`](super::Schematron::compile_with_options).
/// The byte limits count the XML that a document represents, written as UTF-8, not the original
/// source bytes. Your document loader applies the parse limits and resolves entities. The
/// options do not select a validation phase, and they do not limit auxiliary documents during
/// validation.
///
/// The defaults are as follows:
///
/// - Main schema: `usize::MAX` bytes, the value of
///   [`ReaderOptions::max_document_size`] in the default reader options.
/// - Referenced documents: 256 distinct documents.
/// - Referenced bytes: 32 MiB for all distinct referenced documents together.
///
/// The referenced-document limits do not count the main schema. XSD limits are different,
/// because they count all schema documents together. With a limit of zero referenced
/// documents, a standalone schema compiles, but the first `include` or `extends` request fails.
/// The compiler counts a repeated `href` once. A missing reference stops the compilation, so
/// there is no separate limit on requests.
///
/// Fixed limits also apply to the expansion of includes and abstract rules: 100,000 work units
/// and 32 MiB of visited source content. Discovery, cached includes, and repeated abstract rule
/// bodies share these limits. The compiler applies them before its buffers grow. They do not
/// depend on the options.
///
/// # Examples
///
/// ```
/// use exemel::schematron::SchematronOptions;
///
/// let options = SchematronOptions::default()
///     .with_max_main_document_serialized_bytes(1024 * 1024)
///     .with_max_referenced_serialized_bytes(4 * 1024 * 1024)
///     .with_max_referenced_documents(16);
/// assert_eq!(options.max_main_document_serialized_bytes(), 1024 * 1024);
/// assert_eq!(options.max_referenced_documents(), 16);
/// assert_eq!(options.max_referenced_serialized_bytes(), 4 * 1024 * 1024);
/// ```
///
/// [`Schematron::compile_with_options`](super::Schematron::compile_with_options) shows a limit
/// that stops an include.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SchematronOptions {
    pub(super) document_size: usize,
    pub(super) resource_bytes: usize,
    pub(super) resources: usize,
}

impl Default for SchematronOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl SchematronOptions {
    /// Returns the maximum size of the main schema, in bytes of XML written as UTF-8.
    #[must_use]
    pub fn max_main_document_serialized_bytes(&self) -> usize {
        self.document_size
    }

    /// Returns the maximum serialized UTF-8 byte total for referenced documents.
    ///
    /// Applies across all distinct referenced documents, measured as UTF-8 XML bytes.
    #[must_use]
    pub fn max_referenced_serialized_bytes(&self) -> usize {
        self.resource_bytes
    }

    /// Returns the maximum number of distinct referenced documents, without the main schema.
    #[must_use]
    pub fn max_referenced_documents(&self) -> usize {
        self.resources
    }

    /// Creates options with the default limits.
    ///
    /// The defaults are 256 referenced documents and 32 MiB of referenced XML. The main schema
    /// limit is [`ReaderOptions::max_document_size`] of the default reader options, which is
    /// `usize::MAX`.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::schematron::SchematronOptions;
    ///
    /// let options = SchematronOptions::new();
    /// assert_eq!(options.max_main_document_serialized_bytes(), usize::MAX);
    /// assert_eq!(options.max_referenced_documents(), 256);
    /// assert_eq!(options.max_referenced_serialized_bytes(), 32 * 1024 * 1024);
    /// assert_eq!(options, SchematronOptions::default());
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            document_size: ReaderOptions::default().max_document_size(),
            resource_bytes: super::DEFAULT_MAX_RESOURCE_BYTES,
            resources: super::DEFAULT_MAX_RESOURCES,
        }
    }

    /// Returns the options with a new size limit for the main schema.
    ///
    /// The limit counts bytes of XML written as UTF-8, not the original source bytes. A limit
    /// of zero rejects every schema that is not empty. Set the parse limits in your reader
    /// separately.
    #[must_use]
    pub fn with_max_main_document_serialized_bytes(mut self, limit: usize) -> Self {
        self.document_size = limit;
        self
    }

    /// Returns the options with a new total size limit for the referenced documents.
    ///
    /// The limit counts bytes of XML written as UTF-8, and it does not count the main schema. A
    /// limit of zero rejects every referenced document that is not empty.
    #[must_use]
    pub fn with_max_referenced_serialized_bytes(mut self, limit: usize) -> Self {
        self.resource_bytes = limit;
        self
    }

    /// Returns the options with a new limit on the number of distinct referenced documents.
    ///
    /// The limit does not count the main schema. The compiler resolves each `href` against
    /// its base URI and counts a repeated location once. With a limit of zero, a standalone
    /// schema compiles, but the first document request fails.
    #[must_use]
    pub fn with_max_referenced_documents(mut self, limit: usize) -> Self {
        self.resources = limit;
        self
    }
}
