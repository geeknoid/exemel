//! Fallible output iteration for restricted XSLT transformations.

#[cfg(test)]
use super::unsupported;
use crate::model::XmlEvent;
use crate::xslt::TransformationItem;
use crate::xslt::result::{ResultWriter, StreamDrain};
use crate::{Error, Result, SpinCell};
use alloc::boxed::Box;
#[cfg(test)]
use alloc::format;
use alloc::sync::Arc;
#[cfg(test)]
use bytesbuf::BytesView;
use core::fmt;
#[cfg(test)]
use core::future;
use core::future::poll_fn;
use core::iter::FusedIterator;
use core::mem;
use core::pin::Pin;
use core::task::{Context, Poll, Waker};

/// An event session that accepts one event without suspension.
pub(super) trait QueuedEvent {
    /// Accept `event`, and report whether rendering must continue with [`Self::render`].
    fn accept(&mut self, event: &XmlEvent<'_, '_>) -> bool;

    /// The error of an event that [`Self::accept`] rejected, once. Accepting writes no output, and
    /// every earlier push drained the writer, so a push without rendering has no output.
    fn take_error(&mut self) -> Option<Error>;

    /// The rendering that remains after [`Self::accept`] reports it.
    fn render(&mut self) -> TransformationItems<'_>;
}

enum Work<'a> {
    Suspending(
        Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>,
        OutputExchange,
    ),
    Queued(
        &'a mut (dyn QueuedEvent + Send + 'a),
        Option<&'a XmlEvent<'a, 'a>>,
    ),
    Done,
}

/// The output chunks and messages of one push or of the end of a byte session.
///
/// [`EventTransformer::push`](super::EventTransformer::push) and
/// [`EventTransformer::push_many`](super::EventTransformer::push_many) return this iterator. With
/// the `std` feature, the `push` and `finish` methods of a byte session return it too. Read
/// every item before you give more input or finish the session. If you drop the iterator early,
/// the session is cancelled, even after its last output chunk or message.
///
/// An `Output` item holds at most 65,536 bytes by default and can use several memory segments.
/// A `Message` item counts toward the 1 MiB message limit of the transformation, not toward the
/// output chunk size. The streaming engine never yields a `Document` item. Messages are not part
/// of the output, and the session does not keep them. A terminating message comes before the
/// error that it causes.
///
/// Each item owns its memory and can outlive the iterator, the input, and the session. You can
/// `.await` between items, so you do not need to collect the complete output. The iterator does
/// no asynchronous I/O itself. A decoding, parsing, input shape, or output error comes as one
/// error item, followed only by `None`. The session keeps the failure. The items that came
/// before a failure stay valid.
///
/// # Examples
///
/// ```
/// use exemel::dom::Document;
/// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{StylesheetForStreaming, TransformationItem};
///
/// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="text"/>
///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
///       <xsl:template match="item">
///         <v><xsl:value-of select="@id"/><xsl:message>item <xsl:value-of select="@id"/></xsl:message></v>
///       </xsl:template>
///     </xsl:stylesheet>"#))?)?
/// .into_result()?;
/// let one = [Attribute { name: XmlName::new("id"), value: "1" }];
/// let two = [Attribute { name: XmlName::new("id"), value: "2" }];
/// let events = [
///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
///     XmlEvent::start_element(XmlName::new("items")),
///     XmlEvent::start_element(XmlName::new("item")).with_attributes(&one)?,
///     XmlEvent::end_element(XmlName::new("item")),
///     XmlEvent::start_element(XmlName::new("item")).with_attributes(&two)?,
///     XmlEvent::end_element(XmlName::new("item")),
///     XmlEvent::end_element(XmlName::new("items")),
///     XmlEvent::new(EventKind::EndDocument),
/// ];
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let mut transform = stylesheet.transform_events(&memory)?;
///
/// let mut output = Vec::new();
/// let mut messages = Vec::new();
/// for item in transform.push_many(&events)? {
///     match item? {
///         TransformationItem::Output(chunk) => output.extend(chunk.to_vec()),
///         TransformationItem::Message(text) => messages.push(text),
///         TransformationItem::Document(_) => return Err("streaming never requests documents".into()),
///     }
/// }
/// transform.finish()?;
/// assert_eq!(output, b"12");
/// assert_eq!(messages, ["item 1", "item 2"]);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "exhaust the output iterator or its input session is cancelled"]
pub struct TransformationItems<'a>(Work<'a>);

impl fmt::Debug for TransformationItems<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransformationItems")
            .field("complete", &matches!(self.0, Work::Done))
            .finish_non_exhaustive()
    }
}

impl<'a> TransformationItems<'a> {
    pub(super) fn new(
        future: impl Future<Output = Result<()>> + Send + 'a,
        exchange: OutputExchange,
    ) -> Self {
        Self(Work::Suspending(Box::pin(future), exchange))
    }

    /// Accept `event` at the first request, and allocate a future only to render output.
    pub(super) fn queued(
        session: &'a mut (dyn QueuedEvent + Send + 'a),
        event: &'a XmlEvent<'a, 'a>,
    ) -> Self {
        Self(Work::Queued(session, Some(event)))
    }
}

