//! Resolved `xsl:output` settings.

use alloc::collections::BTreeSet;
use alloc::string::String;

use super::OutputMethod;
use compact_str::CompactString;

#[derive(Clone, Debug)]
pub(crate) struct OutputSettings {
    pub(crate) method: OutputMethod,
    /// Whether `method` was set explicitly by an `xsl:output method="..."`. When false, the writer
    /// applies the XSLT 1.0 §16 default: HTML if the first result element is a null-namespace
    /// `html`, otherwise XML.
    pub(crate) method_specified: bool,
    pub(crate) indent: bool,
    pub(crate) cdata_section_elements: BTreeSet<String>,
    pub(crate) omit_xml_declaration: bool,
    pub(crate) standalone: Option<bool>,
    pub(crate) encoding: Option<CompactString>,
    pub(crate) doctype_public: Option<CompactString>,
    pub(crate) doctype_system: Option<CompactString>,
    /// `xsl:output`'s `media-type` (XSLT 1.0 §16), used in the HTML method's injected
    /// `Content-Type` META element. Defaults to `text/html` when absent.
    pub(crate) media_type: Option<CompactString>,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            method: OutputMethod::Xml,
            method_specified: false,
            indent: false,
            cdata_section_elements: BTreeSet::new(),
            omit_xml_declaration: false,
            standalone: None,
            encoding: None,
            doctype_public: None,
            doctype_system: None,
            media_type: None,
        }
    }
}
