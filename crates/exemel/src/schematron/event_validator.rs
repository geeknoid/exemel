use super::schematron_for_streaming::EventValidator as EventValidatorEngine;
use core::fmt;

use super::validation_messages::{MessageOutput, QueuedEvent};
use super::{SchematronForStreaming, ValidationMessage, ValidationMessages};
use crate::model::XmlEvent;
use crate::{Error, Interner, Position, Result};
use alloc::boxed::Box;
use core::borrow::Borrow;
use core::mem;

/// A session that validates XML events against a streaming schema, without a document tree.
///
/// [`SchematronForStreaming::validate_events`] creates the session. It works without `std`.
/// Push normalized events with resolved namespaces, including `StartDocument` and
/// `EndDocument`. Each push returns a [`ValidationMessages`] operation. Drain it through
/// `None`, and call [`Self::finish`] after the last event. Each event stays borrowed until you
/// drain or drop its operation.
///
/// The session keeps no findings. The producer of the events applies the parse limits. If an
/// operation fails, or if you drop it before `None`, the session ends. Later calls return the
/// same error.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::{EventReader, StringEventReader};
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let mut input = StringEventReader::from_str("<list><item id='1'/><item/></list>");
/// let mut validation = schema.validate_events();
/// let mut texts = Vec::new();
/// while let Some(event) = input.next_event() {
///     for message in validation.push(&event?)? {
///         texts.push(message?.text().to_owned());
///     }
/// }
/// validation.finish()?;
/// assert_eq!(texts, ["No id."]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A push borrows its input until the iterator is drained or dropped:
///
/// ```compile_fail,E0505
/// # fn example(checked: &exemel::schematron::SchematronForStreaming) {
/// let mut validation = checked.validate_events();
/// let event = exemel::model::XmlEvent::new(
///     exemel::model::EventKind::StartDocument { declaration: None },
/// );
/// let mut findings = validation.push(&event).unwrap();
/// drop(event);
/// findings.next();
/// # }
/// ```
#[must_use = "finish is required for completed validation"]
pub struct EventValidator<'schema> {
    events: Option<EventValidatorEngine<'schema>>,
    failure: Option<Error>,
    names: Option<Box<Interner>>,
    /// A single-event push has not drained, so the session is cancelled unless it does.
    pending: bool,
    /// The error of the pending push, yielded after its queued findings.
    error: Option<Error>,
}

impl fmt::Debug for EventValidator<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventValidator")
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

impl<'schema> EventValidator<'schema> {
    pub(super) fn new(checked: &'schema SchematronForStreaming) -> Self {
        Self {
            events: Some(EventValidatorEngine::new(checked)),
            failure: None,
            names: None,
            pending: false,
            error: None,
        }
    }

    /// Returns an operation that validates one event and yields its findings.
    ///
    /// The session validates the event when you first call `next` on the operation. The
    /// [type documentation](Self) shows a full loop.
    ///
    /// # Errors
    ///
    /// Returns an error if the session failed or was cancelled before. The operation yields a
    /// processing error once, and the session keeps it for later calls.
    pub fn push<'a>(&'a mut self, event: &'a XmlEvent<'_, '_>) -> Result<ValidationMessages<'a>> {
        self.check_usable()?;
        self.pending = true;
        Ok(ValidationMessages::queued(self, event))
    }

