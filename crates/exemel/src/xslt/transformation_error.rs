use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::{Error, ErrorCategory};
use core::error;

/// The failure of a streaming transformation that collects its result, with the messages from before the failure.
///
/// [`StylesheetForStreaming::transform_reader`](crate::xslt::StylesheetForStreaming::transform_reader)
/// returns this type. The messages include the message of an `xsl:message terminate="yes"`
/// instruction. The engine drops the partial output. The error keeps the original error, and
/// its `Display` text is the text of the original error.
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
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
///       <xsl:template match="item">
///         <row><xsl:message terminate="yes">stop at <xsl:value-of select="@id"/></xsl:message></row>
///       </xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let input = StringEventReader::from_str(r#"<items><item id="1"/><item id="2"/></items>"#);
/// let memory = bytesbuf::mem::GlobalPool::new();
///
/// let Err(error) = stylesheet.transform_reader(input, &memory) else {
///     return Err("the message must stop the transformation".into());
/// };
/// assert_eq!(error.messages(), ["stop at 1"]);
/// assert_eq!(error.category(), error.error().category());
/// assert_eq!(error.to_string(), error.error().to_string());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone)]
pub struct TransformationError {
    error: Error,
    messages: Vec<String>,
}

impl TransformationError {
    pub(super) fn new(error: Error, messages: Vec<String>) -> Self {
        Self { error, messages }
    }

    /// Returns the original I/O, parse, callback, or execution error.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// Returns the messages from before the failure, including a terminating message.
    #[must_use]
    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Returns the category of the original error.
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        self.error.category()
    }

    /// Returns the original error and the messages.
    #[must_use]
    pub fn into_parts(self) -> (Error, Vec<String>) {
        (self.error, self.messages)
    }
}

impl fmt::Display for TransformationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.error.fmt(f)
    }
}

impl error::Error for TransformationError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        self.error.source()
    }
}

impl From<Error> for TransformationError {
    fn from(error: Error) -> Self {
        Self::new(error, Vec::new())
    }
}
