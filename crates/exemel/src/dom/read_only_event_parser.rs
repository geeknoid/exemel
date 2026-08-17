use crate::model::XmlEvent;
use crate::{Error, Interner, Result};
use alloc::boxed::Box;
use core::borrow::Borrow;

use super::event_parse_engine::EventParseEngine;
use super::ro_store::RoBuilder;
use super::{DocumentFilter, DocumentFinish, DocumentOptions, ReadOnlyDocument};

/// A session that builds a compact [`ReadOnlyDocument`] from XML events that are already parsed.
///
/// This parser works like the editable `EventParser`, with the same rules for document boundary
/// events, structure checks, filtering, and errors. After the first error, each later call
/// returns that error again. The only difference is the result. The parser builds the compact
/// document directly and never builds an editable document. This is also true when inclusion
/// loading is on.
///
/// # Examples
///
/// ```
/// use exemel::dom::{ParserItem, ReadOnlyEventParser};
/// use exemel::stream::adapters::StringEventReader;
///
/// let mut reader = StringEventReader::from_str("<r>hello</r>");
/// let mut parser = ReadOnlyEventParser::new()?;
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
/// [`ParserItem::Complete`]: crate::dom::ParserItem::Complete
#[derive(Debug)]
#[must_use = "finish the session to obtain the document"]
pub struct ReadOnlyEventParser {
    engine: EventParseEngine<RoBuilder>,
    names: Option<Box<Interner>>,
}

impl ReadOnlyEventParser {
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
    /// use exemel::dom::{DocumentFilter, ReadOnlyEventParser, ParserItem};
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let mut reader = StringEventReader::from_str("<r><!--note--><?app go?>text</r>");
    /// let filter = DocumentFilter::new()
    ///     .with_strip_comments(true)
    ///     .with_strip_processing_instructions(true);
    /// let mut parser = ReadOnlyEventParser::with_filter(filter)?;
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
    /// Returns an error if the event breaks the document structure, if the compact store is full,
    /// or if the event is an unexpanded entity reference. If an earlier call failed, returns that
    /// first error again.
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
    pub fn finish(self) -> Result<DocumentFinish<ReadOnlyDocument>> {
        self.engine.finish()
    }
}
