use bytesbuf::mem::Memory;

use super::transformation_collector::TransformationCollector;
use super::{
    StreamingTransformationOptions, StylesheetForStreaming, TransformationError,
    TransformationResult,
};
use crate::stream::adapters::EventReader;

impl StylesheetForStreaming {
    /// Transforms the events of an event reader and collects the output and the messages.
    ///
    /// The reader can be owned or borrowed, including a `&mut dyn EventReader`. To give input, use
    /// [`StringEventReader::from_str`](crate::stream::adapters::StringEventReader::from_str),
    /// [`Document::events`](crate::dom::Document::events), or, with the `std` feature,
    /// `IoEventReader::from_file` or `IoEventReader::from_reader`. The engine reads the input in
    /// steps, but it keeps the complete output until the end. This method does not need the `std`
    /// feature.
    ///
    /// The events must have the same form as the events of the readers in this crate. Namespaces
    /// are resolved, entities are expanded, and text and attribute values are normalized. The start
    /// and end document events are present, and the reader does not recover from errors. The input
    /// must have the record shape that [`StylesheetForStreaming`] describes. The engine rejects DTD
    /// events and entity reference events. Set parser rules and limits on the reader, because this
    /// method cannot read the configuration of the reader. The limits of the transformation still
    /// apply.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::stream::{DtdPolicy, ReaderOptions};
    /// use exemel::xslt::StylesheetForStreaming;
    ///
    /// let stylesheet = Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output method="xml" omit-xml-declaration="yes"/>
    ///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
    ///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
    ///     </xsl:stylesheet>"#))?;
    /// let stylesheet = StylesheetForStreaming::compile(stylesheet)?.into_result()?;
    /// let options = ReaderOptions::default()
    ///     .with_dtd(DtdPolicy::Prohibit)
    ///     .with_max_document_size(1024);
    /// let reader = StringEventReader::from_str_with_options("<items><item id='7'/></items>", &options);
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let result = stylesheet.transform_reader(reader, &memory)?;
    /// assert_eq!(result.output().to_vec(), b"<out><value>7</value></out>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a [`TransformationError`] for a reader error, an input with the wrong shape, an
    /// execution error, or a resource limit. The error keeps the messages from before the failure,
    /// but never the partial output.
    pub fn transform_reader<'a>(
        &self,
        reader: impl EventReader<'a>,
        memory: &(dyn Memory + Sync),
    ) -> Result<TransformationResult, TransformationError> {
        self.transform_reader_with_options(
            reader,
            &StreamingTransformationOptions::default(),
            memory,
        )
    }

    /// Transforms the events of an event reader with an output method and a chunk size that you choose.
    ///
    /// The input rules are the same as for [`Self::transform_reader`]. The parser options belong to
    /// the reader, not to these output options. This method reads every item of each push. After the
    /// reader has no more events, it finishes the session, even for an empty input. See
    /// [`StreamingTransformationOptions`] for an example.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::transform_reader`].
    pub fn transform_reader_with_options<'a>(
        &self,
        mut reader: impl EventReader<'a>,
        options: &StreamingTransformationOptions,
        memory: &(dyn Memory + Sync),
    ) -> Result<TransformationResult, TransformationError> {
        let mut transform = self.transform_events_with_options(options, memory)?;
        let mut collector = TransformationCollector::default();
        let result = (|| {
            while let Some(event) = reader.next_event() {
                collector.extend(transform.push(&event?)?)?;
            }
            transform.finish()
        })();
        collector.finish(result)
    }
}
