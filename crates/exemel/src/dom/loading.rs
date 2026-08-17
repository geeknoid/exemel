use alloc::string::ToString;

use crate::stream::adapters::EventReader;
use crate::{Error, Position, Result};

use super::document_finish::FinishStep;
use super::dtd_metadata::DtdMetadata;
use super::event_structure::EventStructure;
use super::load_builder::LoadBuilder;
use super::tree_builder::TreeBuilder;
use super::{DocumentLoadOptions, LoadHandler, LoadRequest};

/// Answers `request` with `handler`, or reports the resource unavailable if there is no handler.
fn answer(request: LoadRequest<'_>, handler: &mut Option<&mut LoadHandler<'_>>) -> Result<()> {
    if let Some(handler) = handler {
        return handler(request);
    }
    match request {
        LoadRequest::Resource(request) => {
            request.unavailable();
            Ok(())
        }
        #[cfg(feature = "xinclude")]
        LoadRequest::Include(request) => request.unavailable(),
    }
}

#[cold]
#[inline(never)]
fn apply_start_document_metadata<B: TreeBuilder>(
    input_hint: Option<&str>,
    #[cfg(feature = "xinclude")] reader_options: Option<crate::stream::ReaderOptions>,
    structure: &mut EventStructure,
    builder: &mut LoadBuilder<B>,
) where
    B::Error: Into<Error>,
{
    #[cfg(feature = "xinclude")]
    if let Some(reader_options) = reader_options {
        builder.restrict_reader_options(reader_options);
    }
    if let Some(input) = input_hint {
        let hints = super::document_sink::loading_capacity_hints(input);
        structure.reserve_depth(hints.max_depth);
        builder.reserve_hints(hints);
    }
}

