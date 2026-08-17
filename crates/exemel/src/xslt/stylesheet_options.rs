//! Options for compiling an owned XSLT stylesheet navigator.

/// Limits for the compilation of a [`Stylesheet`](crate::xslt::Stylesheet).
///
/// Pass the options to
/// [`Stylesheet::compile_with_options`](crate::xslt::Stylesheet::compile_with_options) or
/// [`StylesheetForStreaming::compile_with_options`](crate::xslt::StylesheetForStreaming::compile_with_options).
/// By default, a compilation can make 256 module requests and read 32 MiB of stylesheet tree
/// data. XML parsing, entity resolution, and reader settings belong to the document loader that
/// you use. You answer `xsl:include` and `xsl:import` requests with a
/// [`DocumentRequest`](crate::compile::DocumentRequest). The `document()` requests and limits of a
/// transformation are separate from compilation.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{CompilationError, CompilationResource, Stylesheet, StylesheetOptions};
///
/// let options = StylesheetOptions::new().with_max_stylesheet_requests(1);
/// assert_eq!(options.max_stylesheet_requests(), 1);
/// assert_eq!(options.max_stylesheet_tree_bytes(), 32 * 1024 * 1024);
///
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:include href="a.xsl"/>
///       <xsl:include href="b.xsl"/>
///     </xsl:stylesheet>"#))?;
/// let mut step = Stylesheet::compile_with_options(stylesheet, options)?;
/// let error = loop {
///     let exemel::compile::CompilationStep::Document(request) = step else {
///         return Err("the second include must go over the limit".into());
///     };
///     let module = Document::parse(StringEventReader::from_str(
///         r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#,
///     ))?;
///     match request.provide(module) {
///         Ok(next) => step = next,
///         Err(error) => break error,
///     }
/// };
/// assert!(matches!(
///     error,
///     CompilationError::ResourceLimit { resource: CompilationResource::StylesheetRequests, .. }
/// ));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct StylesheetOptions {
    pub(super) max_stylesheet_requests: usize,
    pub(super) max_stylesheet_tree_bytes: usize,
}

impl Default for StylesheetOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl StylesheetOptions {
    /// Returns the maximum number of include and import requests.
    ///
    /// Each request counts, even when it repeats a location.
    #[must_use]
    pub fn max_stylesheet_requests(&self) -> usize {
        self.max_stylesheet_requests
    }

    /// Returns the maximum amount of tree data in all stylesheet modules together.
    ///
    /// The main stylesheet counts toward this limit.
    #[must_use]
    pub fn max_stylesheet_tree_bytes(&self) -> usize {
        self.max_stylesheet_tree_bytes
    }

    /// Creates options that allow 256 include and import requests and 32 MiB of tree data.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_stylesheet_requests: 256,
            max_stylesheet_tree_bytes: 32 * 1024 * 1024,
        }
    }

    /// Sets the maximum number of include and import requests.
    ///
    /// Each request counts, even when it repeats a location.
    #[must_use]
    pub fn with_max_stylesheet_requests(mut self, limit: usize) -> Self {
        self.max_stylesheet_requests = limit;
        self
    }

    /// Sets the maximum amount of data in the main stylesheet and its included and imported modules.
    ///
    /// The engine counts the UTF-8 length of each name, namespace URI, and leaf value, plus one byte
    /// for each node. This count is not the size of the original XML text. Set parser input limits
    /// on the document loader.
    ///
    /// The same limit also applies, as a separate count, to the match patterns of `xsl:template`
    /// elements. Each `|` alternative of a pattern counts as the memory size, in bytes, of one
    /// compiled template. The engine counts the alternatives before it removes duplicates.
    #[must_use]
    pub fn with_max_stylesheet_tree_bytes(mut self, limit: usize) -> Self {
        self.max_stylesheet_tree_bytes = limit;
        self
    }
}
