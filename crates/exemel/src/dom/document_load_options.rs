use alloc::string::String;

use super::DocumentOptions;

/// Settings for loading a whole document from an event reader.
///
/// `Document::parse_with_options` and `ReadOnlyDocument::parse_with_options` take these options.
/// They hold a [`DocumentOptions`] value for the filter and inclusion loading, and a fallback
/// source URI. The caller passes a separate [`LoadHandler`] that answers requests for external
/// resources. These options never turn on file or network access by themselves.
///
/// Set the parser limits and the decoding on the event reader. These constructors do not use the
/// reader options inside the [`DocumentOptions`] value, because the reader already parses the
/// input.
///
/// # Examples
///
/// Load an external DTD from memory through a handler:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{DocumentLoadOptions, DocumentOptions, LoadRequest};
/// use exemel::stream::adapters::StringEventReader;
///
/// let options = DocumentLoadOptions::from(DocumentOptions::new())
///     .with_base_uri("https://example.test/main.xml");
/// let mut count = 0;
/// let doc = Document::parse_with_options(
///     StringEventReader::from_str("<!DOCTYPE r SYSTEM 'types.dtd'><r>&value;</r>"),
///     &options,
///     Some(&mut |request| {
///         match request {
///             LoadRequest::Resource(request) => {
///                 assert_eq!(request.system_id(), "https://example.test/types.dtd");
///                 count += 1;
///                 request.provide("<!ENTITY value 'loaded'>");
///             }
///             #[cfg(feature = "xinclude")]
///             LoadRequest::Include(request) => request.unavailable()?,
///             _ => return Err(exemel::Error::unsupported_feature(exemel::Position::START)),
///         }
///         Ok(())
///     }),
/// )?;
/// assert_eq!(count, 1);
/// assert_eq!(doc.root().as_node().string_value(), "loaded");
/// assert_eq!(doc.base_uri(), Some("https://example.test/main.xml"));
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// [`LoadHandler`]: crate::dom::LoadHandler
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[must_use]
pub struct DocumentLoadOptions {
    document: DocumentOptions,
    base_uri: Option<String>,
}

impl DocumentLoadOptions {
    /// Creates options that keep all information and have no fallback URI.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns these options with a new filter and new inclusion settings.
    ///
    /// The reader options inside `options` do not change an existing event reader.
    pub const fn with_document_options(mut self, options: DocumentOptions) -> Self {
        self.document = options;
        self
    }

    /// Returns these options with a fallback source URI.
    ///
    /// The loader resolves relative references to external resources and inclusions against this
    /// URI. Use the URI of the document, or end the URI of a folder with `/`. If the event reader
    /// has its own source URI, that URI wins. File readers give the absolute `file:` URI of the
    /// input file. The finished document keeps the URI that the loader uses. Its `base_uri` method
    /// returns it. `xml:base` attributes in the document do not change this value.
    pub fn with_base_uri(mut self, uri: impl Into<String>) -> Self {
        self.base_uri = Some(uri.into());
        self
    }

    /// Returns the filter and inclusion settings.
    ///
    /// Set the reader options on the event reader.
    #[must_use]
    pub const fn document_options(&self) -> &DocumentOptions {
        &self.document
    }

    /// Returns the fallback source URI, or `None` if none is set.
    #[must_use]
    pub fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref()
    }
}

impl From<DocumentOptions> for DocumentLoadOptions {
    fn from(document: DocumentOptions) -> Self {
        Self {
            document,
            base_uri: None,
        }
    }
}
