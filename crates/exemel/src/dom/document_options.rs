//! Document loading configuration.

use crate::dom::DocumentFilter;
use crate::stream::ReaderOptions;

/// Settings that control how a parser builds a document.
///
/// A `DocumentOptions` value holds three settings:
///
/// - The [`ReaderOptions`] control how a byte parser reads the input, for example the limits,
///   the DTD rules, and entity expansion.
/// - The [`DocumentFilter`] selects the information that the document keeps.
/// - With the `xinclude` feature, `with_xinclude` turns on inclusion loading.
///
/// The default keeps all information, uses the default reader options, and does not load
/// inclusions. Event parsers do not use the reader options for their events, because the events
/// are already parsed. To load a whole document from an event reader, put these options in a
/// [`DocumentLoadOptions`]. In that case, set the reader options on the event reader instead.
/// Each request that a parser returns needs an explicit answer from the caller.
///
/// To keep all information with given reader options, convert them with `DocumentOptions::from`.
///
/// # Examples
///
/// Limit the depth of the input, and drop whitespace-only text:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::ByteParser;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyByteParser as ByteParser;
/// use exemel::dom::{DocumentFilter, DocumentOptions, ParserItem};
/// use exemel::stream::ReaderOptions;
///
/// let options = DocumentOptions::new()
///     .with_reader_options(ReaderOptions::hardened().with_max_depth(2))
///     .with_filter(DocumentFilter::new().with_strip_whitespace_only_text(true));
///
/// // The parser drops the whitespace between the elements.
/// let mut parser = ByteParser::with_options(&options)?;
/// assert!(parser.push("<a>\n  <b>text</b>\n</a>")?.next_item().is_none());
/// let mut finish = parser.finish()?;
/// let ParserItem::Complete(doc) = finish.next_item().ok_or("missing document")?? else {
///     return Err("unexpected item".into());
/// };
/// assert_eq!(doc.to_xml_string()?, "<a><b>text</b></a>");
///
/// // The third level of elements is too deep.
/// let mut parser = ByteParser::with_options(&options)?;
/// let mut operation = parser.push("<a><b><c/></b></a>")?;
/// let item = operation.next_item().ok_or("missing error")?;
/// let error = item.err().ok_or("the depth limit did not apply")?;
/// assert!(error.is_depth_limit_exceeded());
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// Use a filter when you load a whole document from an event reader:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{DocumentFilter, DocumentLoadOptions, DocumentOptions};
/// use exemel::stream::ReaderOptions;
/// use exemel::stream::adapters::StringEventReader;
///
/// let options = DocumentLoadOptions::from(
///     DocumentOptions::default().with_filter(DocumentFilter::XSD),
/// );
/// let reader = StringEventReader::from_str_with_options(
///     "<schema><!-- notes --></schema>",
///     &ReaderOptions::hardened(),
/// );
/// let doc = Document::parse_with_options(reader, &options, None)?;
/// assert_eq!(doc.to_xml_string()?, "<schema></schema>");
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// [`DocumentLoadOptions`]: crate::dom::DocumentLoadOptions
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[must_use]
pub struct DocumentOptions {
    pub(crate) reader: ReaderOptions,
    pub(crate) filter: DocumentFilter,
    #[cfg(feature = "xinclude")]
    pub(crate) xinclude: Option<super::XIncludeOptions>,
}

impl DocumentOptions {
    /// Returns these options with `XInclude` inclusion loading turned on.
    ///
    /// Inclusion loading is off by default. When it is on, the finish operation of a byte parser or
    /// an event parser returns an inclusion request for each inclusion. These requests appear only
    /// after the parser checks the whole main input. The parser does no I/O, so the caller loads
    /// each resource. The parser applies the filter after the inclusions, so a selection sees the
    /// complete resources. The parsers that load inclusions need the `readwrite-dom` or
    /// `readonly-dom` feature.
    ///
    /// The parser supports `XPointer` selection by ID and by child sequence. For a general `XPath`
    /// expression, the request has a [`selection`](crate::dom::IncludeRequest::selection), and the
    /// caller evaluates it.
    ///
    /// # Limits
    ///
    /// Inclusion loading uses fixed limits: 64 levels of nested inclusions, 10,000 inclusions in
    /// total, and 16 MiB of resource content. These limits do not depend on the reader options of
    /// the main document. XML text for an inclusion counts as its length or the size of its parsed
    /// content, whichever is larger. So entity expansion cannot go past the limit. The parser reads
    /// that XML text with the reader options of these `DocumentOptions`, unless `options` has its
    /// own reader options.
    ///
    /// # Examples
    ///
    /// ```
    /// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # #[cfg(feature = "readwrite-dom")]
    /// use exemel::dom::ByteParser;
    /// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
    /// # use exemel::dom::ReadOnlyByteParser as ByteParser;
    /// use exemel::dom::{DocumentOptions, ParserItem, XIncludeOptions};
    ///
    /// let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
    /// let mut parser = ByteParser::with_options(&options)?;
    /// let xml = concat!(
    ///     r#"<r xmlns:xi="http://www.w3.org/2001/XInclude">"#,
    ///     r#"<xi:include href="part.xml"/></r>"#,
    /// );
    /// assert!(parser.push(xml)?.next_item().is_none());
    ///
    /// let mut finish = parser.finish()?;
    /// finish.set_base_uri("https://example.test/main.xml")?;
    /// let doc = loop {
    ///     match finish.next_item().ok_or("missing document")?? {
    ///         ParserItem::Include(request) => {
    ///             assert_eq!(request.href(), "part.xml");
    ///             request.provide_xml("<part/>")?;
    ///         }
    ///         ParserItem::Resource(request) => request.unavailable(),
    ///         ParserItem::Complete(doc) => break doc,
    ///         _ => return Err("unexpected item".into()),
    ///     }
    /// };
    /// assert!(doc.to_xml_string()?.contains("<part"));
    /// # Ok(())
    /// # }
    /// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
    /// # fn main() {}
    /// ```
    #[cfg(feature = "xinclude")]
    pub const fn with_xinclude(mut self, options: super::XIncludeOptions) -> Self {
        self.xinclude = Some(options);
        self
    }

    /// Returns the inclusion options, or `None` if inclusion loading is off.
    #[cfg(feature = "xinclude")]
    #[must_use]
    pub const fn xinclude(&self) -> Option<super::XIncludeOptions> {
        self.xinclude
    }

    /// Creates options that keep all information and use the default reader options.
    ///
    /// Inclusion loading is off.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns these options with new reader options.
    ///
    /// The reader options control how a byte parser reads the input, for example its limits and
    /// its DTD rules.
    pub const fn with_reader_options(mut self, reader: ReaderOptions) -> Self {
        self.reader = reader;
        self
    }

    /// Returns these options with a new filter.
    ///
    /// The filter selects the information that the document keeps.
    pub const fn with_filter(mut self, filter: DocumentFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Returns the reader options.
    #[must_use]
    pub const fn reader_options(&self) -> &ReaderOptions {
        &self.reader
    }

    /// Returns the filter.
    pub const fn filter(&self) -> DocumentFilter {
        self.filter
    }
}

impl From<ReaderOptions> for DocumentOptions {
    fn from(reader: ReaderOptions) -> Self {
        Self {
            reader,
            filter: DocumentFilter::NONE,
            #[cfg(feature = "xinclude")]
            xinclude: None,
        }
    }
}
