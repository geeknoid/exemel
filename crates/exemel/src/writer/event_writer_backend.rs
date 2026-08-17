use bytesbuf::{BytesView, mem::Memory};

use super::emit::{CompactMode, CompactOptions, ConfiguredMode};
use super::event_writer_core::EventWriterCore;
use super::writer_backend::{WriterBackend, dispatch};
use super::{OutputEncoding, WriterOptions};
use crate::{Error, Result};

pub(crate) type EventWriterBackend<'m> =
    WriterBackend<EventWriterCore<'m, CompactMode>, EventWriterCore<'m, ConfiguredMode>>;

impl<'m> EventWriterBackend<'m> {
    #[inline]
    pub(crate) fn with_options(options: WriterOptions, memory: &'m (dyn Memory + Sync)) -> Self {
        match CompactOptions::for_options(&options) {
            Some(compact) => Self::Fast(EventWriterCore::compact(
                compact,
                options.fragments(),
                memory,
            )),
            None => Self::Configured(EventWriterCore::configured(options, memory)),
        }
    }

    pub(crate) fn failure(&self) -> Option<&Error> {
        dispatch!(self, writer => writer.failure())
    }

    pub(crate) fn encoding(&self) -> OutputEncoding {
        dispatch!(self, writer => writer.encoding())
    }

    pub(crate) fn check_input(&mut self) -> Result<()> {
        dispatch!(self, writer => writer.check_input())
    }

    pub(crate) fn push_public_buffered(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
    ) -> Result<()> {
        dispatch!(self, writer => writer.push_public_buffered(event))
    }

    pub(crate) fn take_chunk(&mut self) -> Option<BytesView> {
        dispatch!(self, writer => writer.take_chunk())
    }

    pub(crate) fn flush(&mut self) -> Result<Option<BytesView>> {
        dispatch!(self, writer => writer.flush())
    }

    pub(crate) fn finish(self) -> Result<Option<BytesView>> {
        dispatch!(self, writer => writer.finish())
    }
}
