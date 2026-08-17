use super::validate::stream::EventValidator as EventValidatorEngine;
use core::fmt;

use super::{AssessmentError, SchemaForStreaming};
use crate::Interner;
#[cfg(any(test, feature = "std"))]
use crate::XmlEvent;
use alloc::boxed::Box;
use core::borrow::Borrow;

/// A session that validates XML events against a [`SchemaForStreaming`] without a document tree.
///
/// Get a session from [`SchemaForStreaming::validate_events`] or
/// [`SchemaForStreaming::validate_events_with_workspace`]. Push the events of one document in
/// order, from `StartDocument` to `EndDocument`. Then call [`Self::finish`] to get the
/// [`ValidationReport`]. A successful push is not a verdict. Only `finish` tells you if the
/// document is valid.
///
/// The session never changes to tree validation.
///
/// # Event rules
///
/// - Each name carries its resolved namespace URI. A reader with the default options gives
///   names in this form.
/// - Entity references are already expanded. A `Doctype` or `EntityReference` event stops the
///   session with an error.
/// - The events form one well-formed document, including the `StartDocument` and `EndDocument`
///   events.
/// - An `xsi:type` or `xsi:nil` attribute stops the session with an error. Streaming validation
///   does not support them.
///
/// The session uses the borrowed data of an event only during the push. It keeps no reference to
/// the event. The names in different events can come from different readers. An event from
/// [`StringEventReader`] or another reader goes in without a copy. The session copies the names
/// of an event that you build yourself, such as with [`XmlEvent::new`], into its own name table.
///
/// The session does not limit the size of the input. Configure the parse limits on the code that
/// produces the events. The work limit of the schema still applies (see
/// [`SchemaForStreaming::with_max_validation_work`]).
///
/// # Failures
///
/// A push returns an error only when the session cannot continue:
///
/// - [`AssessmentError::Parse`] when the events do not form a well-formed document, for example
///   when an end tag does not match its start tag.
/// - [`AssessmentError::Processing`] when a limit runs out or the input uses an unsupported
///   feature.
///
/// After an error, the session keeps the error. Each later push and [`Self::finish`] return the
/// same error again and use no input. A schema violation is not an error. The session records it,
/// keeps checking that the XML is well formed, and reports it from [`Self::finish`].
///
/// This type works without the `std` feature. It is `Send` but not `Sync`.
///
/// # Examples
///
/// Push the events from a reader, then read the report:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::SchemaForStreaming;
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="n" type="xs:int"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = SchemaForStreaming::compile(source)?.into_result()?;
///
/// for (xml, expected) in [("<n>42</n>", true), ("<n>forty-two</n>", false)] {
///     let mut session = schema.validate_events();
///     let mut reader = StringEventReader::from_str(xml);
///     while let Some(event) = reader.next_event() {
///         session.push(&event?)?;
///     }
///     let report = session.finish()?;
///     assert_eq!(report.is_valid(), expected);
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// An error stays with the session:
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::model::{EventKind, XmlEvent, XmlName};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xsd::{AssessmentError, SchemaForStreaming};
///
/// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
///   <xs:element name="n" type="xs:int"/>
/// </xs:schema>"#;
/// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
/// let schema = SchemaForStreaming::compile(source)?.into_result()?;
///
/// let mut session = schema.validate_events();
/// session.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
/// session.push(&XmlEvent::start_element(XmlName::new("n")))?;
///
/// // The end tag does not match the start tag.
/// let error = session.push(&XmlEvent::end_element(XmlName::new("m"))).err().ok_or("no error")?;
/// assert!(matches!(error, AssessmentError::Parse(_)));
///
/// // Later calls return the same error.
/// assert!(session.push(&XmlEvent::new(EventKind::EndDocument)).is_err());
/// assert!(matches!(session.finish(), Err(AssessmentError::Parse(_))));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`StringEventReader`]: crate::stream::adapters::StringEventReader
/// [`XmlEvent::new`]: crate::model::XmlEvent::new
/// [`ValidationReport`]: super::ValidationReport
#[must_use = "finish is required for a validation verdict"]
pub struct EventValidator<'schema> {
    events: EventValidatorEngine<'schema>,
    failure: Option<AssessmentError>,
    names: Option<Box<Interner>>,
}

impl fmt::Debug for EventValidator<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventValidator")
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

impl<'schema> EventValidator<'schema> {
    pub(super) fn new(checked: &'schema SchemaForStreaming) -> Self {
        Self {
            events: EventValidatorEngine::document(&checked.schema.inner, &checked.plans),
            failure: None,
            names: None,
        }
    }

    #[cfg(feature = "std")]
    pub(super) fn native(checked: &'schema SchemaForStreaming) -> Self {
        Self {
            events: EventValidatorEngine::native(&checked.schema.inner, &checked.plans),
            failure: None,
            names: None,
        }
    }

