use alloc::boxed::Box;
use bytesbuf::BytesView;
use core::borrow::Borrow;
use core::fmt;
use core::iter::FusedIterator;

use super::emit::{CompactMode, ConfiguredMode, EmissionMode};
use super::event_writer_backend::EventWriterBackend;
use super::event_writer_core::EventWriterCore;
use super::writer_backend::{WriterBackend, dispatch};
use crate::{Result, model::XmlEvent};

type BatchEmitter<'a, 'm, M> = dyn FnMut(&mut EventWriterCore<'m, M>) -> Result<bool> + Send + 'a;

/// The output chunks from one call to [`EventWriter::push`] or [`EventWriter::push_many`].
///
/// The operation is an iterator of `Result<BytesView>`. Each chunk owns its bytes, so it can
/// outlive the operation and the writer. Drain the iterator through `None`, even after the last
/// chunk. If you drop it before it returns `None`, the writer cancels the session.
///
/// The iterator yields only full chunks. The writer keeps a partial chunk for the next push,
/// for [`EventWriter::flush`], or for [`EventWriter::finish`]. A chunk ends at a byte boundary,
/// so it can split a multi-byte character. An error appears once and ends the iterator.
///
/// # Examples
///
/// ```
/// use bytesbuf::mem::GlobalPool;
/// use core::num::NonZeroUsize;
/// use exemel::model::XmlEvent;
/// use exemel::stream::{EventWriter, WriterOptions};
///
/// let memory = GlobalPool::new();
/// let size = NonZeroUsize::MIN.saturating_add(3);
/// let options = WriterOptions::new().with_fragments(true).with_output_chunk_size(size);
/// let mut writer = EventWriter::with_options(options, &memory);
/// let mut sizes = Vec::new();
/// for chunk in writer.push(&XmlEvent::text("café au lait"))? {
///     sizes.push(chunk?.len());
/// }
/// assert_eq!(sizes, [4, 4, 4]);
/// let last = writer.finish()?.ok_or("no partial chunk")?;
/// assert_eq!(last.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// [`EventWriter::push`]: crate::stream::EventWriter::push
/// [`EventWriter::push_many`]: crate::stream::EventWriter::push_many
/// [`EventWriter::flush`]: crate::stream::EventWriter::flush
/// [`EventWriter::finish`]: crate::stream::EventWriter::finish
#[must_use = "exhaust the iterator to avoid cancelling the writer"]
pub struct WriterChunks<'a, 'm> {
    inner: WriterBackend<ChunkDrain<'a, 'm, CompactMode>, ChunkDrain<'a, 'm, ConfiguredMode>>,
}

struct ChunkDrain<'a, 'm, M: EmissionMode> {
    session: &'a mut EventWriterCore<'m, M>,
    event: Option<&'a XmlEvent<'a, 'a>>,
    batch: Option<Box<BatchEmitter<'a, 'm, M>>>,
    done: bool,
}

impl<'a, 'm> WriterChunks<'a, 'm> {
    pub(super) fn new(
        session: &'a mut EventWriterBackend<'m>,
        event: &'a XmlEvent<'a, 'a>,
    ) -> Result<Self> {
        let inner = match session {
            WriterBackend::Fast(writer) => WriterBackend::Fast(ChunkDrain::new(writer, event)?),
            WriterBackend::Configured(writer) => {
                WriterBackend::Configured(ChunkDrain::new(writer, event)?)
            }
        };
        Ok(Self { inner })
    }

    pub(super) fn batch<'e: 'a, I, E>(
        session: &'a mut EventWriterBackend<'m>,
        events: I,
    ) -> Result<Self>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<XmlEvent<'e, 'e>> + 'a,
    {
        let inner = match session {
            WriterBackend::Fast(writer) => WriterBackend::Fast(ChunkDrain::batch(writer, events)?),
            WriterBackend::Configured(writer) => {
                WriterBackend::Configured(ChunkDrain::batch(writer, events)?)
            }
        };
        Ok(Self { inner })
    }
}

impl<'a, 'm, M: EmissionMode> ChunkDrain<'a, 'm, M> {
    pub(super) fn new(
        session: &'a mut EventWriterCore<'m, M>,
        event: &'a XmlEvent<'a, 'a>,
    ) -> Result<Self> {
        session.check_input()?;
        session.active = true;
        Ok(Self {
            session,
            event: Some(event),
            batch: None,
            done: false,
        })
    }

    pub(super) fn batch<'e: 'a, I, E>(
        session: &'a mut EventWriterCore<'m, M>,
        events: I,
    ) -> Result<Self>
    where
        I: IntoIterator<Item = E>,
        I::IntoIter: Send + 'a,
        E: Borrow<XmlEvent<'e, 'e>> + 'a,
    {
        session.check_input()?;
        session.active = true;
        let mut events = events.into_iter();
        Ok(Self {
            session,
            event: None,
            batch: Some(Box::new(move |session| {
                let Some(event) = events.next() else {
                    // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                    return Ok(false);
                };
                session.emit_public_event(event.borrow())?;
                Ok(true)
            })),
            done: false,
        })
    }

    fn advance(&mut self) -> Result<Option<BytesView>> {
        while self.session.writer.pending_len() < self.session.writer.output_chunk_size().get() {
            if let Some(event) = self.event.take() {
                self.session.emit_public_event(event)?;
            } else if let Some(batch) = &mut self.batch {
                // #[gamma::skip(cond.always_false, cond.negate, unary.remove_not, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                if !batch(self.session)? {
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "At batch exhaustion pending output is strictly smaller than a full chunk. Deleting the break only reaches the empty-work else branch; retaining the exhausted batch is unobservable because take_chunk returns None and permanently marks the drain done. Campaign: ef355cb37293.")]
                    self.batch = None;
                    // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "equivalent", reason = "At batch exhaustion pending output is strictly smaller than a full chunk. Deleting the break only reaches the empty-work else branch; retaining the exhausted batch is unobservable because take_chunk returns None and permanently marks the drain done. Campaign: 6909a76750da 9139464fddad.")]
                    break;
                }
            } else {
                // #[gamma::skip(loop.break_to_continue, loop.delete_break, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
                break;
            }
        }
        Ok(self.session.take_chunk())
    }
}

