use alloc::string::String;

#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::dom::NodeHandle;
#[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
use crate::uri;

#[cfg(feature = "readwrite-dom")]
use super::IncludeSpec;

/// The form in which the caller must supply an `XInclude` resource: XML or text.
///
/// The `parse` attribute of the `xi:include` element selects the mode. The default is XML.
/// [`IncludeRequest::parse_mode`] returns the mode of a request. Supply the resource in that
/// form, because an answer in the other form is an error.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "readwrite-dom")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use exemel::dom::{Document, IncludeParseMode, XIncludeOptions};
/// use exemel::stream::adapters::StringEventReader;
///
/// let xml = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude">
///   <xi:include href="data.xml"/>
///   <xi:include href="notes.txt" parse="text"/>
/// </doc>"#;
/// let mut doc = Document::parse(StringEventReader::from_str(xml))?;
/// let mut session = doc.xinclude_session(&XIncludeOptions::new());
/// while let Some(request) = session.next() {
///     let request = request?;
///     match request.parse_mode() {
///         IncludeParseMode::Xml => request.provide_xml("<data/>")?,
///         IncludeParseMode::Text => request.provide_text("a < b")?,
///     }
/// }
/// session.finish()?;
/// assert!(doc.to_xml_string()?.contains("a &lt; b"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "readwrite-dom"))]
/// # fn main() {}
/// ```
///
/// [`IncludeRequest::parse_mode`]: crate::dom::IncludeRequest::parse_mode
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IncludeParseMode {
    /// The resource is a complete, well-formed XML document.
    ///
    /// Answer with `provide_xml`, `push_xml`, `provide_events`, or `provide`.
    Xml,
    /// The resource is plain text, and the session does not parse it as XML.
    ///
    /// Answer with `provide_text` or `push_text`. The session inserts the text as a text node.
    Text,
}

#[derive(Clone, Debug)]
pub(in crate::dom) struct IncludeDetails {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub id: NodeHandle,
    pub href: String,
    pub base_uri: Option<String>,
    pub parse: IncludeParseMode,
    pub xpointer: Option<String>,
    pub accept: Option<String>,
    pub accept_language: Option<String>,
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub set_xml_id: Option<String>,
}

impl IncludeDetails {
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    pub(super) fn resolved_uri(&self) -> String {
        self.base_uri
            .as_deref()
            .map_or_else(|| self.href.clone(), |base| uri::resolve(base, &self.href))
    }

    #[cfg(feature = "readwrite-dom")]
    pub(super) fn spec(&self) -> IncludeSpec<'_> {
        IncludeSpec {
            href:
                // #[gamma::skip(option.some_to_none, tag = "equivalent", reason = "Dec13 ef38bf8f9b49: This reconstructed spec is only passed to xi_splice_included, which reads set_xml_id; href and parse were checked earlier and are not read here.")]
                Some(&self.href),
            parse:
                // #[gamma::skip(literal.str_to_empty, literal.str_to_xyzzy, tag = "equivalent", reason = "Dec13 640d1c34b808, 650288d2a70e: This reconstructed spec is only passed to xi_splice_included, which reads set_xml_id; href and parse were checked earlier and are not read here.")]
                "xml",
            xpointer: self.xpointer.as_deref(),
            fragid: None,
            set_xml_id: self.set_xml_id.as_deref(),
            accept: self.accept.as_deref(),
            accept_language: self.accept_language.as_deref(),
        }
    }
}
