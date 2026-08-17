//! Pull-reader input and shared event-to-output adaptation.

use alloc::boxed::Box;

use super::CanonicalizationEngine;
use super::CanonicalizerError;
use super::chunk_driver::LocalDriver;
use super::chunk_output::{Buffer, ChunkOutput, OwnedBuffer};
use super::event_engine::EventEngine;
use crate::stream::adapters::EventReader;
use crate::{Error, Interner, Position, XmlEvent};

pub(super) async fn emit_event<M: Copy>(
    engine: &mut EventEngine,
    event: &XmlEvent<'_>,
    names: &Interner,
    output: &ChunkOutput<impl Buffer<M>, M>,
) -> Result<(), CanonicalizerError> {
    engine.write_event(event, names, output).await?;
    output.drain().await;
    Ok(())
}

pub(super) fn start_reader<'a, 'input: 'a, R: EventReader<'input> + ?Sized + 'a, M: Copy + 'a>(
    reader: &'a mut R,
    options: &CanonicalizationEngine,
    buffer: OwnedBuffer,
    memory: M,
) -> LocalDriver<'a, OwnedBuffer, M>
where
    OwnedBuffer: Buffer<M>,
{
    let mut engine = EventEngine::new(options);
    let output = ChunkOutput::new(buffer, memory, options.output_chunk_size());
    let sink = output.clone();
    LocalDriver::new(
        Box::pin(async move {
            let mut names = None;
            let mut ended = false;
            while let Some(event) = reader.next_event_with_resources(None, &mut |_| {
                Err(Error::unsupported_feature(Position::START)
                    .with_context("canonicalization requires caller-resolved external resources"))
            }) {
                let event = event?;
                if ended {
                    return Err(Error::invalid_state(Position::START)
                        .with_context("input after end of XML document")
                        .into());
                }
                let event =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
                crate::normalized_event::normalize(&event, &mut names)?;
                let (event, names) = event.parts();
                emit_event(&mut engine, event, names, &sink).await?;
                ended = matches!(event, XmlEvent::EndDocument);
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "This is the second ended condition, immediately after successful emit_event for an EndDocument")]
                ended {
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "At this immediate EndDocument finish, emit_event has just succeeded, which guarantees EventEngine.phase=Done")]
                    engine.finish()?;
                }
            }
            sink.flush().await;
            engine.finish()
        }),
        output,
    )
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::stream::adapters::StringEventReader;
    use alloc::rc::Rc;
    use alloc::vec::Vec;
    use core::cell::Cell;
    use core::num::NonZeroUsize;

    struct CountedReader<'a> {
        reader: StringEventReader<'a>,
        calls: Rc<Cell<usize>>,
    }

    impl<'a> EventReader<'a> for CountedReader<'a> {
        fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'a>>> {
            self.calls.set(self.calls.get() + 1);
            self.reader.next_event()
        }
    }

    #[test]
    fn reader_reports_external_resource_policy_and_event_validation_failures_precisely() {
        struct Unexpanded;
        impl EventReader<'static> for Unexpanded {
            fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'static>>> {
                Some(Ok(crate::model::XmlEvent::new(
                    crate::model::EventKind::EntityReference("entity"),
                )))
            }
        }
        let reader = StringEventReader::from_str_with_options(
            "<!DOCTYPE r SYSTEM 'urn:external'><r/>",
            &crate::stream::ReaderOptions::default().with_dtd(crate::stream::DtdPolicy::Parse),
        );
        let error = CanonicalizationEngine::builder()
            .build()
            .canonicalize_reader(reader, crate::c14n::test_memory())
            .unwrap_err();
        assert_eq!(
            error.read_error().unwrap().context(),
            Some("canonicalization requires caller-resolved external resources")
        );
        let error = CanonicalizationEngine::builder()
            .build()
            .canonicalize_reader(Unexpanded, crate::c14n::test_memory())
            .unwrap_err();
        assert_eq!(
            error.invalid_event_message(),
            Some("unexpanded entity reference")
        );
    }

    #[test]
    fn next_advance_pulls_the_next_event_without_invalidating_output() {
        let calls = Rc::new(Cell::new(0));
        let mut reader = CountedReader {
            reader: StringEventReader::from_str("<r>text</r>"),
            calls: Rc::clone(&calls),
        };
        let mut operation = start_reader(
            &mut reader,
            &crate::c14n::CanonicalizationEngine::builder()
                .output_chunk_size(NonZeroUsize::new(3).unwrap())
                .build(),
            OwnedBuffer::new(),
            crate::c14n::test_memory(),
        );
        assert_eq!(calls.get(), 0);
        let Some(mut bytes) = operation.next().transpose().unwrap() else {
            panic!("expected root output");
        };
        assert_eq!(calls.get(), 2);
        assert_eq!(bytes, b"<r>");
        let mut offset = 0;
        while !bytes.is_empty() {
            assert_eq!(bytes.first_slice()[0], b"<r>"[offset]);
            bytes.advance(1);
            offset += 1;
        }
        assert_eq!(calls.get(), 2);
        let mut remaining = Vec::new();
        for bytes in operation.by_ref() {
            let mut bytes = bytes.unwrap();
            assert!(bytes.len() <= 3);
            bytes.consume_all_slices(|slice| remaining.extend_from_slice(slice));
        }
        assert_eq!(remaining, b"text</r>");
        assert_eq!(operation.next().transpose().unwrap(), None);
    }

    #[test]
    fn reader_preserves_the_error_for_input_after_end_document() {
        struct FollowingReader {
            first: StringEventReader<'static>,
            next: StringEventReader<'static>,
        }

        impl EventReader<'static> for FollowingReader {
            fn next_event(&mut self) -> Option<crate::Result<crate::model::XmlEvent<'_, 'static>>> {
                match self.first.next_event() {
                    Some(event) => Some(event),
                    None => self.next.next_event(),
                }
            }
        }

        let reader = FollowingReader {
            first: StringEventReader::from_str("<r/>"),
            next: StringEventReader::from_str("<s/>"),
        };
        let error = CanonicalizationEngine::builder()
            .build()
            .canonicalize_reader(reader, crate::c14n::test_memory())
            .unwrap_err();
        assert_eq!(
            error.read_error().unwrap().context(),
            Some("input after end of XML document")
        );
    }
}