    pub(super) fn with_workspace(
        checked: &'schema SchemaForStreaming,
        workspace: &'schema mut super::ValidationWorkspace,
    ) -> Self {
        Self {
            events: EventValidatorEngine::with_workspace(
                &checked.schema.inner,
                &checked.plans,
                workspace,
            ),
            failure: None,
            names: None,
        }
    }

    #[cfg(feature = "std")]
    pub(super) fn native_with_workspace(
        checked: &'schema SchemaForStreaming,
        workspace: &'schema mut super::ValidationWorkspace,
    ) -> Self {
        Self {
            events: EventValidatorEngine::native_with_workspace(
                &checked.schema.inner,
                &checked.plans,
                workspace,
            ),
            failure: None,
            names: None,
        }
    }

    /// Consume one event. Successful pushes are not a final verdict.
    ///
    /// # Errors
    /// Processing failures stop the session. Later pushes return
    /// the original error without consuming input.
    #[cfg(any(test, feature = "std"))]
    pub(crate) fn push_raw(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
    ) -> Result<(), AssessmentError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        match self.events.push(event, names) {
            Ok(()) => Ok(()),
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Validates one event and keeps none of its borrowed data.
    ///
    /// A successful push is not a verdict. Call [`Self::finish`] after the last event to learn if
    /// the document is valid. See the [type documentation](Self) for the event rules.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let mut session = schema.validate_events();
    /// let mut reader = StringEventReader::from_str("<n>not a number</n>");
    /// while let Some(event) = reader.next_event() {
    ///     // A schema violation does not make the push fail.
    ///     session.push(&event?)?;
    /// }
    /// assert!(!session.finish()?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`AssessmentError::Parse`] when the event breaks the XML structure. Returns
    /// [`AssessmentError::Processing`] when a limit runs out or the event uses an unsupported
    /// feature. After an error, each later push returns the first error again and uses no input.
    #[inline]
    pub fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<(), AssessmentError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = if let Some((event, names)) = event.lending_raw_parts() {
            self.events.push(event, names)
        } else {
            self.push_converted(event)
        };
        match result {
            Ok(()) => Ok(()),
            Err(error) => Err(self.fail(error)),
        }
    }

    fn push_converted(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
    ) -> Result<(), AssessmentError> {
        let event =
            // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
            crate::normalized_event::normalize(event, &mut self.names)?;
        let (event, names) = event.parts();
        self.events.push(event, names)
    }

    #[cold]
    fn fail(&mut self, error: AssessmentError) -> AssessmentError {
        self.failure = Some(error.clone());
        error
    }

    /// Validates a sequence of events in order, without collecting them first.
    ///
    /// This method calls [`Self::push`] for each event. It accepts events or references to
    /// events.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::SchemaForStreaming;
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// let events = [
    ///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
    ///     XmlEvent::start_element(XmlName::new("n")),
    ///     XmlEvent::text("42"),
    ///     XmlEvent::end_element(XmlName::new("n")),
    ///     XmlEvent::new(EventKind::EndDocument),
    /// ];
    /// let mut session = schema.validate_events();
    /// session.push_many(&events)?;
    /// assert!(session.finish()?.is_valid());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Stops at the first event that fails and returns the error from [`Self::push`]. The
    /// session keeps that error.
    pub fn push_many<'e>(
        &mut self,
        events: impl IntoIterator<Item = impl Borrow<crate::model::XmlEvent<'e, 'e>>>,
    ) -> Result<(), AssessmentError> {
        for event in events {
            self.push(event.borrow())?;
        }
        Ok(())
    }

    /// Ends the session and returns the validation report of the document.
    ///
    /// The report is the verdict. A schema violation gives a report that is not valid, not an
    /// error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::model::{EventKind, XmlEvent, XmlName};
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xsd::{AssessmentError, SchemaForStreaming};
    ///
    /// let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    ///   <xs:element name="n" type="xs:int"/>
    /// </xs:schema>"#;
    /// let source = ReadOnlyDocument::parse(StringEventReader::from_str(xsd))?;
    /// let schema = SchemaForStreaming::compile(source)?.into_result()?;
    ///
    /// // The events stop before the end tag of `n`.
    /// let mut session = schema.validate_events();
    /// session.push(&XmlEvent::new(EventKind::StartDocument { declaration: None }))?;
    /// session.push(&XmlEvent::start_element(XmlName::new("n")))?;
    /// assert!(matches!(session.finish(), Err(AssessmentError::Parse(_))));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the error of an earlier failed push. Returns [`AssessmentError::Parse`] when the
    /// document is not complete, for example when an element is still open. Returns
    /// [`AssessmentError::Processing`] when a finding about a limit or an unsupported feature
    /// stopped validation.
    pub fn finish(self) -> Result<super::ValidationReport, AssessmentError> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.events.finish()
    }
}
