use bytesbuf::BytesView;
use core::borrow::Borrow;
use std::io::{self, Write};

use crate::writer::emit::EmissionMode;
use crate::writer::event_writer_core::EventWriterCore;
use crate::{Error, Position, Result};
use alloc::format;

#[derive(Debug)]
pub(super) struct BlockingWriterCore<'m, W, M: EmissionMode> {
    session: EventWriterCore<'m, M>,
    out: W,
    pending: BytesView,
    io_failure: Option<Error>,
    finished: bool,
}

impl<'m, W: Write, M: EmissionMode> BlockingWriterCore<'m, W, M> {
    #[inline]
    fn drain_scope(&mut self) -> crate::Result<()> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "An extra drain(false) still calls session.take_chunk, which independently returns None unless a complete output chunk is available. Campaign: 68e93b0a6ad8.")]
        self.session.has_full_chunk() {
            self.drain(false)?;
        }
        Ok(())
    }
    pub(crate) fn begin_scope<'n>(
        &mut self,
        name: crate::model::XmlName<'n>,
        attributes: crate::model::Attributes<'n>,
        namespaces: crate::model::Namespaces<'n>,
    ) -> crate::Result<crate::writer::scoped_element::ScopedElement<'n>> {
        self.check_input()?;
        let token = self.session.begin_scope(name, attributes, namespaces)?;
        self.drain_scope()?;
        Ok(token)
    }
    pub(crate) fn end_scope(
        &mut self,
        token: crate::writer::scoped_element::ScopedElement<'_>,
    ) -> crate::Result<()> {
        self.check_input()?;
        self.session.end_scope(token)?;
        self.drain_scope()
    }
    pub(crate) fn scope_text(&mut self, text: &str) -> crate::Result<()> {
        self.check_input()?;
        self.session.scope_text(text)?;
        self.drain_scope()
    }
    pub(crate) fn scope_text_element(
        &mut self,
        name: crate::model::XmlName<'_>,
        text: &str,
    ) -> crate::Result<()> {
        self.check_input()?;
        self.session.scope_text_element(name, text)?;
        self.drain_scope()
    }
    pub(crate) fn scope_cdata(&mut self, text: &str) -> crate::Result<()> {
        self.check_input()?;
        self.session.scope_cdata(text)?;
        self.drain_scope()
    }
    pub(crate) fn scope_comment(&mut self, text: &str) -> crate::Result<()> {
        self.check_input()?;
        self.session.scope_comment(text)?;
        self.drain_scope()
    }
    pub(crate) fn scope_pi(&mut self, target: &str, data: &str) -> crate::Result<()> {
        self.check_input()?;
        self.session.scope_pi(target, data)?;
        self.drain_scope()
    }
    pub(crate) fn start_scope_document(&mut self) -> crate::Result<()> {
        self.check_input()?;
        self.session.start_scope_document()?;
        self.drain_scope()
    }
    pub(crate) fn end_scope_document(&mut self) -> crate::Result<()> {
        self.check_input()?;
        self.session.end_scope_document()?;
        self.drain_scope()
    }
    pub(super) fn new(session: EventWriterCore<'m, M>, out: W) -> Self {
        Self {
            session,
            out,
            pending: BytesView::new(),
            io_failure: None,
            finished: false,
        }
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        self.session.failure().or(self.io_failure.as_ref())
    }

    pub(super) fn push_raw(
        &mut self,
        event: &crate::XmlEvent<'_>,
        names: &crate::Interner,
    ) -> Result<()> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "check_input is a no-op when not finished and no failure is latched, and session.push_buffered immediately returns the same session failure.")]
        self.finished || self.io_failure.is_some() {
            self.check_input()?;
        }
        self.session.push_buffered(event, names)?;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec13 44357d3e2981: drain(false) independently returns without output unless session.take_chunk supplies a complete chunk.")]
        self.session.has_full_chunk() {
            self.drain(false)?;
        }
        Ok(())
    }

    #[inline]
    pub(super) fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "check_input is a no-op when not finished and no failure is latched, and session.push_public_buffered immediately returns the same session failure.")]
        self.finished || self.io_failure.is_some() {
            self.check_input()?;
        }
        self.session.push_public_buffered(event)?;
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "An extra drain(false) still calls session.take_chunk, which independently returns None unless a complete output chunk is available. Campaign: af7c4d621e5e.")]
        self.session.has_full_chunk() {
            self.drain(false)?;
        }
        Ok(())
    }

    pub(super) fn push_many<'e, I, E>(&mut self, events: I) -> Result<()>
    where
        I: IntoIterator<Item = E>,
        E: Borrow<crate::model::XmlEvent<'e, 'e>>,
    {
        self.check_input()?;
        for event in events {
            self.push(event.borrow())?;
        }
        Ok(())
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        if let Some(error) = self.session.failure() {
            return Err(error.clone());
        }
        self.drain(true)?;
        if let Err(error) = self.out.flush() {
            return Err(self.record_io(error, "flushing XML output"));
        }
        self.io_failure = None;
        Ok(())
    }

    pub(super) fn finish(&mut self) -> Result<()> {
        self.session.check_complete()?;
        if !self.finished || self.io_failure.is_some() {
            self.flush()?;
            self.finished = true;
        }
        Ok(())
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished && self.failure().is_none()
    }

    pub(super) fn into_output(self) -> W {
        self.out
    }

    pub(super) fn scope_failure(&mut self, error: Error) -> Error {
        let error = self.failure().cloned().unwrap_or(error);
        self.session.record_failure(error)
    }

    pub(super) fn abort_scope(&mut self) {
        if let Some(error) = self.failure().cloned() {
            self.session.record_failure(error);
        } else {
            self.session.cancel();
        }
    }

    #[inline]
    fn check_input(&mut self) -> Result<()> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        if self.finished {
            return Err(self.session.record_failure(
                Error::invalid_state(Position::START).with_context("input after finish"),
            ));
        }
        Ok(())
    }

    fn record_io(&mut self, error: io::Error, phase: &'static str) -> Error {
        let error = io_error(error, phase);
        self.io_failure = Some(error.clone());
        error
    }

    fn drain(&mut self, flush_partial: bool) -> Result<()> {
        loop {
            if
            // #[gamma::skip(cond.always_false, cond.negate, tag = "timeout", reason = "Without fetching the next pending chunk, draining cannot make progress.")]
            self.pending.is_empty() {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "The assignment replaces an already empty pending BytesView with another empty view before obtaining the next chunk; it only releases empty backing storage earlier. Campaign: 57529ba7635b.")]
                self.pending = BytesView::new();
                let chunk = if flush_partial {
                    self.session.take_buffered_chunk()
                } else {
                    self.session.take_chunk()
                };
                let Some(chunk) = chunk else {
                    return Ok(());
                };
                self.pending = chunk;
            }
            // #[gamma::skip(cond.negate, unary.remove_not, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
            while !self.pending.is_empty() {
                let slice = self.pending.first_slice();
                match self.out.write(slice) {
                    Ok(0) => {
                        return Err(
                            self.record_io(io::ErrorKind::WriteZero.into(), "writing XML output")
                        );
                    }
                    Ok(count) if count <= slice.len() => self.pending.advance(count),
                    Ok(_) => {
                        return Err(self.record_io(
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                "destination acknowledged more bytes than supplied",
                            ),
                            "writing XML output",
                        ));
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => return Err(self.record_io(error, "writing XML output")),
                }
            }
        }
    }
}

