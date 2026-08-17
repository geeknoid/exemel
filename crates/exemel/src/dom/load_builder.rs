use crate::sink::Sink as _;
use crate::{Error, Interner, Result, XmlEvent};
use alloc::string::String;

#[cfg(all(test, feature = "xinclude", feature = "readwrite-dom"))]
mod tests {
    use super::*;

    #[test]
    fn xinclude_finalization_propagates_actual_declared_id_name_admission_errors() {
        let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
        let mut builder = LoadBuilder::<crate::dom::DocumentSink>::new(&options).expect("builder");
        let mut reader = crate::stream::adapters::StringEventReader::from_str(
            "<!DOCTYPE r [<!ATTLIST r fresh ID #IMPLIED>]><r/>",
        );
        while let Some(event) = reader.next_raw_event() {
            builder
                .push(&event.expect("valid XML"), reader.interner(), None)
                .expect("event");
        }
        if let LoadBuilder::Include { builder, .. } = &mut builder {
            builder.freeze_campaign_sink_names();
        }
        let error = builder
            .finish_with_metadata(Some(DtdMetadata::from_reader(&reader)), None, true)
            .expect_err("new ID declaration name exceeds real interner quota");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
#[cfg_attr(
    feature = "xinclude",
    expect(clippy::panic, reason = "test assertion on enum variant")
)]
mod reserve_tests {
    use super::*;

    #[test]
    fn direct_reserve_hints_forwards_capacity_hints_to_document_sink() {
        let mut builder = LoadBuilder::<crate::dom::DocumentSink>::new(&DocumentOptions::default())
            .expect("builder");
        let hints = super::super::document_sink::SimpleRawCapacityHints {
            nodes: 256,
            text_values: 64,
            text_bytes: 1024,
            max_depth: 40,
        };
        builder.reserve_hints(hints);
        match &mut builder {
            LoadBuilder::Direct(filtered) => {
                let sink = filtered.inner_mut();
                assert!(sink.doc.nodes.capacity() >= 256);
            }
            #[cfg(feature = "xinclude")]
            LoadBuilder::Include { .. } => panic!("expected direct load builder"),
        }
    }
}

use super::dtd_metadata::DtdMetadata;
use super::event_structure::EventStructure;
use super::{
    DocumentFinish, DocumentOptions, filtered_sink::FilteredSink, tree_builder::TreeBuilder,
};
#[cfg(feature = "xinclude")]
use super::{
    XIncludeOptions,
    xinclude::{SessionDriver, event_load_builder::EventLoadBuilder},
};
#[cfg(feature = "xinclude")]
use alloc::boxed::Box;

#[derive(Debug)]
pub(super) enum LoadBuilder<B> {
    Direct(FilteredSink<B>),
    #[cfg(feature = "xinclude")]
    Include {
        builder: Box<EventLoadBuilder<B>>,
        options: XIncludeOptions,
        explicit_xinclude_reader: bool,
    },
}

impl<B: TreeBuilder> LoadBuilder<B>
where
    B::Error: Into<Error>,
{
    pub(super) fn new(options: &DocumentOptions) -> Result<Self> {
        #[cfg(feature = "xinclude")]
        if let Some(xinclude) = options.xinclude {
            let explicit_xinclude_reader = xinclude.has_reader_options();
            return Ok(Self::Include {
                builder: Box::new(EventLoadBuilder::new(
                    options.filter,
                    options.reader.recover(),
                )?),
                options: xinclude.inheriting_reader_options(options.reader),
                explicit_xinclude_reader,
            });
        }
        Ok(Self::Direct(FilteredSink::new(B::new()?, options.filter)))
    }

    #[cfg(feature = "xinclude")]
    pub(super) fn restrict_reader_options(&mut self, reader_options: crate::stream::ReaderOptions) {
        if let Self::Include {
            options,
            explicit_xinclude_reader: false,
            ..
        } = self
        {
            *options =
                options.with_reader_options(options.reader_options().restrict_with(reader_options));
        }
    }

    pub(super) fn reserve_hints(&mut self, hints: super::document_sink::SimpleRawCapacityHints) {
        match self {
            Self::Direct(builder) => builder.inner_mut().reserve_hints(hints),
            #[cfg(feature = "xinclude")]
            Self::Include { .. } => {}
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "keep direct event dispatch in the document loop"
    )]
    #[inline(always)]
    /// Push the next event. `input` is the loader's check, which has already accepted `event`.
    /// Without it, the parser checked the events.
    pub(super) fn push(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        #[cfg_attr(
            not(feature = "xinclude"),
            expect(
                unused_variables,
                reason = "only an inclusion resumes the loader's check"
            )
        )]
        input: Option<&EventStructure>,
    ) -> Result<()> {
        match self {
            Self::Direct(builder) => builder.push_event(event, names).map_err(Into::into),
            #[cfg(feature = "xinclude")]
            Self::Include { builder, .. } => builder.push(event, names, input),
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "keep direct event dispatch in the document loop"
    )]
    #[inline(always)]
    pub(super) fn retain_origin(
        &mut self,
        event: &XmlEvent<'_>,
        origin: Option<crate::model::EventOrigin<'_>>,
    ) {
        let Some(origin) = origin else { return };
        #[cfg(feature = "xinclude")]
        let kind = match event {
            XmlEvent::StartElement { .. } => crate::NodeKind::Element,
            XmlEvent::ProcessingInstruction { .. } => crate::NodeKind::ProcessingInstruction,
            _ => return,
        };
        match self {
            Self::Direct(builder) => builder.retain_event_origin(event, Some(origin)),
            #[cfg(feature = "xinclude")]
            Self::Include { builder, .. } => builder.retain_origin(event, origin, kind),
        }
    }

    pub(super) fn finish(self, parser_checked: bool) -> Result<DocumentFinish<B::Document>> {
        self.finish_with_metadata(None, None, parser_checked)
    }

    /// Finish loading. `parser_checked` reports that the crate's parser checked every event.
    /// Inclusion results are never treated as parser-checked, because text inclusions
    /// supply unchecked characters.
    pub(super) fn finish_with_metadata(
        self,
        metadata: Option<DtdMetadata<'_>>,
        base_uri: Option<String>,
        parser_checked: bool,
    ) -> Result<DocumentFinish<B::Document>> {
        match self {
            Self::Direct(builder) => {
                let mut builder = builder.into_inner();
                builder.set_base_uri(base_uri);
                if let Some(metadata) = metadata {
                    builder.absorb_metadata(metadata)?;
                }
                Ok(DocumentFinish::ready(builder.finish_tree(parser_checked)))
            }
            #[cfg(feature = "xinclude")]
            Self::Include {
                builder, options, ..
            } => {
                let engine = (*builder).finish(metadata, base_uri, options)?;
                Ok(DocumentFinish::expanding(Box::new(SessionDriver::new(
                    engine,
                ))))
            }
        }
    }
}
