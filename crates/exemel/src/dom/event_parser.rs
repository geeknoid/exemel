use crate::model::XmlEvent;
use crate::{Error, Interner, Result};
use alloc::boxed::Box;
use core::borrow::Borrow;

use super::event_parse_engine::EventParseEngine;
use super::{DocumentFilter, DocumentFinish, DocumentOptions, DocumentSink};

/// A session that builds an editable [`Document`] from XML events that are already parsed.
///
/// Use this parser when the events come from another source, for example a reader with special
/// options or a program that makes events. Give it the events of one document in order, with
/// the `StartDocument` and `EndDocument` events. The parser checks the structure of the events
/// before it applies the filter. It uses each event at once and does not keep a borrow of it.
/// When the events end, call [`finish`](Self::finish) and advance the returned [`DocumentFinish`]
/// until it returns [`ParserItem::Complete`].
///
/// The parser cannot get DTD information that the events do not carry. It does not expand entity
/// references. If it gets an `EntityReference` event, it fails with an unsupported-feature
/// error, so expand the references before you push the events. Reader options do not apply,
/// because the events are already parsed.
///
/// # The first error
///
/// After the first error, the session stops. Each later call to a push method or to `finish`
/// returns a copy of that first error, and [`failure`](Self::failure) returns it too.
///
/// # Examples
///
/// Copy the events of a reader into a document:
///
/// ```
/// use exemel::dom::{EventParser, ParserItem};
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str("<r>hello</r>");
/// let mut parser = EventParser::new()?;
/// while let Some(event) = reader.next_event() {
///     parser.push(&event?)?;
/// }
///
/// let mut completion = parser.finish()?;
/// let item = completion.next_item().ok_or("missing document")??;
/// let ParserItem::Complete(doc) = item else {
///     return Err("expected the document".into());
/// };
/// assert_eq!(doc.root().as_node().string_value(), "hello");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// Build a document from events that a program makes:
///
/// ```
/// use exemel::dom::{EventParser, ParserItem};
/// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
///
/// let attributes = [Attribute { name: XmlName::new("code"), value: "7" }];
/// let events = [
///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
///     XmlEvent::start_element(XmlName::new("item")).with_attributes(&attributes)?,
///     XmlEvent::text("value"),
///     XmlEvent::end_element(XmlName::new("item")),
///     XmlEvent::new(EventKind::EndDocument),
/// ];
///
/// let mut parser = EventParser::new()?;
/// parser.push_many(&events)?;
/// let item = parser.finish()?.next_item().ok_or("missing document")??;
/// let ParserItem::Complete(doc) = item else {
///     return Err("expected the document".into());
/// };
/// assert_eq!(doc.to_xml_string()?, r#"<item code="7">value</item>"#);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// After an error, every later call returns the same error:
///
/// ```
/// use exemel::dom::EventParser;
/// use exemel::model::{EventKind, XmlEvent, XmlName};
///
/// let mut parser = EventParser::new()?;
/// parser.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
/// let first = parser.push(&XmlEvent::end_element(XmlName::new("r"))).err().ok_or("no error")?;
/// let again = parser.push(&XmlEvent::text("later")).err().ok_or("no error")?;
/// assert_eq!(first, again);
/// assert_eq!(parser.failure(), Some(&first));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`Document`]: crate::dom::Document
/// [`ParserItem::Complete`]: crate::dom::ParserItem::Complete
#[derive(Debug)]
#[must_use = "finish the session to obtain the document"]
pub struct EventParser {
    engine: EventParseEngine<DocumentSink>,
    names: Option<Box<Interner>>,
}

impl EventParser {
    /// Creates an event parser that keeps all the information in the events.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left. Each document
    /// gets a unique identity from a counter that the whole process shares.
    pub fn new() -> Result<Self> {
        Self::with_filter(DocumentFilter::NONE)
    }

    /// Creates an event parser that keeps only the information that `filter` selects.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::{DocumentFilter, EventParser, ParserItem};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str("<r><!--note--><?app go?>text</r>");
    /// let filter = DocumentFilter::new()
    ///     .with_strip_comments(true)
    ///     .with_strip_processing_instructions(true);
    /// let mut parser = EventParser::with_filter(filter)?;
    /// while let Some(event) = reader.next_event() {
    ///     parser.push(&event?)?;
    /// }
    ///
    /// let item = parser.finish()?.next_item().ok_or("missing document")??;
    /// let ParserItem::Complete(doc) = item else {
    ///     return Err("expected the document".into());
    /// };
    /// assert_eq!(doc.to_xml_string()?, "<r>text</r>");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left.
    pub fn with_filter(filter: DocumentFilter) -> Result<Self> {
        Self::with_options(&DocumentOptions::default().with_filter(filter))
    }

    /// Creates an event parser with a filter and, if you want, inclusion loading.
    ///
    /// The parser uses the filter and the `XInclude` options of `options`. The reader options do
    /// not apply to the events, because the events are already parsed. If inclusion loading is
    /// on, the parser reads included XML with these reader options, unless the `XIncludeOptions`
    /// have their own reader options.
    ///
    /// # Errors
    ///
    /// Returns a capacity error if the process has no document identities left.
    pub fn with_options(options: &DocumentOptions) -> Result<Self> {
        Ok(Self {
            engine: EventParseEngine::new(options)?,
            names: None,
        })
    }

    /// Returns the first error of this session, or `None` if no error occurred.
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        self.engine.failure()
    }

    /// Adds one event to the document.
    ///
    /// The parser does not keep a borrow of `event`.
    ///
    /// # Errors
    ///
    /// Returns an error if the event breaks the document structure, if the document is full, or if
    /// the event is an unexpanded entity reference. If an earlier call failed, returns that first
    /// error again.
    pub fn push(&mut self, event: &XmlEvent<'_, '_>) -> Result<()> {
        self.push_with_origin(event, event.event_origin())
    }

    /// Adds one event to the document, together with the place that the event came from.
    ///
    /// Pass [`XmlEvent::event_origin`] to keep the source URI of the event. The parser copies the
    /// URI and keeps no borrow. If `origin` is `None`, the method uses the origin of `event`, the
    /// same as [`push`](Self::push).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`push`](Self::push).
    pub fn push_with_origin(
        &mut self,
        event: &XmlEvent<'_, '_>,
        origin: Option<crate::model::EventOrigin<'_>>,
    ) -> Result<()> {
        self.engine.push_with_origin(event, &mut self.names, origin)
    }

    /// Adds events in order, and stops at the first error.
    ///
    /// The events can be owned values or references.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`push`](Self::push). The events before the failing event stay in
    /// the document, but the session cannot continue.
    pub fn push_many<'names, 'input: 'names>(
        &mut self,
        events: impl IntoIterator<Item = impl Borrow<XmlEvent<'names, 'input>>>,
    ) -> Result<()> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        for event in events {
            self.push(event.borrow())?;
        }
        Ok(())
    }

    /// Ends the events and returns the operation that completes the document.
    ///
    /// Advance the returned [`DocumentFinish`] until it returns `ParserItem::Complete` with the
    /// document. If inclusion loading is off, the first item is the document.
    ///
    /// # Errors
    ///
    /// Returns the first error of the session, or an error if the events did not finish the
    /// document. For example, an open element, a missing `EndDocument` event, or a missing
    /// document element is an error.
    pub fn finish(self) -> Result<DocumentFinish<super::Document>> {
        self.engine.finish()
    }
}