pub(super) fn io_error(error: io::Error, phase: &'static str) -> Error {
    Error::io(Position::START, &error)
        .with_context(format!("{phase}: {error}"))
        .with_source(error)
}

#[cfg(test)]
mod interrupted_campaign_tests {
    use super::*;
    use crate::writer::WriterOptions;
    use alloc::vec::Vec;
    use core::mem;
    use core::num::NonZeroUsize;

    #[test]
    fn push_keeps_session_then_io_then_completion_failure_precedence() {
        let memory = bytesbuf::mem::GlobalPool::new();
        for (session_failed, io_failed, finished) in [
            (false, false, true),
            (false, true, false),
            (false, true, true),
            (true, false, false),
            (true, true, true),
        ] {
            let session =
                EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
            let mut writer = BlockingWriterCore::new(session, Vec::new());
            if finished {
                writer.finish().expect("an empty fragment can finish");
            }
            let io_error = io_failed
                .then(|| writer.record_io(io::Error::other("output failed"), "writing XML output"));
            let session_error = session_failed.then(|| {
                writer.session.record_failure(
                    Error::invalid_state(Position::START).with_context("session failed"),
                )
            });
            let expected = session_error.or(io_error).unwrap_or_else(|| {
                Error::invalid_state(Position::START).with_context("input after finish")
            });
            let event = crate::model::XmlEvent::new(crate::model::EventKind::Comment("comment"));
            assert_eq!(writer.push(&event), Err(expected.clone()));
            #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
            assert_eq!(
                writer.push_raw(
                    &crate::XmlEvent::Comment("comment".into()),
                    &crate::Interner::new()
                ),
                Err(expected)
            );
            assert_eq!(writer.out, b"");
        }
    }