#[cfg_attr(
    not(feature = "xinclude"),
    expect(
        clippy::never_loop,
        reason = "Without XInclude requests, finalization yields exactly one completed document."
    )
)]
pub(super) fn parse<'input, B: TreeBuilder>(
    mut reader: impl EventReader<'input>,
    options: &DocumentLoadOptions,
    mut handler: Option<&mut LoadHandler<'_>>,
) -> Result<B::Document>
where
    B::Error: Into<Error>,
{
    let base_uri = reader
        .base_uri()
        .or_else(|| options.base_uri())
        .map(ToString::to_string);
    let mut structure = EventStructure::document_with_recovery(reader.is_recovering());
    let mut builder = LoadBuilder::<B>::new(options.document_options())?;
    let mut names = None;
    let mut parser_checked = true;
    let mut saw_first = false;
    while let Some(event) = reader.next_event_with_resources(base_uri.as_deref(), &mut |request| {
        answer(LoadRequest::Resource(request), &mut handler)
    }) {
        let event = event?;
        parser_checked &= event.is_parser_checked();
        let normalized =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
        crate::normalized_event::normalize(&event, &mut names)?;
        let (raw, names) = normalized.parts();
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "EventStructure::document_with_recovery accepts StartDocument only as the first event (DocumentPhase::Empty); any later StartDocument immediately fails structure.push and drops structure and builder.")]
        !saw_first {
            // #[gamma::skip(stmt.delete_assign, assign_value.default, literal.bool_flip, tag = "equivalent", reason = "EventStructure::document_with_recovery accepts StartDocument only as the first event; keeping saw_first false only re-checks matches!(raw, StartDocument) on subsequent events, where any second StartDocument immediately fails structure.push and drops structure and builder.")]
            saw_first = true;
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "On the first event, any non-StartDocument immediately fails EventStructure::push (expected start of document) on the next line and drops the local structure and builder whose capacities were modified.")]
            matches!(raw, crate::XmlEvent::StartDocument { .. }) {
                apply_start_document_metadata(
                    event.input_hint(),
                    #[cfg(feature = "xinclude")]
                    event.reader_options().copied(),
                    &mut structure,
                    &mut builder,
                );
            }
        }
        structure.push(raw, names)?;
        builder.push(raw, names, Some(&structure))?;
        builder.retain_origin(raw, event.event_origin());
    }
    structure.finish()?;
    let mut finish = builder.finish_with_metadata(
        Some(DtdMetadata::from_reader(&reader)),
        base_uri,
        parser_checked,
    )?;
    loop {
        match (
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The loop returns immediately on Complete or Err; a live finalizer supplies Include, Complete or Err before None is reachable.")]
            finish
                .next_step() // coverage:ignore-next-line -- finalizer cannot exhaust.
                .ok_or_else(|| Error::cancelled(Position::START))?
        )? {
            FinishStep::Complete(document) => return Ok(document),
            #[cfg(feature = "xinclude")]
            FinishStep::Include(request) => answer(LoadRequest::Include(request), &mut handler)?,
        }
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "regression assertions")]

    use super::*;
    use crate::Declaration;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::stream::adapters::StringEventReader;
    use alloc::string::String;
    #[cfg(feature = "xinclude")]
    use alloc::vec;
    #[cfg(feature = "xinclude")]
    use alloc::vec::Vec;

    struct Reject<const STAGE: u8>;

    impl<const STAGE: u8> Sink for Reject<STAGE> {
        type Error = Error;

        fn start_document(&mut self, _: Option<&Declaration>) -> Result<()> {
            Ok(())
        }
        fn doctype(&mut self, _: &str, _: Option<&str>, _: Option<&str>) -> Result<()> {
            Ok(())
        }
        fn start_element(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: &[SinkAttr<'_>],
            _: &[SinkNs<'_>],
        ) -> Result<()> {
            if STAGE == 1 {
                Err(Error::capacity_exceeded(Position::START).with_context("event admission"))
            } else {
                Ok(())
            }
        }
        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<()> {
            Ok(())
        }
        fn text(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn cdata(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn comment(&mut self, _: &str) -> Result<()> {
            Ok(())
        }
        fn processing_instruction(&mut self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn end_document(&mut self) -> Result<()> {
            Ok(())
        }
    }

    impl<const STAGE: u8> TreeBuilder for Reject<STAGE> {
        type Document = ();

        fn new() -> Result<Self> {
            if STAGE == 0 {
                Err(Error::capacity_exceeded(Position::START).with_context("builder admission"))
            } else {
                Ok(Self)
            }
        }
        fn absorb_metadata(&mut self, _: DtdMetadata<'_>) -> Result<()> {
            Err(Error::capacity_exceeded(Position::START).with_context("metadata admission"))
        }
        fn set_base_uri(&mut self, _: Option<String>) {}
        fn finish_tree(self, _: bool) {}
    }

    #[test]
    fn synchronous_loading_returns_builder_event_and_final_metadata_errors_without_unwinding() {
        let options = DocumentLoadOptions::default();
        let create = || StringEventReader::from_str("<r/>");
        assert_eq!(
            parse::<Reject<0>>(create(), &options, None)
                .unwrap_err()
                .context(),
            Some("builder admission")
        );
        assert_eq!(
            parse::<Reject<1>>(create(), &options, None)
                .unwrap_err()
                .context(),
            Some("event admission")
        );
        assert_eq!(
            parse::<Reject<2>>(create(), &options, None)
                .unwrap_err()
                .context(),
            Some("metadata admission")
        );
    }

    #[cfg(feature = "xinclude")]
    struct SwitchingReader {
        old: crate::Interner,
        new: crate::Interner,
        events: Vec<(bool, crate::XmlEvent<'static>)>,
        position: usize,
    }

    #[cfg(feature = "xinclude")]
    impl SwitchingReader {
        fn new() -> Self {
            use crate::{Attribute, ExpandedName, NamespaceBinding, QName, XmlEvent, XmlText};

            let mut old = crate::Interner::new();
            let root = QName::local(old.intern("outer"));
            let root_expanded = ExpandedName::no_namespace(root.local);
            let mut new = crate::Interner::new();
            new.intern("shadow");
            let xi = new.intern("xi");
            let uri = new.intern("http://www.w3.org/2001/XInclude");
            let include = QName {
                prefix: Some(xi),
                local: new.intern("include"),
            };
            let fallback = QName {
                prefix: Some(xi),
                local: new.intern("fallback"),
            };
            let payload = QName::local(new.intern("payload"));
            let start = |name, expanded, attributes, namespaces| XmlEvent::StartElement {
                name,
                expanded,
                attributes,
                namespaces,
                empty: false,
            };
            let end = |name, expanded| XmlEvent::EndElement { name, expanded };
            let href = QName::local(new.intern("href"));
            Self {
                old,
                new,
                events: vec![
                    (false, XmlEvent::StartDocument { declaration: None }),
                    (false, start(root, root_expanded, vec![], vec![])),
                    (
                        true,
                        start(
                            include,
                            ExpandedName::new(Some(uri), include.local),
                            vec![Attribute {
                                name: href,
                                expanded: ExpandedName::no_namespace(href.local),
                                value: XmlText::from("urn:missing"),
                            }],
                            vec![NamespaceBinding {
                                prefix: Some(xi),
                                uri,
                            }],
                        ),
                    ),
                    (
                        true,
                        start(
                            fallback,
                            ExpandedName::new(Some(uri), fallback.local),
                            vec![],
                            vec![],
                        ),
                    ),
                    (
                        true,
                        start(
                            payload,
                            ExpandedName::no_namespace(payload.local),
                            vec![],
                            vec![],
                        ),
                    ),
                    (
                        true,
                        end(payload, ExpandedName::no_namespace(payload.local)),
                    ),
                    (
                        true,
                        end(fallback, ExpandedName::new(Some(uri), fallback.local)),
                    ),
                    (
                        true,
                        end(include, ExpandedName::new(Some(uri), include.local)),
                    ),
                    (false, end(root, root_expanded)),
                    (false, XmlEvent::EndDocument),
                ],
                position: 0,
            }
        }
    }

    #[cfg(feature = "xinclude")]
    impl EventReader<'static> for SwitchingReader {
        fn next_event(&mut self) -> Option<Result<crate::model::XmlEvent<'_, 'static>>> {
            let (new, event) = self.events.get(self.position)?;
            self.position += 1;
            Some(Ok(crate::model::XmlEvent::from_raw(
                event.clone(),
                if *new { &self.new } else { &self.old },
            )))
        }
    }

    #[cfg(feature = "xinclude")]
    #[test]
    fn loading_and_event_push_keep_lexical_frames_when_native_event_interners_change() {
        use crate::dom::{DocumentOptions, DocumentSink, EventParser, ParserItem, XIncludeOptions};

        let document_options = DocumentOptions::default().with_xinclude(XIncludeOptions::default());
        let options = DocumentLoadOptions::default().with_document_options(document_options);
        let document = parse::<DocumentSink>(SwitchingReader::new(), &options, None).unwrap();
        assert_eq!(document.document_element().unwrap().local_name(), "outer");
        assert_eq!(
            document
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "payload"
        );

        let mut reader = SwitchingReader::new();
        let mut parser = EventParser::with_options(&document_options).unwrap();
        while let Some(event) = reader.next_event() {
            parser.push(&event.unwrap()).unwrap();
        }
        let mut finish = parser.finish().unwrap();
        let document = loop {
            match finish.next_item().unwrap().unwrap() {
                ParserItem::Include(request) => request.unavailable().unwrap(),
                ParserItem::Complete(document) => break document,
                ParserItem::Resource(request) => request.unavailable(),
            }
        };
        assert_eq!(document.document_element().unwrap().local_name(), "outer");
        assert_eq!(
            document
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "payload"
        );
    }

    #[test]
    #[cfg_attr(
        feature = "xinclude",
        expect(clippy::panic, reason = "test assertion on enum variant")
    )]
    fn start_document_metadata_reserves_structure_depth_and_builder_capacity() {
        let mut deep_input = String::with_capacity(1200);
        for _ in 0..40 {
            deep_input.push_str("<a>");
        }
        deep_input.push_str(&"x".repeat(920));
        for _ in 0..40 {
            deep_input.push_str("</a>");
        }
        let hints = super::super::document_sink::loading_capacity_hints(&deep_input);
        assert!(hints.max_depth > 32, "depth hint must exceed 32: {hints:?}");
        let mut structure = EventStructure::document_with_recovery(false);
        let mut builder =
            LoadBuilder::<crate::dom::DocumentSink>::new(&crate::dom::DocumentOptions::default())
                .unwrap();
        apply_start_document_metadata(
            Some(&deep_input),
            #[cfg(feature = "xinclude")]
            None,
            &mut structure,
            &mut builder,
        );
        assert!(structure.open_capacity() >= hints.max_depth);
        match &mut builder {
            LoadBuilder::Direct(filtered) => {
                assert!(filtered.inner_mut().doc.nodes.capacity() >= hints.nodes);
            }
            #[cfg(feature = "xinclude")]
            LoadBuilder::Include { .. } => panic!("expected direct load builder"),
        }

        // Large dense input whose node hint exceeds DocumentSink's default 256-node capacity.
        let large_dense = "<a k='1'/><b/>  ".repeat(120);
        let large_hints = super::super::document_sink::loading_capacity_hints(&large_dense);
        let mut large_structure = EventStructure::document_with_recovery(false);
        let mut large_builder =
            LoadBuilder::<crate::dom::DocumentSink>::new(&crate::dom::DocumentOptions::default())
                .unwrap();
        let initial_cap = match &mut large_builder {
            LoadBuilder::Direct(filtered) => filtered.inner_mut().doc.nodes.capacity(),
            #[cfg(feature = "xinclude")]
            LoadBuilder::Include { .. } => panic!("expected direct load builder"),
        };
        assert!(
            large_hints.nodes > initial_cap,
            "node hint must exceed default capacity: {large_hints:?} vs {initial_cap}"
        );
        apply_start_document_metadata(
            Some(&large_dense),
            #[cfg(feature = "xinclude")]
            None,
            &mut large_structure,
            &mut large_builder,
        );
        match &mut large_builder {
            LoadBuilder::Direct(filtered) => {
                assert!(filtered.inner_mut().doc.nodes.capacity() >= large_hints.nodes);
            }
            #[cfg(feature = "xinclude")]
            LoadBuilder::Include { .. } => panic!("expected direct load builder"),
        }
    }
}
