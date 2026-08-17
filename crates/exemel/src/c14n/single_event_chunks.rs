use alloc::boxed::Box;
use bytesbuf::BytesView;
use bytesbuf::mem::Memory;
use core::pin::{Pin, pin};
use core::task::{Context, Poll, Waker};

use super::CanonicalizerError;
use super::chunk_driver::Driver;
use super::chunk_output::{ChunkOutput, OwnedBuffer, SharedOutput};
use super::event_engine::EventEngine;
use crate::Interner;
use crate::model::{EventKind, XmlEvent};
use core::fmt;
use core::iter::FusedIterator;
use core::mem;

pub(super) struct SingleEventInput<'a> {
    pub(super) event: &'a XmlEvent<'a, 'a>,
    pub(super) engine: &'a mut EventEngine,
    pub(super) active: &'a mut bool,
    pub(super) ended: &'a mut bool,
    pub(super) failure: &'a mut Option<CanonicalizerError>,
    pub(super) names: &'a mut Option<Box<Interner>>,
    pub(super) spare: &'a mut Option<SharedOutput>,
}

struct Completion<'a> {
    active: &'a mut bool,
    ended: &'a mut bool,
    document_ended: bool,
    spare: &'a mut Option<SharedOutput>,
}

enum State<'a> {
    Input(SingleEventInput<'a>),
    Ready(Completion<'a>),
    Resuming(Driver<'a, OwnedBuffer, &'a (dyn Memory + Sync)>),
    Error(CanonicalizerError),
    Finished,
}

pub(super) struct SingleEventChunks<'a> {
    state: State<'a>,
    output: ChunkOutput<OwnedBuffer, &'a (dyn Memory + Sync)>,
}

impl fmt::Debug for SingleEventChunks<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SingleEventChunks")
            .field("pending_bytes", &self.output.len())
            .field("finished", &matches!(self.state, State::Finished))
            .finish()
    }
}

impl<'a> SingleEventChunks<'a> {
    pub(super) fn new(
        input: SingleEventInput<'a>,
        output: ChunkOutput<OwnedBuffer, &'a (dyn Memory + Sync)>,
    ) -> Self {
        Self {
            state: State::Input(input),
            output,
        }
    }

    fn start(
        input: SingleEventInput<'a>,
        output: &ChunkOutput<OwnedBuffer, &'a (dyn Memory + Sync)>,
    ) -> State<'a> {
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalSingleSetup);
        let SingleEventInput {
            event,
            engine,
            active,
            ended,
            failure,
            names,
            spare,
        } = input;
        let document_ended = matches!(event.kind(), EventKind::EndDocument);
        let normalized = crate::normalized_event::normalize(event, names)
            .expect("normalizing an event never fails");
        let (event, interner) = normalized.parts();
        // Scanning a wide header costs more instructions than its producer allocation.
        let small_header = !matches!(
            event,
            crate::XmlEvent::StartElement { attributes, namespaces, .. }
                if attributes.len() > 8 || namespaces.len() > 8
        );
        let fits = small_header
            && engine
                .work_bound(event, interner)
                .is_some_and(|bytes| bytes < output.remaining() as u64);
        if fits {
            let written = poll_once(pin!(engine.write_event(event, interner, output)))
                .expect("the conservative bound guarantees no completed chunk");
            let result = written.and_then(|()| {
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Successful write_event for EndDocument sets EventEngine phase to Done; finish checks only that same phase. Failed events bypass this closure, and other events already bypass finish.")]
                document_ended {
                    engine.finish()
                } else {
                    Ok(())
                }
            });
            return match result {
                Ok(()) => State::Ready(Completion {
                    active,
                    ended,
                    document_ended,
                    spare,
                }),
                Err(error) => {
                    *failure = Some(error.clone());
                    State::Error(error)
                }
            };
        }
        debug_assert!(
            !document_ended,
            "an end of document has a zero work bound and always fits"
        );
        let sink = output.clone();
        State::Resuming(Driver::new(
            Box::pin(async move {
                let result = async {
                    let (event, names) = normalized.parts();
                    engine.write_event(event, names, &sink).await?;
                    sink.flush().await;
                    Ok::<(), CanonicalizerError>(())
                }
                .await;
                match result {
                    Ok(()) => {
                        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Only EventCanonicalizer::push constructs this input after rejecting an already-ended session. EndDocument has a zero bound and always takes the fitting path, so this resuming branch only assigns the existing false value.")]
                        *ended =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "EndDocument always takes the zero-work fitting path, so document_ended is false throughout this resuming branch, exactly bool::default().")]
                            document_ended;
                        *active =
                            // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The typed boolean default is exactly the existing false value.")]
                            false;
                        *spare = sink.reclaim_shared();
                        Ok(())
                    }
                    Err(error) => {
                        *failure = Some(error.clone());
                        Err(error)
                    }
                }
            }),
            output.clone(),
        ))
    }
}

