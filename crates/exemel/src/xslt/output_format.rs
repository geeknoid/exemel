//! Result serialization formats for incremental XSLT transformations.

use super::result::OutputMethod;

/// The output method for one transformation: XML, HTML, or text.
///
/// An output format replaces the `method` attribute of `xsl:output` for one transformation. It
/// does not change the compiled stylesheet. The other `xsl:output` settings, such as
/// `omit-xml-declaration`, stay in effect. Set it with
/// [`TransformationOptions::with_output_format`](crate::xslt::TransformationOptions::with_output_format)
/// or [`StreamingTransformationOptions::with_output_format`](crate::xslt::StreamingTransformationOptions::with_output_format).
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{OutputFormat, Stylesheet, TransformationItem, TransformationOptions};
///
/// let stylesheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:template match="/"><p>Hi<br/></p></xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let source = Document::parse(StringEventReader::from_str("<doc/>"))?;
/// let memory = bytesbuf::mem::GlobalPool::new();
///
/// let options = TransformationOptions::new().with_output_format(OutputFormat::Html);
/// let mut output = Vec::new();
/// for item in stylesheet.transform_with_options(&source, options, &memory) {
///     if let TransformationItem::Output(chunk) = item? {
///         output.extend(chunk.to_vec());
///     }
/// }
///
/// // HTML output writes an empty `br` element without a closing slash.
/// assert_eq!(String::from_utf8(output)?, "<p>Hi<br></p>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OutputFormat {
    /// Writes the result as XML.
    Xml,
    /// Writes the result as HTML.
    Html,
    /// Writes only the character data of the result.
    Text,
}

impl From<OutputFormat> for OutputMethod {
    fn from(format: OutputFormat) -> Self {
        match format {
            OutputFormat::Xml => Self::Xml,
            OutputFormat::Html => Self::Html,
            OutputFormat::Text => Self::Text,
        }
    }
}
