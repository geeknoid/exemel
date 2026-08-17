//! Caller-fed record-stream XSLT transformation from XML events.

use super::transformation_items::QueuedEvent;
use super::{OutputExchange, Record, StreamMachine, TransformationItems};
use core::iter;

use crate::model::XmlEvent;
use crate::{Error, Interner, Position, Result};
use alloc::boxed::Box;
use core::borrow::Borrow;
use core::cell::OnceCell;
use core::num::NonZeroUsize;

/// A session that transforms XML events with a [`StylesheetForStreaming`](super::StylesheetForStreaming).
///
/// Create a session with
/// [`StylesheetForStreaming::transform_events`](super::StylesheetForStreaming::transform_events).
/// The session does not read input or write output for you. Give each event to [`Self::push`],
/// and read every item of the iterator that it returns. You can read output before the engine
/// writes a complete record. The session does not queue finished records, but it keeps the data
/// of the current record, up to the 64 KiB record limit.
///
/// You own the parsing. Give the events of one complete, well-formed document, and set the
/// reader limits and rules on the reader. The output chunks own their memory. They can outlive
/// the iterator and the session. If you drop an iterator before its end, the session is
/// cancelled, even after the last output.
///
/// The closing output comes while you iterate the push of the `EndDocument` event. Then call
/// [`Self::finish`], which makes sure that the transformation is complete and writes no more
/// output. After a failure, the session ends, and later calls return the original error. A
/// session is `Send`, so you can move it to another thread between pushes.
///
/// # Examples
///
/// [`Self::push_many`] gives several events in one push:
///
/// ```
/// use exemel::dom::Document;
/// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
/// use exemel::stream::adapters::StringEventReader;
/// use exemel::xslt::{StylesheetForStreaming, TransformationItem};
///
/// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
///       <xsl:output method="xml" omit-xml-declaration="yes"/>
///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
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
/// for item in transform.push_many(&events)? {
///     if let TransformationItem::Output(chunk) = item? {
///         output.extend(chunk.to_vec());
///     }
/// }
/// assert!(transform.failure().is_none());
/// transform.finish()?;
/// assert_eq!(output, b"<out><value>1</value><value>2</value></out>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use = "exhaust each push output iterator and finish the event session"]
#[derive(Debug)]
pub struct EventTransformer<'a> {
    pub(super) machine: Option<Box<StreamMachine<'a>>>,
    pub(super) failure: OnceCell<Error>,
    pub(super) output_chunk_size: NonZeroUsize,
    pub(super) names: Option<Box<Interner>>,
    /// A single-event push has not drained, so the session is cancelled unless it does.
    pub(super) pending: bool,
    /// The record that the pending push completed, which it renders next.
    pub(super) record: Option<Record>,
    /// The error of the pending push, which it yields next.
    pub(super) error: Option<Error>,
}

