//! Borrowed, caller-fed XML event input.

use alloc::boxed::Box;

use super::chunk_driver::Driver;
use super::chunk_output::{ChunkOutput, SharedOutput};
use super::event_engine::EventEngine;
use super::single_event_chunks::{SingleEventChunks, SingleEventInput};
use super::{CanonicalizationChunks, CanonicalizationEngine, CanonicalizerError};
use crate::Interner;
use crate::model::{EventKind, XmlEvent};
use bytesbuf::mem::Memory;
use core::borrow::Borrow;
use core::iter;

/// A session that canonicalizes the events of one whole document as your code supplies them.
///
/// Start a session with [`CanonicalizationEngine::canonicalize_events`].
/// The session does not copy the event values.
/// Each [`push`](Self::push) returns [`CanonicalizationChunks`], which borrows the
/// session and the event.
/// Read this iterator until it returns `None` before the next push.
/// After `EndDocument`, call [`finish`](Self::finish) to make sure that the document is complete.
///
/// The events must already contain normalized text, expanded entities, and resolved names.
/// The session checks the order of the events and the matching of end tags.
/// Native element events must come from one reader or document. Constructed element events
/// can be combined with each other, but not with native element events.
/// Text, comments, and other events without element names can come from any source.
/// DOM namespace repair can change the name source, and then the session rejects the events.
/// Supply names and values that follow the XML character and syntax rules.
/// Dropping an unfinished iterator cancels the session.
/// Later operations fail. They do not silently drop part of the current event.
/// The session is `Send` but not `Sync`.
///
/// # Examples
///
/// Push constructed events one at a time:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::CanonicalizationEngine;
/// use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
///
/// let item = XmlName::new("item");
/// let attributes = [
///     Attribute { name: XmlName::new("sku"), value: "A-1" },
///     Attribute { name: XmlName::new("qty"), value: "2" },
/// ];
/// let events = [
///     XmlEvent::new(EventKind::StartDocument { declaration: None }),
///     XmlEvent::start_element(item).with_attributes(&attributes)?,
///     XmlEvent::end_element(item),
///     XmlEvent::new(EventKind::EndDocument),
/// ];
/// let engine = CanonicalizationEngine::builder().build();
/// let memory = GlobalPool::new();
/// let mut session = engine.canonicalize_events(&memory);
/// let mut output = Vec::new();
/// for event in &events {
///     for chunk in session.push(event)? {
///         chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
///     }
/// }
/// session.finish()?;
/// assert_eq!(output, br#"<item qty="2" sku="A-1"></item>"#);
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "finish the event session after draining every push iterator"]
pub struct EventCanonicalizer<'a> {
    options: CanonicalizationEngine,
    engine: EventEngine,
    /// A push iterator has not completed, so dropping it cancelled the session.
    active: bool,
    ended: bool,
    failure: Option<CanonicalizerError>,
    memory: &'a (dyn Memory + Sync),
    names: Option<Box<Interner>>,
    /// Empty output of the last push, whose spare capacity carries over to the next push.
    spare: Option<SharedOutput>,
}

impl<'a> EventCanonicalizer<'a> {
    pub(super) fn new(options: &CanonicalizationEngine, memory: &'a (dyn Memory + Sync)) -> Self {
        Self {
            options: options.clone(),
            engine: EventEngine::new(options),
            active: false,
            ended: false,
            failure: None,
            memory,
            names: None,
            spare: None,
        }
    }
}

