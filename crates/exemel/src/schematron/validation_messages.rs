use alloc::boxed::Box;
use alloc::sync::Arc;
use core::fmt;
use core::future::poll_fn;
use core::task::Poll;
use core::task::{Context, Waker};
use core::{iter::FusedIterator, pin::Pin};

use super::ValidationMessage;
use crate::model::XmlEvent;
use crate::{Result, SpinCell};

#[derive(Clone, Default)]
pub(super) struct MessageOutput(Arc<SpinCell<Option<ValidationMessage>>>);

impl MessageOutput {
    pub(super) async fn deliver(&self, message: ValidationMessage) {
        *self.0.borrow_mut() = Some(message);
        poll_fn(|_| {
            if self.0.borrow_mut().is_none() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }

    pub(super) fn take(&self) -> Option<ValidationMessage> {
        self.0.borrow_mut().take()
    }
}

/// A session that validates one event without suspension and queues its findings.
pub(super) trait QueuedEvent {
    /// Validate `event`, retaining any error until the queue drains.
    fn process(&mut self, event: &XmlEvent<'_, '_>);

    /// The next queued finding, then the retained error once, then `None` when the push ends.
    fn next_message(&mut self) -> Option<Result<ValidationMessage>>;
}

enum Work<'a> {
    Suspending(
        Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>,
        MessageOutput,
    ),
    Queued(
        &'a mut (dyn QueuedEvent + Send + 'a),
        Option<&'a XmlEvent<'a, 'a>>,
    ),
    Done,
}

/// An operation that yields the findings of one event, one byte chunk, or the end of byte input.
///
/// The `push` and `finish` methods of [`EventValidator`](super::EventValidator) and
/// `ByteValidator` return this iterator. Each item is an owned [`ValidationMessage`], so you
/// can keep it or await between items. Drain the iterator through `None` before you push more
/// input or call `finish`. If you drop it before `None`, the session ends with a cancellation
/// error, even after the last finding.
///
/// The iterator yields an operational error once and then yields only `None`. The session
/// keeps the error and returns it from later calls. The findings are provisional until all
/// input and the end of the session succeed.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::model::{EventKind, XmlEvent, XmlName};
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item">
///          <assert test="@id">No id.</assert><report test="true()">An item.</report>
///        </rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let mut validation = schema.validate_events();
/// let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
/// assert_eq!(validation.push(&start)?.count(), 0);
///
/// let item = XmlEvent::start_element(XmlName::new("item"));
/// let mut messages = validation.push(&item)?;
/// assert_eq!(messages.next().transpose()?.map(|m| m.to_string()).as_deref(), Some("No id."));
/// assert_eq!(messages.next().transpose()?.map(|m| m.to_string()).as_deref(), Some("An item."));
/// assert!(messages.next().is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "drain through None or dropping this iterator cancels validation"]
pub struct ValidationMessages<'a>(Work<'a>);

impl fmt::Debug for ValidationMessages<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidationMessages")
            .field("finished", &matches!(self.0, Work::Done))
            .finish_non_exhaustive()
    }
}

impl<'a> ValidationMessages<'a> {
    pub(super) fn new(
        future: Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>,
        output: MessageOutput,
    ) -> Self {
        Self(Work::Suspending(future, output))
    }

    /// Validate `event` at the first request, without allocating a future.
    pub(super) fn queued(
        session: &'a mut (dyn QueuedEvent + Send + 'a),
        event: &'a XmlEvent<'a, 'a>,
    ) -> Self {
        Self(Work::Queued(session, Some(event)))
    }
}

impl Iterator for ValidationMessages<'_> {
    type Item = Result<ValidationMessage>;

    fn next(&mut self) -> Option<Self::Item> {
        let item = match &mut self.0 {
            Work::Suspending(future, output) => {
                match future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                {
                    Poll::Ready(result) => result.err().map(Err),
                    Poll::Pending => {
                        return Some(Ok(output
                            .take()
                            .expect("Schematron event validation suspended without a finding")));
                    }
                }
            }
            Work::Queued(session, event) => {
                if let Some(event) = event.take() {
                    session.process(event);
                }
                match session.next_message() {
                    Some(Ok(message)) => return Some(Ok(message)),
                    item => item,
                }
            }
            Work::Done => return None,
        };
        self.0 = Work::Done;
        item
    }
}

impl FusedIterator for ValidationMessages<'_> {}

#[cfg(test)]
mod tests {
    use super::{MessageOutput, ValidationMessages};
    use alloc::boxed::Box;
    use alloc::format;
    use core::future;

    #[test]
    fn debug_identifies_the_validation_iterator_before_and_after_completion() {
        let mut messages =
            ValidationMessages::new(Box::pin(async { Ok(()) }), MessageOutput::default());
        assert!(format!("{messages:?}").contains("ValidationMessages { finished: false, .. }"));
        assert!(messages.next().is_none());
        assert!(format!("{messages:?}").contains("ValidationMessages { finished: true, .. }"));
        assert!(messages.next().is_none());
    }

    #[test]
    #[should_panic(expected = "Schematron event validation suspended without a finding")]
    fn unpublished_suspension_is_a_driver_bug() {
        let mut messages =
            ValidationMessages::new(Box::pin(future::pending()), MessageOutput::default());
        let _ = messages.next();
    }
}
