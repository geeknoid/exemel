use alloc::boxed::Box;

use crate::{Error, Interner, Position, Result, XmlEvent};

use super::event_structure::EventStructure;
use super::load_builder::LoadBuilder;
use super::tree_builder::TreeBuilder;
use super::{DocumentFinish, DocumentOptions};

#[derive(Debug)]
pub(super) struct EventParseEngine<B> {
    builder: LoadBuilder<B>,
    structure: EventStructure,
    failure: Option<Error>,
    parser_checked: bool,
}

impl<B: TreeBuilder> EventParseEngine<B>
where
    B::Error: Into<Error>,
{
    pub(super) fn new(options: &DocumentOptions) -> Result<Self> {
        Ok(Self {
            builder: LoadBuilder::new(options)?,
            structure: EventStructure::document(),
            failure: None,
            parser_checked: true,
        })
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    /// Convert a public `event` to the internal form, using `names` for names the event does not
    /// lend, and add it to the document. The first failure ends the session.
    pub(super) fn push_with_origin(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        names: &mut Option<Box<Interner>>,
        origin: Option<crate::model::EventOrigin<'_>>,
    ) -> Result<()> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        let result = crate::normalized_event::normalize(event, names).and_then(|normalized| {
            let (raw, raw_names) = normalized.parts();
            #[cfg(feature = "xinclude")]
            if matches!(raw, XmlEvent::StartDocument { .. })
                && let Some(reader_options) = event.reader_options()
            {
                self.builder.restrict_reader_options(*reader_options);
            }
            self.push_raw(
                raw,
                raw_names,
                origin.or_else(|| event.event_origin()),
                event.is_parser_checked(),
            )
        });
        if let Err(error) = &result {
            self.failure = Some(error.clone());
        }
        result
    }

    fn push_raw(
        &mut self,
        event: &XmlEvent<'_>,
        names: &Interner,
        origin: Option<crate::model::EventOrigin<'_>>,
        parser_checked: bool,
    ) -> Result<()> {
        self.parser_checked &= parser_checked;
        self.structure.push(event, names)?;
        if matches!(event, XmlEvent::EntityReference(_)) {
            return Err(Error::unsupported_feature(Position::START)
                .with_context("document event construction requires expanded entity values"));
        }
        self.builder.push(event, names, Some(&self.structure))?;
        self.builder.retain_origin(event, origin);
        Ok(())
    }

    pub(super) fn finish(self) -> Result<DocumentFinish<B::Document>> {
        if let Some(error) = self.failure {
            return Err(error);
        }
        self.structure.finish()?;
        self.builder.finish(self.parser_checked)
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    use super::*;
    use crate::dom::ParserItem;
    use crate::dom::document_sink::DocumentSink;
    use crate::model::{EventKind, EventOrigin, XmlEvent as PublicEvent, XmlName};
    use crate::stream::adapters::EventReader as _;
    use crate::{ExpandedName, QName, XmlText};
    #[cfg(feature = "xinclude")]
    use alloc::format;
    use alloc::vec;

    #[test]
    fn unexpanded_entities_report_the_required_input_form() {
        let mut engine =
            EventParseEngine::<DocumentSink>::new(&DocumentOptions::default()).expect("engine");
        let mut names = Interner::new();
        let root = names.intern("root");
        for event in [
            XmlEvent::StartDocument { declaration: None },
            XmlEvent::StartElement {
                name: QName::local(root),
                expanded: ExpandedName::new(None, root),
                attributes: vec![],
                namespaces: vec![],
                empty: false,
            },
        ] {
            engine
                .push_raw(&event, &names, None, false)
                .expect("document prefix");
        }
        let error = engine
            .push_raw(
                &XmlEvent::EntityReference(XmlText::Borrowed("entity")),
                &names,
                None,
                false,
            )
            .expect_err("entity expansion is required");
        assert_eq!(
            error.context(),
            Some("document event construction requires expanded entity values")
        );
    }

    #[test]
    fn explicit_event_origins_override_embedded_origins() {
        let options = DocumentOptions::default();
        #[cfg(feature = "xinclude")]
        let options = options.with_xinclude(crate::dom::XIncludeOptions::default());
        let mut engine = EventParseEngine::<DocumentSink>::new(&options).expect("engine");
        let mut names = None;
        for event in [
            PublicEvent::new(EventKind::StartDocument { declaration: None }),
            PublicEvent::start_element(XmlName::new("root")),
            PublicEvent::end_element(XmlName::new("root")),
            PublicEvent::new(EventKind::EndDocument),
        ] {
            let event = event.with_origin(Some(EventOrigin::new("https://embedded.test/")));
            engine
                .push_with_origin(
                    &event,
                    &mut names,
                    Some(EventOrigin::new("https://override.test/")),
                )
                .expect("event");
        }
        let mut finish = engine.finish().expect("finished events");
        #[cfg(feature = "xinclude")]
        assert!({
            let debug = format!("{finish:?}");
            let expansion = debug
                .split("EventExpansion { ")
                .nth(1)
                .expect("inclusion event engine");
            let fields = expansion.split('}').next().expect("engine fields");
            fields.contains("depth: ") && fields.contains(", pending: false")
        });
        let document = match finish
            .next_item()
            .expect("document result")
            .expect("successful completion")
        {
            ParserItem::Complete(document) => Some(document),
            _ => None,
        }
        .expect("no inclusion was requested");
        let mut reader = document.events();
        let mut found = false;
        while let Some(event) = reader.next_event() {
            let event = event.expect("stored event");
            if matches!(event.kind(), EventKind::StartElement { .. }) {
                found = true;
                assert_eq!(
                    event.event_origin().map(|origin| origin.base_uri()),
                    Some("https://override.test/")
                );
            }
        }
        assert!(found);
    }

    #[cfg(feature = "xinclude")]
    #[test]
    #[expect(clippy::panic, reason = "test assertion on enum variant")]
    fn start_document_reader_options_restrict_xinclude_parsing() {
        use crate::dom::XIncludeOptions;
        use crate::stream::ReaderOptions;
        use crate::stream::adapters::StringEventReader;

        let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
        let mut engine = EventParseEngine::<DocumentSink>::new(&options).expect("engine");
        let mut names = None;
        let mut reader = StringEventReader::from_str_with_options(
            "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='deep.xml'/></r>",
            &ReaderOptions::default().with_max_depth(2),
        );
        while let Some(event) = reader.next_event() {
            engine
                .push_with_origin(&event.expect("host event"), &mut names, None)
                .expect("push host event");
        }
        let mut finish = engine.finish().expect("finished events");
        let request = match finish
            .next_item()
            .expect("include item")
            .expect("valid request")
        {
            ParserItem::Include(request) => request,
            other => panic!("expected include request, got {other:?}"),
        };
        let error = request
            .provide_xml("<a><b><c/></b></a>")
            .expect_err("depth 3 must exceed inherited max_depth(2)");
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
    }
}