impl Iterator for SingleEventChunks<'_> {
    type Item = Result<BytesView, CanonicalizerError>;

    fn next(&mut self) -> Option<Self::Item> {
        match mem::replace(&mut self.state, State::Finished) {
            State::Input(input) => {
                self.state = Self::start(input, &self.output);
                self.next()
            }
            State::Ready(completion) => {
                if let Some(chunk) = self.output.next_chunk(true, &mut false) {
                    self.state = State::Ready(completion);
                    Some(Ok(chunk))
                } else {
                    *completion.ended = completion.document_ended;
                    *completion.active = false;
                    *completion.spare = self.output.clone().reclaim_shared();
                    None
                }
            }
            State::Resuming(mut driver) => {
                let item = driver.next();
                if item.is_some() {
                    self.state = State::Resuming(driver);
                }
                item
            }
            State::Error(error) => {
                // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "SingleEvent State::Error comes only from the non-suspending write_event path")]
                self.output.discard();
                Some(Err(error))
            }
            State::Finished => None,
        }
    }
}

impl FusedIterator for SingleEventChunks<'_> {}

/// Polls a future once, returning its output if it completed without suspending.
fn poll_once<F: Future>(future: Pin<&mut F>) -> Option<F::Output> {
    match future.poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

#[cfg(test)]
mod tests {
    use core::pin::pin;

    use super::poll_once;
    use crate::c14n::CanonicalizationEngine;
    use crate::model::{EventKind, XmlEvent, XmlName};
    use alloc::format;
    use alloc::vec::Vec;
    use bytesbuf::BytesBuf;
    use bytesbuf::mem::{Memory, testing::FixedBlockMemory};
    use core::future;
    use core::iter;
    use core::num::{NonZeroU32, NonZeroUsize};
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountedMemory {
        requests: AtomicUsize,
        inner: FixedBlockMemory,
    }

    impl Memory for CountedMemory {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            self.requests.fetch_add(1, Ordering::Relaxed);
            self.inner.reserve(min_bytes)
        }
    }

    #[test]
    fn ready_and_resuming_events_reuse_spare_capacity_and_finish_the_session() {
        let memory = CountedMemory {
            requests: AtomicUsize::new(0),
            inner: FixedBlockMemory::new(NonZeroU32::new(4096).expect("positive block")),
        };
        let options = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(16).expect("positive chunk"))
            .build();
        let mut session = options.canonicalize_events(&memory);
        let events = [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("r")),
            XmlEvent::new(EventKind::Text("xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx")),
            XmlEvent::new(EventKind::Text("y")),
            XmlEvent::end_element(XmlName::new("r")),
            XmlEvent::new(EventKind::EndDocument),
        ];
        let mut output = Vec::new();
        for event in &events {
            let mut chunks = session.push(event).expect("valid event");
            let initial = format!("{chunks:?}");
            assert!(initial.contains("SingleEventChunks"), "{initial}");
            assert!(initial.contains("pending_bytes: 0"), "{initial}");
            assert!(initial.contains("finished: false"), "{initial}");
            for chunk in chunks.by_ref() {
                chunk
                    .expect("canonical event")
                    .consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            let completed = format!("{chunks:?}");
            assert!(completed.contains("finished: true"), "{completed}");
            assert!(chunks.next().is_none());
        }
        assert_eq!(output, b"<r>xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxy</r>");
        assert_eq!(memory.requests.load(Ordering::Relaxed), 1);
        session.push(&events[0]).expect_err("input after end");
        session.finish().expect_err("earlier post-end failure");
    }

    #[test]
    fn batched_event_and_byte_operations_reuse_their_output_allocation() {
        let memory = CountedMemory {
            requests: AtomicUsize::new(0),
            inner: FixedBlockMemory::new(NonZeroU32::new(4096).expect("positive block")),
        };
        let options = CanonicalizationEngine::builder().build();
        let mut output = Vec::new();
        {
            let mut session = options.canonicalize_events(&memory);
            for event in [
                XmlEvent::new(EventKind::StartDocument { declaration: None }),
                XmlEvent::start_element(XmlName::new("r")),
                XmlEvent::new(EventKind::Text("payload")),
                XmlEvent::end_element(XmlName::new("r")),
                XmlEvent::new(EventKind::EndDocument),
            ] {
                for chunk in session.push_many(iter::once(event)).expect("event batch") {
                    chunk
                        .expect("canonical event")
                        .consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            }
        }
        assert_eq!(output, b"<r>payload</r>");
        assert_eq!(memory.requests.load(Ordering::Relaxed), 1);
        #[cfg(feature = "std")]
        {
            output.clear();
            let mut session = options.canonicalize_bytes(&memory);
            for input in ["<r>", "pay", "load", "</r>"] {
                for chunk in session.push(input.as_bytes()).expect("byte chunk") {
                    chunk
                        .expect("canonical bytes")
                        .consume_all_slices(|slice| output.extend_from_slice(slice));
                }
            }
            for chunk in session.finish().expect("finish bytes") {
                chunk
                    .expect("complete bytes")
                    .consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            assert_eq!(output, b"<r>payload</r>");
            assert_eq!(memory.requests.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn poll_once_reports_only_completed_futures() {
        assert_eq!(poll_once(pin!(async { 7 })), Some(7));
        assert_eq!(poll_once(pin!(future::pending::<u8>())), None);
    }
}
