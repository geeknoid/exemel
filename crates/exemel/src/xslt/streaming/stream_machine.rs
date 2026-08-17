//! Shared record input state and resumable rendering.

use super::{
    MAX_EVENT_BYTES, OutputExchange, Record, StreamRenderer, StreamState, StylesheetForStreaming,
};
use crate::dom::event_structure::EventStructure;
use crate::xslt::result::StreamDrain;
use crate::{Interner, Result, XmlEvent};

#[derive(Debug)]
pub(super) struct StreamMachine<'a> {
    pub(super) sheet: &'a StylesheetForStreaming,
    pub(super) renderer: StreamRenderer<'a>,
    state: StreamState,
    pub(super) ended: bool,
    pub(super) opened: bool,
    structure: EventStructure,
}

impl<'a> StreamMachine<'a> {
    pub(super) fn new(sheet: &'a StylesheetForStreaming, renderer: StreamRenderer<'a>) -> Self {
        Self {
            sheet,
            renderer,
            state: StreamState::default(),
            ended: false,
            opened: false,
            structure: EventStructure::document(),
        }
    }

    pub(super) fn accept(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
    ) -> Result<Option<Record>> {
        // The document structure rejects input after EndDocument and a second root element.
        self.structure.push(event, names)?;
        match event {
            XmlEvent::Text(value) | XmlEvent::CData(value) | XmlEvent::Comment(value)
                if value.as_str().len() > MAX_EVENT_BYTES =>
            {
                return Err(crate::Error::resource_limit(crate::Position::START)
                    .with_context("source event exceeds 128 KiB"));
            }
            XmlEvent::StartElement { attributes, .. }
                if attributes.iter().fold(0usize, |total, attr| {
                    total.saturating_add(attr.value.as_str().len())
                }) > MAX_EVENT_BYTES =>
            {
                return Err(crate::Error::resource_limit(crate::Position::START)
                    .with_context("source event exceeds 128 KiB"));
            }
            XmlEvent::EndDocument => {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "EventStructure::document().push has just accepted EndDocument, which requires a seen root and an empty element stack. Every previously accepted start/end event increments/decrements StreamState.depth once, so the state depth is zero too. Both check_complete error conditions are therefore false on this branch.")]
                self.check_complete()?;
                self.ended = true;
            }
            _ => {}
        }
        self.sheet.handle_event(event, names, &mut self.state)
    }

    pub(super) fn check_complete(&self) -> Result<()> {
        if !self.structure.has_root() || self.state.depth != 0 {
            return Err(crate::Error::unexpected_eof(crate::Position::START)
                .with_context("missing or unclosed source root"));
        }
        Ok(())
    }

    pub(super) async fn process(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        output: &OutputExchange,
    ) -> Result<()> {
        if !self.opened {
            let empty = Record::new(0, 0);
            let (name, attributes) = self.sheet.wrapper.as_ref();
            self.renderer
                .render_stream(&self.sheet.root_before, &empty, output)
                .await?;
            self.renderer.start_stream(name, attributes, output).await?;
            self.renderer
                .render_stream(&self.sheet.records_before, &empty, output)
                .await?;
            self.opened = true;
        }
        let record = self.accept(event, names)?;
        self.render_accepted(record, output).await
    }

    /// Render the record that [`Self::accept`] completed, then any closing output,
    /// and publish the serialized output.
    pub(super) async fn render_accepted(
        &mut self,
        record: Option<Record>,
        output: &OutputExchange,
    ) -> Result<()> {
        if let Some(record) = record {
            self.renderer
                .render_stream(&self.sheet.row, &record, output)
                .await?;
            self.state.spare_record = Some(record);
        }
        if self.ended {
            self.state.spare_record = None;
            self.state.names = super::NameSlots::default();
            #[cfg(all(test, feature = "std"))]
            crate::xslt::helpers::campaign_probe::record(
                "stream-final-retention",
                usize::from(self.state.spare_record.is_some())
                    + self.state.names.campaign_storage(),
            );
            let empty = Record::new(0, 0);
            self.renderer
                .render_stream(&self.sheet.records_after, &empty, output)
                .await?;
            self.renderer
                .close_stream(&self.sheet.wrapper.0, output)
                .await?;
            self.renderer
                .render_stream(&self.sheet.root_after, &empty, output)
                .await?;
        } else {
            output.drain(&mut self.renderer.writer).await?;
        }
        Ok(())
    }
}