    /// Returns an operation that validates many events and yields their findings.
    ///
    /// The items can be owned events or references to events. The operation reads the next
    /// event only when it needs more findings, so it reads no event until you call `next`. After
    /// an error, it reads no more events. If you drop the operation before `None`, the session
    /// ends.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
    /// use exemel::schematron::SchematronForStreaming;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    ///
    /// let id = [Attribute { name: XmlName::new("id"), value: "7" }];
    /// let events = [
    ///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
    ///     XmlEvent::start_element(XmlName::new("list")),
    ///     XmlEvent::start_element(XmlName::new("item")).with_attributes(&id)?,
    ///     XmlEvent::end_element(XmlName::new("item")),
    ///     XmlEvent::start_element(XmlName::new("item")),
    ///     XmlEvent::end_element(XmlName::new("item")),
    ///     XmlEvent::end_element(XmlName::new("list")),
    ///     XmlEvent::new(EventKind::EndDocument),
    /// ];
    /// let mut validation = schema.validate_events();
    /// let findings = validation.push_many(&events)?.collect::<exemel::Result<Vec<_>>>()?;
    /// validation.finish()?;
    /// assert_eq!(findings.len(), 1);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::push`].
    pub fn push_many<'a, 'e: 'a, I, E>(&'a mut self, events: I) -> Result<ValidationMessages<'a>>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<XmlEvent<'e, 'e>> + Send + 'a,
    {
        let mut engine = self.take_events()?;
        let output = MessageOutput::default();
        let sink = output.clone();
        let events = events.into_iter();
        let mut names = self.names.take();
        Ok(ValidationMessages::new(
            Box::pin(async move {
                let result: Result<()> = async {
                    for event in events {
                        let event =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
                        crate::normalized_event::normalize(event.borrow(), &mut names)?;
                        let (event, names) = event.parts();
                        engine.push_and_deliver(event, names, &sink).await?;
                    }
                    Ok(())
                }
                .await;
                self.names = names;
                match result {
                    Ok(()) => {
                        self.events = Some(engine);
                        Ok(())
                    }
                    Err(error) => {
                        self.failure = Some(error.clone());
                        Err(error)
                    }
                }
            }),
            output,
        ))
    }

    /// Ends the session, and returns `Ok` only if the input was a complete document.
    ///
    /// Call it after you drain the operation of the `EndDocument` event.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::ReadOnlyDocument;
    /// use exemel::model::{EventKind, XmlEvent};
    /// use exemel::schematron::SchematronForStreaming;
    /// use exemel::stream::adapters::StringEventReader;
    ///
    /// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
    ///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
    /// ))?)?
    /// .into_result()?;
    ///
    /// let mut validation = schema.validate_events();
    /// let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    /// assert_eq!(validation.push(&start)?.count(), 0);
    /// // The input has no `EndDocument` event, so it is incomplete.
    /// assert!(validation.finish().is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the earlier error of the session, a cancellation error, or an error for
    /// incomplete input.
    pub fn finish(mut self) -> Result<()> {
        self.take_events()?.finish()
    }

    fn take_events(&mut self) -> Result<EventValidatorEngine<'schema>> {
        self.check_usable()?;
        Ok(self
            .events
            .take()
            .expect("a usable session holds its engine"))
    }

    /// Reject a failed session, or one whose last push did not drain.
    fn check_usable(&mut self) -> Result<()> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if mem::take(&mut self.pending) {
            self.events = None;
        }
        if self.events.is_none() {
            let error =
                Error::cancelled(Position::START).with_context("Schematron validation cancelled");
            self.failure = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }
}

impl QueuedEvent for EventValidator<'_> {
    fn process(&mut self, event: &XmlEvent<'_, '_>) {
        let engine = self
            .events
            .as_mut()
            .expect("a pushed session holds its engine");
        self.error = crate::normalized_event::normalize(event, &mut self.names)
            .and_then(|event| {
                let (event, names) = event.parts();
                engine.push(event, names)
            })
            .err();
    }

    fn next_message(&mut self) -> Option<Result<ValidationMessage>> {
        if let Some(message) = self
            .events
            .as_mut()
            .and_then(EventValidatorEngine::pop_message)
        {
            return Some(Ok(message));
        }
        self.pending = false;
        let error = self.error.take()?;
        self.failure = Some(error.clone());
        Some(Err(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EventKind, XmlName};
    use core::ptr;

    fn checked() -> SchematronForStreaming {
        SchematronForStreaming::check(
            crate::schematron::test_compile::compile_schema("<schema/>", |_| None).expect("schema"),
            "#ALL",
        )
        .expect("streaming schema")
    }

    #[test]
    fn batch_event_validation_retains_the_normalization_interner_between_operations() {
        let checked = checked();
        let mut validator = checked.validate_events();
        let first = [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("root")),
        ];
        for finding in validator.push_many(&first).expect("start batch") {
            finding.expect("no failure");
        }
        let retained = ptr::from_ref(
            validator
                .names
                .as_deref()
                .expect("retained public-event names"),
        );
        let second = [
            XmlEvent::end_element(XmlName::new("root")),
            XmlEvent::new(EventKind::EndDocument),
        ];
        for finding in validator.push_many(&second).expect("end batch") {
            finding.expect("no failure");
        }
        assert_eq!(
            ptr::from_ref(validator.names.as_deref().expect("same public-event names")),
            retained
        );
        validator.finish().expect("complete document");
    }
}
