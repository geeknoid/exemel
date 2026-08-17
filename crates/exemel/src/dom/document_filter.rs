//! Selective retention of XML information while loading a document.

/// A choice of the XML information that a document keeps when a parser builds it.
///
/// A filter can drop comments, processing instructions, whitespace-only text, the XML
/// declaration, and the document type declaration. The default keeps all information. Put a
/// filter in a [`DocumentOptions`] value to use it. The mutable store and the read-only store
/// use the same filter.
///
/// The parser applies the filter after it accepts the XML structure. If inclusion loading is
/// on, the parser loads all inclusions first, and then applies the filter. The filter does not
/// turn off the reader limits, the DTD rules, entity expansion, or namespace processing.
///
/// # Examples
///
/// Drop whitespace-only text, but keep text that `xml:space="preserve"` protects:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{DocumentFilter, DocumentLoadOptions, DocumentOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let filter = DocumentFilter::new().with_strip_whitespace_only_text(true);
/// let options = DocumentLoadOptions::new()
///     .with_document_options(DocumentOptions::new().with_filter(filter));
/// let xml = "<r>\n  <a> </a>\n  <b xml:space='preserve'> </b>\n</r>";
/// let doc = Document::parse_with_options(StringEventReader::from_str(xml), &options, None)?;
/// assert_eq!(doc.to_xml_string()?, r#"<r><a></a><b xml:space="preserve"> </b></r>"#);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// Drop everything except the elements, the attributes, and the text:
///
/// ```
/// # #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # #[cfg(feature = "readwrite-dom")]
/// use exemel::dom::Document;
/// # #[cfg(all(not(feature = "readwrite-dom"), feature = "readonly-dom"))]
/// # use exemel::dom::ReadOnlyDocument as Document;
/// use exemel::dom::{DocumentFilter, DocumentLoadOptions, DocumentOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let filter = DocumentFilter::XSD
///     .with_strip_declaration(true)
///     .with_strip_doctype(true);
/// assert!(filter.strip_comments());
/// let options = DocumentLoadOptions::new()
///     .with_document_options(DocumentOptions::new().with_filter(filter));
/// let xml = "<?xml version='1.0'?><!DOCTYPE r><!-- note --><?app go?><r id='1'>text</r>";
/// let doc = Document::parse_with_options(StringEventReader::from_str(xml), &options, None)?;
/// assert_eq!(doc.to_xml_string()?, r#"<r id="1">text</r>"#);
/// # Ok(())
/// # }
/// # #[cfg(not(any(feature = "readwrite-dom", feature = "readonly-dom")))]
/// # fn main() {}
/// ```
///
/// [`DocumentOptions`]: crate::dom::DocumentOptions
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[must_use]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent retention choices, not lifecycle states"
)]
pub struct DocumentFilter {
    pub(crate) comments: bool,
    pub(super) processing_instructions: bool,
    pub(super) whitespace_only_text: bool,
    pub(crate) declaration: bool,
    pub(crate) doctype: bool,
}

impl DocumentFilter {
    /// Creates a filter that keeps all information.
    pub const fn new() -> Self {
        Self::NONE
    }

    /// A filter that keeps all information.
    pub const NONE: Self = Self {
        comments: false,
        processing_instructions: false,
        whitespace_only_text: false,
        declaration: false,
        doctype: false,
    };

    /// A filter that drops comments and processing instructions.
    ///
    /// Use it to load an XSD schema. It keeps all text and the XSD annotations.
    pub const XSD: Self = Self::NONE
        .with_strip_comments(true)
        .with_strip_processing_instructions(true);

    /// A filter that keeps all information, for loading a Schematron schema.
    ///
    /// The content of `<let>` fragments stays visible to `XPath`. An assertion can select the
    /// comments and the processing instructions inside a fragment, so the filter keeps them.
    pub const SCHEMATRON: Self = Self::NONE;

    /// A filter that keeps all information, for loading an XSLT stylesheet.
    ///
    /// The stylesheet can read its own complete tree through `document('')`.
    pub const XSLT: Self = Self::NONE;

    /// Returns `true` if the filter drops comments.
    #[must_use]
    pub const fn strip_comments(&self) -> bool {
        self.comments
    }

    /// Returns `true` if the filter drops processing instructions.
    #[must_use]
    pub const fn strip_processing_instructions(&self) -> bool {
        self.processing_instructions
    }

    /// Returns `true` if the filter drops whitespace-only text.
    ///
    /// Text that `xml:space="preserve"` protects always stays.
    #[must_use]
    pub const fn strip_whitespace_only_text(&self) -> bool {
        self.whitespace_only_text
    }

    /// Returns `true` if the filter drops the XML declaration.
    #[must_use]
    pub const fn strip_declaration(&self) -> bool {
        self.declaration
    }

    /// Returns `true` if the filter drops the document type declaration.
    #[must_use]
    pub const fn strip_doctype(&self) -> bool {
        self.doctype
    }

    /// Returns this filter with comments dropped (`true`) or kept (`false`).
    pub const fn with_strip_comments(mut self, strip: bool) -> Self {
        self.comments = strip;
        self
    }

    /// Returns this filter with processing instructions dropped (`true`) or kept (`false`).
    pub const fn with_strip_processing_instructions(mut self, strip: bool) -> Self {
        self.processing_instructions = strip;
        self
    }

    /// Returns this filter with whitespace-only text dropped (`true`) or kept (`false`).
    ///
    /// Whitespace-only text is text that contains only spaces, tabs, and line breaks. The filter
    /// keeps this text inside an element with `xml:space="preserve"` and inside its descendants.
    /// A descendant with `xml:space="default"` removes this protection again.
    /// The filter also drops whitespace between elements in content that mixes elements and
    /// text, so it can lose information. It does not follow the XSLT rules for whitespace.
    /// Adjacent text and CDATA count as one run of text. This is also true when the filter
    /// drops a comment or a processing instruction between them.
    pub const fn with_strip_whitespace_only_text(mut self, strip: bool) -> Self {
        self.whitespace_only_text = strip;
        self
    }

    /// Returns this filter with the XML declaration dropped (`true`) or kept (`false`).
    pub const fn with_strip_declaration(mut self, strip: bool) -> Self {
        self.declaration = strip;
        self
    }

    /// Returns this filter with the document type declaration dropped (`true`) or kept (`false`).
    ///
    /// The document keeps the ID declarations and the unparsed entities from the DTD. DTD
    /// parsing and entity expansion still follow the reader options.
    pub const fn with_strip_doctype(mut self, strip: bool) -> Self {
        self.doctype = strip;
        self
    }
}
