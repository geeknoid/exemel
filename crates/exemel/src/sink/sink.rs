use crate::event::Declaration;
use crate::sink::{SinkAttr, SinkNs};

/// Consumes a stream of XML events described with resolved string names.
///
/// Names are strings, so a sink does not need an interner.
/// The streaming writer implements this trait to produce bytes.
/// The DOM builder implements it to build a tree and intern names.
///
/// For a concrete sink that serializes names, attributes and namespace bindings,
/// see the [writer sink example](https://docs.rs/exemel/latest/exemel/stream/adapters/struct.IoEventWriter.html).
pub(crate) trait Sink {
    /// The error type produced by the sink.
    type Error;

    /// Retain the origin of the element or processing instruction just emitted.
    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn event_origin(&mut self, _origin: crate::model::EventOrigin<'_>, _kind: crate::NodeKind) {}

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    fn retain_event_origin(
        &mut self,
        event: &crate::XmlEvent<'_>,
        origin: Option<crate::model::EventOrigin<'_>>,
    ) {
        let Some(origin) = origin else { return };
        let kind = match event {
            crate::XmlEvent::StartElement { .. } => crate::NodeKind::Element,
            crate::XmlEvent::ProcessingInstruction { .. } => crate::NodeKind::ProcessingInstruction,
            _ => return,
        };
        self.event_origin(origin, kind);
    }

    /// Begin the document, with an optional declaration.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), Self::Error>;

    /// Emit a `<!DOCTYPE>` header.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), Self::Error>;

    /// Begin an element with its attributes and namespace declarations.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), Self::Error>;

    /// End the current element (the innermost open one).
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), Self::Error>;

    /// Emit character data.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn text(&mut self, text: &str) -> Result<(), Self::Error>;

    /// Emit a CDATA section.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn cdata(&mut self, text: &str) -> Result<(), Self::Error>;

    /// Emit a comment.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn comment(&mut self, text: &str) -> Result<(), Self::Error>;

    /// Emit a processing instruction.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Self::Error>;

    /// Finish the document.
    ///
    /// # Errors
    /// Returns the sink's error if the operation fails.
    fn end_document(&mut self) -> Result<(), Self::Error>;
}