impl fmt::Debug for WriterChunks<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.fmt(f)
    }
}

impl<M: EmissionMode> fmt::Debug for ChunkDrain<'_, '_, M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WriterChunks")
            .field("session", &self.session)
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}
impl Iterator for WriterChunks<'_, '_> {
    type Item = Result<BytesView>;

    fn next(&mut self) -> Option<Self::Item> {
        dispatch!(&mut self.inner, writer => writer.next())
    }
}

impl<M: EmissionMode> Iterator for ChunkDrain<'_, '_, M> {
    type Item = Result<BytesView>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.advance() {
            Ok(Some(chunk)) => Some(Ok(chunk)),
            Ok(None) => {
                self.done = true;
                self.session.active = false;
                None
            }
            Err(error) => {
                self.done = true;
                Some(Err(self.session.record_failure(error)))
            }
        }
    }
}

impl FusedIterator for WriterChunks<'_, '_> {}

impl<M: EmissionMode> Drop for ChunkDrain<'_, '_, M> {
    fn drop(&mut self) {
        if !self.done {
            self.session.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{EventKind, XmlName};
    use crate::writer::WriterOptions;
    use alloc::format;
    use core::num::NonZeroUsize;

    #[test]
    fn dec10_abandoned_chunks_retain_the_cancellation_context_in_both_backends() {
        let memory = bytesbuf::mem::GlobalPool::new();
        for configured in [false, true] {
            let mut options = WriterOptions::default()
                .with_fragments(true)
                .with_write_declaration(false);
            if configured {
                options = options.with_self_closing_empty_elements(true);
            }
            let mut writer = crate::stream::EventWriter::with_options(options, &memory);
            let event = XmlEvent::new(EventKind::Comment("unconsumed"));
            drop(writer.push(&event).expect("valid fragment event"));
            let first = writer
                .push(&event)
                .expect_err("an abandoned operation permanently cancels its writer");
            assert_eq!(first.category(), crate::ErrorCategory::Cancelled);
            assert_eq!(first.context(), Some("writer operation was abandoned"));
            assert_eq!(
                writer.finish().expect_err("finish retains cancellation"),
                first
            );
        }
    }

    #[test]
    fn interrupted_campaign_full_chunks_are_yielded_before_consuming_the_next_bad_event() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let options = WriterOptions::default()
            .with_write_declaration(false)
            .with_output_chunk_size(NonZeroUsize::new(8).expect("campaign fixture must succeed"));
        let mut session = EventWriterCore::configured(options, &memory);
        let events = [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::new(EventKind::Comment("x")),
            XmlEvent::end_element(XmlName::new("missing")),
        ];
        let mut drain =
            ChunkDrain::batch(&mut session, events).expect("campaign fixture must succeed");
        let debug = format!("{drain:?}");
        assert!(debug.contains("session: "));
        assert!(debug.contains("done: false"));
        assert_eq!(
            drain
                .next()
                .expect("campaign fixture must succeed")
                .expect("campaign fixture must succeed")
                .to_vec(),
            b"<!--x-->"
        );
        drain
            .next()
            .expect("campaign fixture must succeed")
            .expect_err("the malformed closing event must fail");
        assert!(drain.next().is_none());
    }
}
