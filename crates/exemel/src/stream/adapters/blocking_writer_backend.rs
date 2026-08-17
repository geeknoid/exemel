use std::io::Write;

use super::blocking_writer_core::BlockingWriterCore;
use crate::writer::emit::{CompactMode, ConfiguredMode};
use crate::writer::event_writer_backend::EventWriterBackend;
use crate::writer::scoped_element::ScopedElement;
use crate::writer::writer_backend::{WriterBackend, dispatch};
use crate::{
    Error, Result,
    model::{Attributes, Namespaces, XmlName},
};
use core::borrow::Borrow;

pub(super) type BlockingWriterBackend<'m, W> = WriterBackend<
    BlockingWriterCore<'m, W, CompactMode>,
    BlockingWriterCore<'m, W, ConfiguredMode>,
>;

impl<'m, W: Write> BlockingWriterBackend<'m, W> {
    pub(super) fn from_session(session: EventWriterBackend<'m>, out: W) -> Self {
        match session {
            WriterBackend::Fast(session) => Self::Fast(BlockingWriterCore::new(session, out)),
            WriterBackend::Configured(session) => {
                Self::Configured(BlockingWriterCore::new(session, out))
            }
        }
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        dispatch!(self, writer => writer.failure())
    }

    pub(super) fn push_raw(
        &mut self,
        event: &crate::XmlEvent<'_>,
        names: &crate::Interner,
    ) -> Result<()> {
        dispatch!(self, writer => writer.push_raw(event, names))
    }

    #[inline]
    pub(super) fn push(&mut self, event: &crate::model::XmlEvent<'_, '_>) -> Result<()> {
        dispatch!(self, writer => writer.push(event))
    }

    pub(super) fn push_many<'e, I, E>(&mut self, events: I) -> Result<()>
    where
        I: IntoIterator<Item = E>,
        E: Borrow<crate::model::XmlEvent<'e, 'e>>,
    {
        dispatch!(self, writer => writer.push_many(events))
    }

    pub(super) fn flush(&mut self) -> Result<()> {
        dispatch!(self, writer => writer.flush())
    }

    pub(super) fn finish(&mut self) -> Result<()> {
        dispatch!(self, writer => writer.finish())
    }

    pub(super) fn is_finished(&self) -> bool {
        dispatch!(self, writer => writer.is_finished())
    }

    pub(super) fn into_output(self) -> W {
        dispatch!(self, writer => writer.into_output())
    }

    pub(super) fn begin_scope<'n>(
        &mut self,
        name: XmlName<'n>,
        attributes: Attributes<'n>,
        namespaces: Namespaces<'n>,
    ) -> Result<ScopedElement<'n>> {
        dispatch!(self, writer => writer.begin_scope(name, attributes, namespaces))
    }

    pub(super) fn end_scope(&mut self, token: ScopedElement<'_>) -> Result<()> {
        dispatch!(self, writer => writer.end_scope(token))
    }

    pub(super) fn scope_text(&mut self, text: &str) -> Result<()> {
        dispatch!(self, writer => writer.scope_text(text))
    }

    #[inline]
    pub(super) fn scope_text_element(&mut self, name: XmlName<'_>, text: &str) -> Result<()> {
        dispatch!(self, writer => writer.scope_text_element(name, text))
    }

    pub(super) fn scope_cdata(&mut self, text: &str) -> Result<()> {
        dispatch!(self, writer => writer.scope_cdata(text))
    }

    pub(super) fn scope_comment(&mut self, text: &str) -> Result<()> {
        dispatch!(self, writer => writer.scope_comment(text))
    }

    pub(super) fn scope_pi(&mut self, target: &str, data: &str) -> Result<()> {
        dispatch!(self, writer => writer.scope_pi(target, data))
    }

    pub(super) fn start_scope_document(&mut self) -> Result<()> {
        dispatch!(self, writer => writer.start_scope_document())
    }

    pub(super) fn end_scope_document(&mut self) -> Result<()> {
        dispatch!(self, writer => writer.end_scope_document())
    }

    pub(super) fn scope_failure(&mut self, error: Error) -> Error {
        dispatch!(self, writer => writer.scope_failure(error))
    }

    pub(super) fn abort_scope(&mut self) {
        dispatch!(self, writer => writer.abort_scope());
    }
}