    #[test]
    fn dec10_finished_writers_reject_every_scoped_operation_without_panicking() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let session =
            EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        writer.finish().expect("an empty fragment can finish");
        for result in [
            writer.scope_text("text"),
            writer.scope_text_element(crate::model::XmlName::new("child"), "text"),
            writer.scope_cdata("text"),
            writer.scope_comment("text"),
            writer.scope_pi("target", "data"),
            writer.start_scope_document(),
            writer.end_scope_document(),
        ] {
            assert_eq!(
                result
                    .expect_err("finished writers reject scoped input")
                    .context(),
                Some("input after finish")
            );
        }
    }

    #[test]
    fn dec10_scoped_validation_errors_return_instead_of_panicking() {
        let memory = bytesbuf::mem::GlobalPool::new();
        for comment in [false, true] {
            let session =
                EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
            let mut writer = BlockingWriterCore::new(session, Vec::new());
            let token = writer
                .begin_scope(
                    crate::model::XmlName::new("root"),
                    crate::model::Attributes::new(&[]),
                    crate::model::Namespaces::new(&[]),
                )
                .expect("valid root scope");
            let error = if comment {
                writer.scope_comment("invalid--comment")
            } else {
                writer.scope_cdata("\0")
            }
            .expect_err("invalid scoped content returns an error");
            assert_eq!(writer.failure(), Some(&error));
            assert_eq!(
                writer
                    .end_scope(token)
                    .expect_err("failure remains latched"),
                error
            );
        }
        let session =
            EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        let outer = writer
            .begin_scope(
                crate::model::XmlName::new("root"),
                crate::model::Attributes::new(&[]),
                crate::model::Namespaces::new(&[]),
            )
            .expect("valid outer scope");
        let inner = writer
            .begin_scope(
                crate::model::XmlName::new("child"),
                crate::model::Attributes::new(&[]),
                crate::model::Namespaces::new(&[]),
            )
            .expect("valid inner scope");
        let first = writer
            .end_scope(outer)
            .expect_err("an inner scope remains open");
        assert_eq!(first.context(), Some("element scope closed out of order"));
        assert_eq!(
            writer.end_scope(inner).expect_err("failure stays latched"),
            first
        );

        let session =
            EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        assert_eq!(
            writer
                .end_scope_document()
                .expect_err("fragments cannot end documents")
                .context(),
            Some("document boundaries and doctypes are not permitted in fragments")
        );
    }

    #[test]
    fn dec10_aborting_a_scope_makes_an_io_failure_permanent() {
        struct FailFirst(bool);
        impl Write for FailFirst {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                if mem::replace(&mut self.0, false) {
                    Err(io::Error::other("first write failed"))
                } else {
                    Ok(buf.len())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let memory = bytesbuf::mem::GlobalPool::new();
        let session = EventWriterCore::configured(
            WriterOptions::default()
                .with_fragments(true)
                .with_write_declaration(false)
                .with_output_chunk_size(NonZeroUsize::new(1).expect("nonzero")),
            &memory,
        );
        let mut writer = BlockingWriterCore::new(session, FailFirst(true));
        let first = writer
            .begin_scope(
                crate::model::XmlName::new("root"),
                crate::model::Attributes::new(&[]),
                crate::model::Namespaces::new(&[]),
            )
            .expect_err("the first scope write fails");
        assert_eq!(first.category(), crate::ErrorCategory::Io);
        writer.abort_scope();
        assert_eq!(
            writer
                .flush()
                .expect_err("aborted scopes cannot retry output"),
            first
        );
        assert_eq!(writer.failure(), Some(&first));
    }

    #[test]
    fn finished_status_requires_completion_without_a_later_failure() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let session =
            EventWriterCore::configured(WriterOptions::default().with_fragments(true), &memory);
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        assert!(!writer.is_finished());
        writer.finish().expect("campaign fixture must succeed");
        assert!(writer.is_finished());
        let error = writer
            .check_input()
            .expect_err("campaign fixture must be rejected");
        assert_eq!(error.context(), Some("input after finish"));
        assert!(!writer.is_finished());
    }

    #[test]
    fn public_push_drains_full_chunks_but_retains_a_partial_chunk_until_finish() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let session = EventWriterCore::configured(
            WriterOptions::default()
                .with_fragments(true)
                .with_write_declaration(false)
                .with_output_chunk_size(
                    NonZeroUsize::new(7).expect("campaign fixture must succeed"),
                ),
            &memory,
        );
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        writer
            .push(&crate::model::XmlEvent::new(
                crate::model::EventKind::Comment("abcdefgh"),
            ))
            .expect("campaign fixture must succeed");
        assert_eq!(writer.out, b"<!--abcdefgh--");
        writer.finish().expect("campaign fixture must succeed");
        assert_eq!(writer.out, b"<!--abcdefgh-->");
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    #[test]
    fn raw_push_preserves_chunk_timing_and_propagates_input_and_io_failures() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let session = EventWriterCore::configured(
            WriterOptions::default()
                .with_fragments(true)
                .with_write_declaration(false)
                .with_output_chunk_size(NonZeroUsize::new(7).expect("the chunk size is nonzero")),
            &memory,
        );
        let names = crate::Interner::new();
        let event = crate::XmlEvent::Comment("abcdefgh".into());
        let mut writer = BlockingWriterCore::new(session, Vec::new());
        writer
            .push_raw(&event, &names)
            .expect("the comment is valid fragment content");
        assert_eq!(writer.out, b"<!--abcdefgh--");
        writer.finish().expect("the valid fragment can finish");
        writer
            .push_raw(&event, &names)
            .expect_err("a finished writer rejects more input");

        let session = EventWriterCore::configured(
            WriterOptions::default()
                .with_fragments(true)
                .with_output_chunk_size(NonZeroUsize::new(1).expect("the chunk size is nonzero")),
            &memory,
        );
        let mut writer = BlockingWriterCore::new(
            session,
            crate::io_failure::FailingWrite::new(io::ErrorKind::Other, "write failed"),
        );
        assert_eq!(
            writer
                .push_raw(&event, &names)
                .expect_err("output failures must propagate")
                .category(),
            crate::ErrorCategory::Io
        );
    }
}
