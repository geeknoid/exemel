use alloc::string::String;
use alloc::vec::Vec;
use bytesbuf::BytesView;

/// The complete output and the messages of a successful streaming transformation.
///
/// [`StylesheetForStreaming::transform_reader`](crate::xslt::StylesheetForStreaming::transform_reader)
/// returns this type. The output can be XML, HTML, or text, and it can use several memory
/// segments. It owns its bytes, so it can outlive the input, the stylesheet, and the memory
/// provider. The messages are separate from the output, in the order in which they ran.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::StylesheetForStreaming;
///
/// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="text"/>
///       <xsl:template match="/"><list><xsl:apply-templates select="people/person"/></list></xsl:template>
///       <xsl:template match="person">
///         <item><xsl:message>saw <xsl:value-of select="@name"/></xsl:message><xsl:value-of select="@name"/>;</item>
///       </xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let input = StringEventReader::from_str(r#"<people><person name="Ada"/><person name="Alan"/></people>"#);
/// let memory = bytesbuf::mem::GlobalPool::new();
///
/// let result = stylesheet.transform_reader(input, &memory)?;
/// assert_eq!(result.messages(), ["saw Ada", "saw Alan"]);
/// let (output, messages) = result.into_parts();
/// assert_eq!(output.to_vec(), b"Ada;Alan;");
/// assert_eq!(messages.len(), 2);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct TransformationResult {
    output: BytesView,
    messages: Vec<String>,
}

impl TransformationResult {
    pub(super) fn new(output: BytesView, messages: Vec<String>) -> Self {
        Self { output, messages }
    }

    /// Returns the complete output.
    #[must_use]
    pub fn output(&self) -> &BytesView {
        &self.output
    }

    /// Returns the text of every `xsl:message` that ran, in order.
    #[must_use]
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Returns the output and drops the messages.
    #[must_use]
    pub fn into_output(self) -> BytesView {
        self.output
    }

    /// Returns the output and the messages without copying them.
    #[must_use]
    pub fn into_parts(self) -> (BytesView, Vec<String>) {
        (self.output, self.messages)
    }
}