impl EventCanonicalizer<'_> {
    /// Returns the engine configuration that this session copied when it started.
    #[must_use]
    pub const fn options(&self) -> &CanonicalizationEngine {
        &self.options
    }

    /// Pushes one event and returns an iterator over its canonical output.
    ///
    /// The iterator borrows the event until you read it to the end.
    /// See the [type example](Self#examples).
    ///
    /// # Errors
    ///
    /// Returns an error for input after the end of the document, and after a cancellation
    /// or a failure. The returned iterator reports event validation errors, and those errors
    /// end the session.
    pub fn push<'a>(
        &'a mut self,
        event: &'a XmlEvent<'_, '_>,
    ) -> Result<CanonicalizationChunks<'a>, CanonicalizerError> {
        if matches!(
            event.lending_raw_parts(),
            Some((crate::XmlEvent::StartElement { attributes, namespaces, .. }, _))
                if attributes.len() > 8 || namespaces.len() > 8
        ) {
            return self.push_many(iter::once(event));
        }
        self.check_push()?;
        self.active = true;
        let output = ChunkOutput::reuse(
            self.spare.take(),
            self.memory,
            self.options.output_chunk_size(),
        );
        Ok(CanonicalizationChunks::single(SingleEventChunks::new(
            SingleEventInput {
                event,
                engine: &mut self.engine,
                active: &mut self.active,
                ended: &mut self.ended,
                failure: &mut self.failure,
                names: &mut self.names,
                spare: &mut self.spare,
            },
            output,
        )))
    }

    /// An upper bound on the canonical bytes that pushing this lending event emits.
    #[cfg(feature = "dsig")]
    pub(crate) fn work_bound(&self, event: &crate::XmlEvent<'_>, names: &Interner) -> Option<u64> {
        self.engine.work_bound(event, names)
    }

    /// Pushes a batch of owned or borrowed events and returns an iterator over their output.
    ///
    /// The session reads the next event only after you read the output of the current event.
    /// If you drop the output iterator before it returns `None`, the session is cancelled.
    /// See the [module example](crate::c14n#canonicalize-events-as-they-arrive).
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::push`]. After a failure, the session reads no more events.
    pub fn push_many<'a, 'e: 'a, I, E>(
        &'a mut self,
        events: I,
    ) -> Result<CanonicalizationChunks<'a>, CanonicalizerError>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<XmlEvent<'e, 'e>> + Send + 'a,
    {
        self.check_push()?;
        let mut events = events.into_iter();
        let mut ended = self.ended;
        self.active = true;
        let output = ChunkOutput::reuse(
            self.spare.take(),
            self.memory,
            self.options.output_chunk_size(),
        );
        let sink = output.clone();
        Ok(CanonicalizationChunks::new(Driver::new(
            Box::pin(async move {
                let Self {
                    engine,
                    active,
                    ended: session_ended,
                    failure,
                    names,
                    spare,
                    ..
                } = self;
                let result = async {
                    while let Some(event) = events.next() {
                        let event = event.borrow();
                        ended = matches!(event.kind(), EventKind::EndDocument);
                        let event =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
                        crate::normalized_event::normalize(event, names)?;
                        let (event, names) = event.parts();
                        engine.write_event(event, names, &sink).await?;
                        if
                        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "write_event has already validated EndDocument; finish can only confirm the resulting Done phase.")]
                        ended {
                            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Successful EndDocument writing has already validated the complete document.")]
                            engine.finish()?;
                        }
                        // Read another event only after the caller reads this event's output.
                        // #[gamma::skip(cond.always_true, tag="equivalent", reason="The only extra drain occurs after the known final event. drain releases complete chunks but retains a partial chunk; the immediately following flush releases that same partial chunk. No later event can be read, so chunk bytes, boundaries, and source-consumption order stay identical.")]
                        if events.size_hint().1 != Some(0) {
                            sink.drain().await;
                        }
                    }
                    sink.flush().await;
                    Ok::<(), CanonicalizerError>(())
                }
                .await;
                match result {
                    Ok(()) => {
                        *session_ended = ended;
                        *active = false;
                        *spare = sink.reclaim_shared();
                        Ok(())
                    }
                    Err(error) => {
                        // The driver publishes any complete chunks before this failure.
                        *failure = Some(error.clone());
                        Err(error)
                    }
                }
            }),
            output,
        )))
    }

    /// Makes sure that the document is complete, and ends the session.
    ///
    /// This call produces no output, and it consumes the session.
    /// See [Handle errors](crate::c14n#handle-errors) for an example of an incomplete document.
    ///
    /// ```compile_fail,E0382
    /// # use exemel::c14n::EventCanonicalizer;
    /// fn finish_twice(session: EventCanonicalizer<'_>) {
    ///     let _ = session.finish();
    ///     let _ = session.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for an incomplete document, and for a cancelled or failed session.
    pub fn finish(mut self) -> Result<(), CanonicalizerError> {
        self.check_ready()?;
        self.engine.finish()
    }

    fn check_push(&mut self) -> Result<(), CanonicalizerError> {
        self.check_ready()?;
        if self.ended {
            let error = CanonicalizerError::from(
                crate::Error::invalid_state(crate::Position::START)
                    .with_context("input after end of XML document"),
            );
            self.failure = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }

    /// Reject a failed session, or one whose last push iterator was dropped early.
    fn check_ready(&mut self) -> Result<(), CanonicalizerError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        if self.active {
            let error = CanonicalizerError::from(
                crate::Error::cancelled(crate::Position::START)
                    .with_context("canonicalization cancelled"),
            );
            self.failure = Some(error.clone());
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use crate::c14n::test_support::CollectCanonicalization as _;
    use alloc::format;
    use core::num::NonZeroUsize;
    use core::sync::atomic;

    #[cfg(feature = "std")]
    #[test]
    fn wide_headers_skip_redundant_single_event_setup_and_conservative_bound_scans() {
        use crate::dom::campaign_work::{self, Work};
        use crate::model::{Attribute, EventKind, XmlEvent, XmlName};
        let options = crate::c14n::CanonicalizationEngine::builder().build();
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<r a0='v' a1='v' a2='v' a3='v' a4='v' a5='v' a6='v' a7='v' a8='v'/>",
        );
        let mut session = super::EventCanonicalizer::new(&options, crate::c14n::test_memory());
        let start = reader.next_event().unwrap().unwrap();
        for chunk in session.push(&start).unwrap() {
            chunk.unwrap();
        }
        let root = reader.next_event().unwrap().unwrap();
        let ((), work) = campaign_work::observe(|| {
            for chunk in session.push(&root).unwrap() {
                chunk.unwrap();
            }
        });
        assert!(!work.contains_key(&Work::CanonicalSingleSetup));
        let attributes =
            ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7", "a8"].map(|local| Attribute {
                name: XmlName::new(local),
                value: "value",
            });
        let root = XmlEvent::start_element(XmlName::new("root"))
            .with_attributes(&attributes)
            .unwrap();
        let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
        let mut session = super::EventCanonicalizer::new(&options, crate::c14n::test_memory());
        for chunk in session.push(&start).unwrap() {
            chunk.unwrap();
        }
        let ((), work) = campaign_work::observe(|| {
            for chunk in session.push(&root).unwrap() {
                chunk.unwrap();
            }
        });
        assert!(!work.contains_key(&Work::CanonicalBoundScan));
    }

    use super::*;
    use crate::c14n::CanonicalizerErrorKind;
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;
    use alloc::vec::Vec;

    fn drain(
        mut operation: CanonicalizationChunks<'_>,
        bytes: &mut Vec<u8>,
    ) -> Result<Option<bytesbuf::BytesView>, CanonicalizerError> {
        loop {
            match operation.next().transpose()? {
                Some(mut chunk) => {
                    assert!(!chunk.is_empty());
                    assert!(chunk.len() <= 65_536);
                    chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
                }
                None => return Ok(None),
            }
        }
    }

    #[test]
    fn single_and_batched_pushes_agree_across_modes_and_chunk_boundaries() {
        let input = format!(
            "<p:r xmlns:p='urn:r' xmlns:q='urn:q' a='&quot;&amp;&#xD;'>\
             <!--kept--><?target data?><q:item>{}</q:item></p:r>",
            "&amp;&lt;&#xD;é".repeat(3000)
        );
        for mode in [
            crate::c14n::CanonicalizationMode::InclusiveXml10,
            crate::c14n::CanonicalizationMode::InclusiveXml11,
            crate::c14n::CanonicalizationMode::Exclusive,
        ] {
            for limit in [3, 4096, 65_536] {
                let options = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(true)
                    .inclusive_prefixes(["q"])
                    .output_chunk_size(NonZeroUsize::new(limit).unwrap())
                    .build();
                let mut single = EventCanonicalizer::new(&options, crate::c14n::test_memory());
                let mut batch = EventCanonicalizer::new(&options, crate::c14n::test_memory());
                let mut reader = StringEventReader::from_str(&input);
                let mut single_bytes = Vec::new();
                let mut batch_bytes = Vec::new();
                while let Some(event) = reader.next_event() {
                    let event = event.unwrap();
                    drain(single.push(&event).unwrap(), &mut single_bytes).unwrap();
                    drain(
                        batch.push_many(iter::once(&event)).unwrap(),
                        &mut batch_bytes,
                    )
                    .unwrap();
                }
                single.finish().unwrap();
                batch.finish().unwrap();
                assert_eq!(single_bytes, batch_bytes, "{mode:?}/{limit}");
                assert_eq!(
                    single_bytes,
                    options
                        .collect_reader(&mut StringEventReader::from_str(&input),)
                        .unwrap()
                        .as_bytes()
                );
            }
        }
    }

    #[test]
    fn scoped_events_stream_large_borrowed_values_and_complete_only_at_end_document() {
        let text = "é &amp; &lt; ".repeat(3000);
        let input = format!("<r a='{text}'>{text}</r>");
        let options = crate::c14n::CanonicalizationEngine::builder().build();
        let expected = options
            .collect_reader(&mut StringEventReader::from_str(&input))
            .unwrap();
        let mut session = EventCanonicalizer::new(&options, crate::c14n::test_memory());
        assert_eq!(session.options().mode(), options.mode());
        let mut reader = StringEventReader::from_str(&input);
        let mut output = Vec::new();
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let step = drain(session.push(&event).unwrap(), &mut output).unwrap();
            assert_eq!(step, None);
        }
        session.finish().unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), expected);
    }

    #[test]
    fn push_many_reads_each_event_only_after_its_complete_chunks_are_read() {
        let options = crate::c14n::CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(3).unwrap())
            .build();
        let mut session = EventCanonicalizer::new(&options, crate::c14n::test_memory());
        let mut reader = StringEventReader::from_str("<r/>");
        let mut output = Vec::new();
        for _ in 0..2 {
            let event = reader.next_event().unwrap().unwrap();
            drain(session.push(&event).unwrap(), &mut output).unwrap();
        }
        let texts = [XmlEvent::text("abcd"), XmlEvent::text("efgh")];
        let reads = atomic::AtomicUsize::new(0);
        let mut operation = session
            .push_many(texts.iter().inspect(|_| {
                reads.fetch_add(1, atomic::Ordering::Relaxed);
            }))
            .unwrap();
        let mut chunks = Vec::new();
        while let Some(chunk) = operation.next().transpose().unwrap() {
            chunks.push((reads.load(atomic::Ordering::Relaxed), chunk));
        }
        drop(operation);
        let view =
            |bytes| bytesbuf::BytesView::copied_from_slice(bytes, crate::c14n::test_memory());
        assert_eq!(
            chunks,
            [(1, view(b"abc")), (2, view(b"def")), (2, view(b"gh"))]
        );
        while let Some(event) = reader.next_event() {
            drain(session.push(&event.unwrap()).unwrap(), &mut output).unwrap();
        }
        session.finish().unwrap();
        assert_eq!(output, b"<r></r>");
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "an accepted cancelled operation fails this test"
    )]
    fn dropping_unpolled_input_or_its_final_output_cancels_session() {
        let mut reader = StringEventReader::from_str("<r/>");
        let start = reader.next_event().unwrap().unwrap();
        let mut session = EventCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            crate::c14n::test_memory(),
        );
        drop(session.push(&start).unwrap());
        let Err(error) = session.push(&start) else {
            panic!("cancelled input stays failed")
        };
        assert_eq!(
            error.read_error().unwrap().context(),
            Some("canonicalization cancelled")
        );
        assert!(format!("{session:?}").contains("failure: Some("));
        assert_eq!(
            session
                .finish()
                .expect_err("unfinished input operation")
                .read_error()
                .expect("cancellation error")
                .context(),
            Some("canonicalization cancelled")
        );

        let mut session = EventCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            crate::c14n::test_memory(),
        );
        drain(session.push(&start).unwrap(), &mut Vec::new()).unwrap();
        let root = reader.next_event().unwrap().unwrap();
        let mut operation = session.push(&root).unwrap();
        assert_eq!(
            operation.next().transpose().unwrap(),
            Some(bytesbuf::BytesView::copied_from_slice(
                b"<r>",
                crate::c14n::test_memory()
            ))
        );
        drop(operation);
        assert!(session.finish().is_err());
    }

    #[test]
    fn each_event_must_reach_its_terminal_step_and_validation_failure_is_terminal() {
        let mut reader = StringEventReader::from_str("<r/>");
        let mut session = EventCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            crate::c14n::test_memory(),
        );
        let mut output = Vec::new();
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let operation = session.push(&event).unwrap();
            assert_eq!(drain(operation, &mut output).unwrap(), None);
        }
        session.finish().unwrap();
        assert_eq!(output, b"<r></r>");

        let mut session = EventCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            crate::c14n::test_memory(),
        );
        let event = XmlEvent::new(EventKind::EndDocument);
        let mut operation = session.push(&event).unwrap();
        assert_eq!(
            operation.next().transpose().unwrap_err().kind(),
            CanonicalizerErrorKind::InvalidEvent
        );
        drop(operation);
        assert!(session.finish().is_err());
    }
    #[test]
    fn unknown_length_batches_publish_sealed_output_before_reading_another_event() {
        let options = crate::c14n::CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(3).unwrap())
            .build();
        let mut session = EventCanonicalizer::new(&options, crate::c14n::test_memory());
        let mut reader = StringEventReader::from_str("<r/>");
        for _ in 0..2 {
            let event = reader.next_event().unwrap().unwrap();
            drain(session.push(&event).unwrap(), &mut Vec::new()).unwrap();
        }
        let events = [XmlEvent::text("abc"), XmlEvent::text("def")];
        let mut input = events.iter();
        let reads = atomic::AtomicUsize::new(0);
        let unknown_length = iter::from_fn(|| {
            let event = input.next()?;
            reads.fetch_add(1, atomic::Ordering::Relaxed);
            Some(event)
        });
        let mut output = session.push_many(unknown_length).unwrap();
        assert_eq!(output.next().unwrap().unwrap().to_vec(), b"abc");
        assert_eq!(reads.load(atomic::Ordering::Relaxed), 1);
        assert_eq!(output.next().unwrap().unwrap().to_vec(), b"def");
        assert_eq!(reads.load(atomic::Ordering::Relaxed), 2);
        assert!(output.next().is_none());
    }
}