impl Iterator for TransformationItems<'_> {
    type Item = Result<TransformationItem>;

    #[expect(
        clippy::panic,
        reason = "a private producer suspending without output is an internal protocol bug"
    )]
    fn next(&mut self) -> Option<Self::Item> {
        if matches!(self.0, Work::Queued(_, Some(_)))
            && let Work::Queued(session, Some(event)) = mem::replace(&mut self.0, Work::Done)
        {
            self.0 = if session.accept(event) {
                session.render().0
            } else {
                Work::Queued(session, None)
            };
        }
        match &mut self.0 {
            Work::Suspending(future, exchange) => {
                let ready = match future
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                {
                    Poll::Ready(Err(error)) => {
                        exchange.0.borrow_mut().take();
                        self.0 = Work::Done;
                        return Some(Err(error));
                    }
                    Poll::Ready(Ok(())) => true,
                    Poll::Pending => false,
                };
                let item = exchange.0.borrow_mut().take();
                if ready {
                    self.0 = Work::Done;
                }
                match item {
                    Some(item) => Some(Ok(item)),
                    None if ready => None,
                    None => panic!(
                        "private XSLT transformation future suspended without publishing output"
                    ),
                }
            }
            Work::Queued(session, _) => {
                let error = session.take_error();
                self.0 = Work::Done;
                error.map(Err)
            }
            Work::Done => None,
        }
    }
}

impl FusedIterator for TransformationItems<'_> {}

#[cfg(test)]
#[test]
fn dec10_exhausted_queued_events_consume_the_session_result_only_once() {
    use core::sync::atomic::{AtomicUsize, Ordering};
    struct Session(Arc<AtomicUsize>);
    impl QueuedEvent for Session {
        fn accept(&mut self, _: &XmlEvent<'_, '_>) -> bool {
            false
        }
        fn take_error(&mut self) -> Option<Error> {
            self.0.fetch_add(1, Ordering::Relaxed);
            None
        }
        fn render(&mut self) -> TransformationItems<'_> {
            TransformationItems::new(future::ready(Ok(())), OutputExchange::default())
        }
    }
    let calls = Arc::new(AtomicUsize::new(0));
    let mut session = Session(Arc::clone(&calls));
    let event = XmlEvent::new(crate::model::EventKind::EndDocument);
    let mut items = TransformationItems::queued(&mut session, &event);
    assert!(items.next().is_none());
    assert!(items.next().is_none());
    assert!(items.next().is_none());
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[cfg(test)]
#[test]
fn interrupted_campaign_completed_items_release_the_future_and_report_the_exact_debug_type() {
    use core::sync::atomic::{AtomicBool, Ordering};
    struct Ready(Arc<AtomicBool>);
    impl Future for Ready {
        type Output = Result<()>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Ready(Ok(()))
        }
    }
    impl Drop for Ready {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let released = Arc::new(AtomicBool::new(false));
    let mut items =
        TransformationItems::new(Ready(Arc::clone(&released)), OutputExchange::default());
    assert_eq!(
        format!("{items:?}"),
        "TransformationItems { complete: false, .. }"
    );
    assert!(items.next().is_none());
    assert!(released.load(Ordering::Relaxed));
    assert_eq!(
        format!("{items:?}"),
        "TransformationItems { complete: true, .. }"
    );
    assert!(items.next().is_none());
}

#[derive(Clone, Debug, Default)]
pub(super) struct OutputExchange(Arc<SpinCell<Option<TransformationItem>>>);

impl StreamDrain for OutputExchange {
    async fn drain(&self, writer: &mut ResultWriter<'_>) -> Result<()> {
        while let Some(bytes) = writer.take_stream_view()? {
            self.deliver(TransformationItem::Output(bytes)).await;
        }
        Ok(())
    }
}

impl OutputExchange {
    pub(super) async fn deliver(&self, item: TransformationItem) {
        *self.0.borrow_mut() = Some(item);
        poll_fn(|_| {
            if self.0.borrow_mut().is_none() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[should_panic(
        expected = "private XSLT transformation future suspended without publishing output"
    )]
    fn suspension_without_output_is_a_driver_bug() {
        let mut chunks = TransformationItems::new(future::pending(), OutputExchange::default());
        let _ = chunks.next();
    }

    #[test]
    #[expect(clippy::unwrap_used, reason = "test assertions")]
    fn processing_error_discards_unpublished_output_and_exhausts() {
        let exchange = OutputExchange::default();
        *exchange.0.borrow_mut() = Some(TransformationItem::Output(BytesView::copied_from_slice(
            b"unpublished",
            &bytesbuf::mem::GlobalPool::new(),
        )));
        let error = unsupported("processing failed");
        let expected = error.clone();
        let mut chunks = TransformationItems::new(async { Err(error) }, exchange.clone());
        assert_eq!(chunks.next().unwrap().unwrap_err(), expected);
        assert!(exchange.0.borrow_mut().is_none());
        assert_eq!(chunks.next(), None);
    }
}