impl EventTransformer<'_> {
    /// Returns the maximum number of bytes in one output chunk. The default is 65,536.
    #[must_use]
    pub const fn output_chunk_size(&self) -> NonZeroUsize {
        self.output_chunk_size
    }

    /// Sets the maximum number of bytes in one output chunk and keeps the state of the session.
    pub fn with_output_chunk_size(mut self, size: NonZeroUsize) -> Self {
        self.output_chunk_size = size;
        if let Some(machine) = &mut self.machine {
            machine.renderer.writer.set_output_chunk_size(size);
        }
        self
    }

    /// Returns the first failure or cancellation of the session, if any.
    ///
    /// This method does not consume the session. It returns `None` before the first event and after
    /// each push whose iterator you read to the end. If you drop or forget an iterator before its
    /// end, this method returns a cancellation error.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::dom::Document;
    /// use exemel::stream::adapters::StringEventReader;
    /// use exemel::xslt::StylesheetForStreaming;
    /// use exemel::ErrorCategory;
    ///
    /// let stylesheet = StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(r#"
    ///     <xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    ///       <xsl:output method="xml" omit-xml-declaration="yes"/>
    ///       <xsl:template match="/"><out><xsl:apply-templates select="items/item"/></out></xsl:template>
    ///       <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
    ///     </xsl:stylesheet>"#))?)?
    /// .into_result()?;
    /// let memory = bytesbuf::mem::GlobalPool::new();
    /// let mut transform = stylesheet.transform_events(&memory)?;
    /// let mut reader = StringEventReader::from_str("<items/>");
    /// let event = reader.next_event().ok_or("no event")??;
    ///
    /// // Dropping the iterator before its end cancels the session.
    /// drop(transform.push(&event)?);
    /// let failure = transform.failure().ok_or("the session must be cancelled")?;
    /// assert_eq!(failure.category(), ErrorCategory::Cancelled);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    #[must_use]
    pub fn failure(&self) -> Option<&Error> {
        if self.machine.is_none() || self.pending {
            Some(self.failure.get_or_init(|| {
                Error::cancelled(Position::START)
                    .with_context("transform cancelled by unfinished input operation")
            }))
        } else {
            self.failure.get()
        }
    }

    /// Gives one XML event to the session and returns the items that it produces.
    ///
    /// The session borrows the event until the iterator ends. Read every item before you give the
    /// next event. The output chunks do not borrow the event or the session. See
    /// [`StylesheetForStreaming`](super::StylesheetForStreaming) for an example.
    ///
    /// # Errors
    ///
    /// Returns an earlier failure, a cancellation, or an error for an event after the end of the
    /// document. Processing errors and limit errors come as items of the iterator.
    pub fn push<'a>(&'a mut self, event: &'a XmlEvent<'_, '_>) -> Result<TransformationItems<'a>> {
        // The first event also renders the opening output, so it uses the general path.
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "The general push_many path and the opened-machine queued path both normalize the same single borrowed event, call StreamMachine::accept/process and render the accepted record with the same OutputExchange. Both defer processing until iteration, retain the first error, and clear pending on exhaustion. Always choosing the general path changes only the fixed future allocation, not events, charges, cancellation or output-view caps.")]
        if !self.machine.as_ref().is_some_and(|machine| machine.opened) {
            return self.push_many(iter::once(event));
        }
        self.check_input()?;
        self.pending = true;
        Ok(TransformationItems::queued(self, event))
    }

    /// Gives several XML events to the session and returns the items that they produce.
    ///
    /// The events can be owned or borrowed. The session keeps the event iterator until you read the
    /// returned items to the end. It reads the events only while you iterate. If you drop the
    /// returned iterator early, the session is cancelled. See the [type documentation](Self) for an
    /// example.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::push`]. After a failure, the session reads no more events.
    pub fn push_many<'a, 'e: 'a, I, E>(&'a mut self, events: I) -> Result<TransformationItems<'a>>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<XmlEvent<'e, 'e>> + Send + 'a,
    {
        let mut machine = self.take_machine()?;
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let events = events.into_iter();
        let mut names = self.names.take();
        let future = async move {
            let result: Result<()> = async {
                for event in events {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
                    let event = crate::normalized_event::normalize(event.borrow(), &mut names)?;
                    let (event, names) = event.parts();
                    machine.process(event, names, &output).await?;
                }
                Ok(())
            }
            .await;
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "names is only a reusable normalization interner. Each normalized event is interpreted using that same event's current interner; EventStructure caches full names together with the interner identity and compares full names on an identity miss, while records copy their field text. Dropping this cache between batches therefore changes only re-interning/allocation, never persistent atoms, structure checks, records, output or explicit charges.")]
            self.names = names;
            match result {
                Ok(()) => {
                    self.machine = Some(machine);
                    Ok(())
                }
                Err(error) => {
                    self.failure.get_or_init(|| error.clone());
                    Err(error)
                }
            }
        };
        Ok(TransformationItems::new(future, exchange))
    }

    /// Makes sure that the session processed the `EndDocument` event and all final output.
    ///
    /// This method consumes the session and writes no output. The session cannot be used again:
    ///
    /// ```compile_fail,E0382
    /// # use exemel::xslt::EventTransformer;
    /// fn finish_twice(session: EventTransformer<'_>) {
    ///     let _ = session.finish();
    ///     let _ = session.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an earlier failure or cancellation. Also returns an error if the root element is
    /// missing or not closed, or if you did not give the `EndDocument` event.
    pub fn finish(self) -> Result<()> {
        let machine = self.active_machine()?;
        machine.check_complete().and_then(|()| {
            if machine.ended {
                Ok(())
            } else {
                Err(Error::unexpected_eof(crate::Position::START)
                    .with_context("missing EndDocument"))
            }
        })
    }
}

impl<'m> EventTransformer<'m> {
    /// The machine of a session that neither failed nor was cancelled.
    fn active_machine(&self) -> Result<&StreamMachine<'m>> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        Ok(self
            .machine
            .as_deref()
            .expect("the session reports a cancellation whenever the machine is absent"))
    }

    /// Reject a failed or cancelled session, or one that already ended.
    fn check_input(&self) -> Result<()> {
        if self.active_machine()?.ended {
            let error = Error::invalid_state(crate::Position::START)
                .with_context("transform already finished");
            self.failure.get_or_init(|| error.clone());
            return Err(error);
        }
        Ok(())
    }

    /// Takes the machine for the events of one push, or returns why the session takes no more
    /// input.
    fn take_machine(&mut self) -> Result<Box<StreamMachine<'m>>> {
        self.check_input()?;
        Ok(self
            .machine
            .take()
            .expect("check_input fails whenever the machine is absent"))
    }

    fn machine(&mut self) -> &mut StreamMachine<'m> {
        self.machine
            .as_mut()
            .expect("an active session holds its machine")
    }
}

impl QueuedEvent for EventTransformer<'_> {
    fn accept(&mut self, event: &XmlEvent<'_, '_>) -> bool {
        let machine = self
            .machine
            .as_mut()
            .expect("an active session holds its machine");
        match crate::normalized_event::normalize(event, &mut self.names).and_then(|event| {
            let (event, names) = event.parts();
            machine.accept(event, names)
        }) {
            Ok(record) => {
                let render = record.is_some() || machine.ended;
                self.record = record;
                render
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    fn take_error(&mut self) -> Option<Error> {
        self.pending = false;
        let error = self.error.take()?;
        self.failure.get_or_init(|| error.clone());
        Some(error)
    }

    fn render(&mut self) -> TransformationItems<'_> {
        let exchange = OutputExchange::default();
        let output = exchange.clone();
        let record = self.record.take();
        TransformationItems::new(
            async move {
                let result = self.machine().render_accepted(record, &output).await;
                self.pending = false;
                if let Err(error) = &result {
                    self.failure.get_or_init(|| error.clone());
                }
                result
            },
            exchange,
        )
    }
}
