use core::num::NonZeroUsize;

use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use crate::xslt::OutputFormat;

/// Output settings for a transformation by a [`StylesheetForStreaming`](crate::xslt::StylesheetForStreaming).
///
/// The options change the output method and the output chunk size. The streaming engine
/// processes the input in steps and does not build a document tree. It does not support
/// parameters, extension functions, or secondary documents. The collecting reader methods, such
/// as [`StylesheetForStreaming::transform_reader_with_options`](crate::xslt::StylesheetForStreaming::transform_reader_with_options),
/// keep all output and all messages until the transformation ends.
///
/// # Examples
///
/// This example writes text instead of the XML that the stylesheet declares:
///
/// ```
/// use std::num::NonZeroUsize;
/// use exemel::dom::Document;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{OutputFormat, StreamingTransformationOptions, StylesheetForStreaming};
///
/// let stylesheet = Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
///     </xsl:stylesheet>"#))?;
/// let stylesheet = StylesheetForStreaming::compile(stylesheet)?.into_result()?;
/// let options = StreamingTransformationOptions::new()
///     .with_output_format(OutputFormat::Text)
///     .with_output_chunk_size(NonZeroUsize::new(2).ok_or("the chunk size is zero")?);
/// let input = StringEventReader::from_str("<items><item id='123'/><item id='456'/></items>");
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let result = stylesheet.transform_reader_with_options(input, &options, &memory)?;
/// assert_eq!(result.output().to_vec(), b"123456");
/// assert!(result.messages().is_empty());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct StreamingTransformationOptions {
    output_format: Option<OutputFormat>,
    output_chunk_size: NonZeroUsize,
}

impl Default for StreamingTransformationOptions {
    fn default() -> Self {
        Self {
            output_format: None,
            output_chunk_size: DEFAULT_OUTPUT_CHUNK_SIZE,
        }
    }
}

impl StreamingTransformationOptions {
    /// Creates options that keep the output method of the stylesheet and use 65,536-byte chunks.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the output method of the stylesheet for this transformation.
    #[must_use]
    pub fn with_output_format(mut self, format: OutputFormat) -> Self {
        self.output_format = Some(format);
        self
    }

    /// Sets the maximum number of bytes in one output chunk.
    ///
    /// A chunk can end in the middle of a UTF-8 character, so join the chunks before you decode the
    /// text.
    #[must_use]
    pub fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        self
    }

    /// Returns the output method that replaces the method of the stylesheet, if you set one.
    #[must_use]
    pub fn output_format(&self) -> Option<OutputFormat> {
        self.output_format
    }

    /// Returns the maximum number of bytes in one output chunk.
    ///
    /// This value limits each chunk, not the total output.
    #[must_use]
    pub fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }
}
