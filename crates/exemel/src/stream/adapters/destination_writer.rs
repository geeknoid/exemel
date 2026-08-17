use crate::stream::{EventWriter, OutputEncoding, WriterOptions};
use crate::{Error, Position, Result};
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};

pub(super) trait ChunkSink {
    fn put(&mut self, chunk: BytesView) -> Result<()>;
}

impl ChunkSink for BytesBuf {
    fn put(&mut self, chunk: BytesView) -> Result<()> {
        collect_xml_chunk(self, chunk, None)
    }
}

fn collect_xml_chunk(output: &mut BytesBuf, chunk: BytesView, limit: Option<usize>) -> Result<()> {
    output
        .len()
        .checked_add(chunk.len())
        .filter(|&length| limit.is_none_or(|maximum| length <= maximum))
        .ok_or_else(|| {
            Error::capacity_exceeded(Position::START)
                .with_context("collected XML output exceeds addressable size")
        })?;
    output.put_bytes(chunk);
    Ok(())
}

/// Checks that `held` collected bytes can grow by `added` more within the address space.
#[cfg(any(test, feature = "c14n"))]
pub(crate) fn ensure_collectable(held: usize, added: usize, context: &'static str) -> Result<()> {
    match held.checked_add(added) {
        Some(_) => Ok(()),
        None => Err(Error::capacity_exceeded(Position::START).with_context(context)),
    }
}

#[derive(Debug)]
pub(super) struct DestinationWriter<'m, S> {
    writer: EventWriter<'m>,
    sink: S,
    failure: Option<Error>,
}

impl<'m, S: ChunkSink> DestinationWriter<'m, S> {
    pub(super) fn new(sink: S, options: WriterOptions, memory: &'m (dyn Memory + Sync)) -> Self {
        Self {
            writer: EventWriter::with_options(options, memory),
            sink,
            failure: None,
        }
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    pub(super) fn encoding(&self) -> OutputEncoding {
        self.writer.encoding()
    }

    pub(super) fn check_input(&mut self) -> Result<()> {
        self.check_ready()?;
        self.writer
            .core
            .check_input()
            .map_err(|error| self.failure.get_or_insert(error).clone())
    }

    pub(super) fn push_public(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        self.check_ready()?;
        let result = self.writer.core.push_public_buffered(event).and_then(|()| {
            while let Some(chunk) = self.writer.core.take_chunk() {
                self.sink.put(chunk)?;
            }
            Ok(())
        });
        result.map_err(|error| self.failure.get_or_insert(error).clone())
    }

    pub(super) fn finish(mut self) -> Result<S> {
        self.check_ready()?;
        if let Some(chunk) = self.writer.finish()? {
            self.sink.put(chunk)?;
        }
        Ok(self.sink)
    }

    fn check_ready(&self) -> Result<()> {
        match &self.failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{EventKind, XmlEvent, XmlName};
    use crate::stream::adapters::BytesWriter;
    use alloc::string::ToString;
    use bytesbuf::mem::GlobalPool;
    use core::iter;
    use core::num::NonZeroUsize;

    #[test]
    fn zero_campaign_collected_xml_rejects_an_over_budget_chunk_without_partial_writes() {
        let memory = GlobalPool::new();
        let chunk = |value: &[u8]| {
            let mut buffer = bytesbuf::BytesBuf::new();
            buffer.reserve(value.len(), &memory);
            buffer.put_slice(value);
            buffer.consume(value.len())
        };
        let mut output = bytesbuf::BytesBuf::new();
        super::collect_xml_chunk(&mut output, chunk(b"ab"), Some(3)).expect("first admitted chunk");
        let error = super::collect_xml_chunk(&mut output, chunk(b"cd"), Some(3))
            .expect_err("the whole second chunk exceeds the budget");
        assert!(error.is_capacity_exceeded());
        assert_eq!(
            error.context(),
            Some("collected XML output exceeds addressable size"),
        );
        assert_eq!(output.len(), 2);
        super::collect_xml_chunk(&mut output, chunk(b"c"), Some(3)).expect("exact remaining space");
        super::collect_xml_chunk(&mut output, chunk(b"d"), None).expect("unbounded collection");
        assert_eq!(output.consume(4).to_vec(), b"abcd");
    }

    #[test]
    fn dec10_sink_failures_propagate_during_push_and_finish_and_prevent_retries() {
        #[derive(Debug, Default)]
        struct FailOnce {
            calls: usize,
        }
        impl super::ChunkSink for FailOnce {
            fn put(&mut self, _: bytesbuf::BytesView) -> crate::Result<()> {
                self.calls += 1;
                if self.calls == 1 {
                    return Err(crate::Error::invalid_state(crate::Position::START)
                        .with_context("destination rejected a chunk"));
                }
                Ok(())
            }
        }

        let memory = GlobalPool::new();
        let event = XmlEvent::new(EventKind::Comment("payload"));
        for chunk_size in [1, 64] {
            let options = crate::stream::WriterOptions::default()
                .with_fragments(true)
                .with_write_declaration(false)
                .with_output_chunk_size(NonZeroUsize::new(chunk_size).expect("nonzero"));
            let mut writer = super::DestinationWriter::new(FailOnce::default(), options, &memory);
            if chunk_size == 1 {
                let first = writer
                    .push_public(&event)
                    .expect_err("the sink rejects its first chunk");
                assert_eq!(first.context(), Some("destination rejected a chunk"));
                assert_eq!(
                    writer
                        .push_public(&event)
                        .expect_err("a sink failure is terminal"),
                    first
                );
                assert_eq!(writer.sink.calls, 1);
                assert_eq!(
                    writer
                        .finish()
                        .expect_err("finish retains the first failure"),
                    first
                );
            } else {
                writer
                    .push_public(&event)
                    .expect("a partial chunk stays buffered");
                assert_eq!(writer.sink.calls, 0);
                assert_eq!(
                    writer
                        .finish()
                        .expect_err("finish propagates the sink error")
                        .context(),
                    Some("destination rejected a chunk")
                );
            }
        }
    }

    #[test]
    fn collected_output_may_fill_but_not_overflow_the_address_space() {
        super::ensure_collectable(usize::MAX - 1, 1, "full").expect("fits");
        let error = super::ensure_collectable(usize::MAX, 1, "overflow").expect_err("overflows");
        assert!(error.is_capacity_exceeded());
        assert_eq!(error.context(), Some("overflow"));
    }

    #[test]
    fn input_after_the_end_of_the_document_is_recorded_as_the_failure() {
        let memory = GlobalPool::new();
        let mut writer = BytesWriter::new(&memory);
        let name = XmlName::new("note");
        writer
            .push_many([
                XmlEvent::new(EventKind::StartDocument { declaration: None }),
                XmlEvent::start_element(name),
                XmlEvent::end_element(name),
                XmlEvent::new(EventKind::EndDocument),
            ])
            .expect("complete document");
        let error = writer
            .push_many(iter::empty::<XmlEvent<'_, '_>>())
            .expect_err("document already ended");
        assert!(error.to_string().contains("input after end of document"));
        assert!(
            writer
                .failure()
                .is_some_and(|failure| failure.to_string() == error.to_string())
        );
    }
}
