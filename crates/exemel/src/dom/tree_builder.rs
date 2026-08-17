use crate::sink::Sink;

use super::document_sink::SimpleRawCapacityHints;
use super::dtd_metadata::DtdMetadata;
#[cfg(feature = "readwrite-dom")]
use super::dtd_metadata::IdDeclarations;
#[cfg(feature = "readwrite-dom")]
use super::{Document, DocumentSink};
use alloc::string::String;

pub(super) trait TreeBuilder: Sink + Send + Sized + 'static {
    type Document;
    const DIRECT_EVENTS: bool = false;

    fn new() -> crate::Result<Self>;
    fn reserve_hints(&mut self, _hints: SimpleRawCapacityHints) {}
    fn push_event(
        &mut self,
        event: &crate::XmlEvent<'_>,
        names: &crate::Interner,
    ) -> Result<(), Self::Error> {
        crate::sink::forward_event(event, names, self)
    }
    fn absorb_metadata(&mut self, metadata: DtdMetadata<'_>) -> crate::Result<()>;
    fn set_base_uri(&mut self, uri: Option<String>);
    /// Finish the tree. `parser_checked` reports that the crate's parser checked every event.
    fn finish_tree(self, parser_checked: bool) -> Self::Document;
}

#[cfg(feature = "readwrite-dom")]
impl TreeBuilder for DocumentSink {
    type Document = Document;
    const DIRECT_EVENTS: bool = true;

    fn reserve_hints(&mut self, hints: SimpleRawCapacityHints) {
        self.reserve_hints(hints);
    }

    #[expect(
        clippy::inline_always,
        reason = "specialize mutable document loading without an out-of-line call per event"
    )]
    #[inline(always)]
    fn push_event(
        &mut self,
        event: &crate::XmlEvent<'_>,
        names: &crate::Interner,
    ) -> Result<(), Self::Error> {
        self.imported_event(event, names)
    }

    fn set_base_uri(&mut self, uri: Option<String>) {
        self.doc.base_uri = uri;
    }

    fn new() -> crate::Result<Self> {
        Ok(Self::new()?)
    }

    fn absorb_metadata(&mut self, metadata: DtdMetadata<'_>) -> crate::Result<()> {
        match metadata.declared_ids {
            IdDeclarations::Native(declarations, names) => {
                self.doc.absorb_declared_id_atoms(declarations, names)?;
            }
            IdDeclarations::Borrowed(declarations) => {
                self.doc.absorb_declared_id_names(&declarations)?;
            }
        }
        self.doc
            .absorb_unparsed_entity_pairs(metadata.unparsed_entities);
        Ok(())
    }

    fn finish_tree(self, parser_checked: bool) -> Document {
        let mut doc = self.into_document();
        doc.finalize_parse(parser_checked);
        doc
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

    use super::TreeBuilder;
    use crate::dom::DocumentOptions;
    use crate::dom::byte_parse_engine::ByteParseEngine;
    use crate::dom::dtd_metadata::DtdMetadata;
    use crate::dom::event_parse_engine::EventParseEngine;
    use crate::dom::filtered_sink::FilteredSink;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::{Declaration, Error, ErrorCategory, Position, Result, XmlEvent};
    use crate::{stream::ByteReader, stream::adapters::StringEventReader};
    use alloc::string::String;

    #[derive(Debug, Default)]
    struct RejectText;

    impl Sink for RejectText {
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
            Ok(())
        }
        fn end_element(&mut self, _: Option<&str>, _: &str) -> Result<()> {
            Ok(())
        }
        fn text(&mut self, _: &str) -> Result<()> {
            Err(Error::capacity_exceeded(Position::START).with_context("test tree capacity"))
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

    impl TreeBuilder for RejectText {
        type Document = ();
        fn set_base_uri(&mut self, _: Option<String>) {}
        fn new() -> Result<Self> {
            Ok(Self)
        }
        fn absorb_metadata(&mut self, _: DtdMetadata<'_>) -> Result<()> {
            Ok(())
        }
        fn finish_tree(self, _: bool) {
            panic!("a failed builder must not produce a document");
        }
    }

    #[test]
    fn filtered_builder_replays_pending_whitespace_once_before_retained_text() {
        let mut filtered = FilteredSink::new(
            crate::dom::DocumentSink::new().unwrap(),
            crate::dom::DocumentFilter::new().with_strip_whitespace_only_text(true),
        );
        filtered.start_document(None).unwrap();
        filtered.start_element(None, "r", &[], &[]).unwrap();
        filtered.text(" \t").unwrap();
        filtered.text("value").unwrap();
        filtered.text(" \n").unwrap();
        filtered.end_element(None, "r").unwrap();
        filtered.end_document().unwrap();
        let document = filtered.into_inner().into_document();
        assert_eq!(document.to_xml_string().unwrap(), "<r> \tvalue \n</r>");
    }

    #[test]
    fn builder_capacity_errors_survive_both_session_finalizers() {
        let xml = "<r>value</r>";
        let mut filtered = FilteredSink::new(
            RejectText,
            crate::dom::DocumentFilter::new().with_strip_whitespace_only_text(true),
        );
        filtered.text(" \n").unwrap();
        assert_eq!(
            filtered.text("value").unwrap_err().context(),
            Some("test tree capacity")
        );
        let mut direct = RejectText;
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_raw_event() {
            let event = event.unwrap();
            let result = direct.push_event(&event, reader.interner());
            if matches!(event, XmlEvent::Text(_)) {
                assert_eq!(result.unwrap_err().context(), Some("test tree capacity"));
                break;
            }
            result.unwrap();
        }
        let mut bytes =
            ByteParseEngine::<RejectText>::new(ByteReader::new(), &DocumentOptions::default())
                .unwrap();
        let error = {
            let mut operation = bytes.push(xml).unwrap();
            let error = operation.next_item().unwrap().unwrap_err();
            assert!(operation.next_item().is_none());
            error
        };
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        assert_eq!(bytes.failure(), Some(&error));
        assert_eq!(bytes.push(b"").unwrap_err(), error);
        assert_eq!(bytes.finish().unwrap_err(), error);

        let mut events = EventParseEngine::<RejectText>::new(&DocumentOptions::default()).unwrap();
        let mut names = None;
        let mut reader = StringEventReader::from_str(xml);
        while let Some(event) = reader.next_event() {
            if let Err(actual) = events.push_with_origin(&event.unwrap(), &mut names, None) {
                assert_eq!(actual, error);
                break;
            }
        }
        assert_eq!(events.failure(), Some(&error));
        let end = crate::model::XmlEvent::new(crate::model::EventKind::EndDocument);
        assert_eq!(
            events.push_with_origin(&end, &mut names, None).unwrap_err(),
            error
        );
        assert_eq!(events.finish().unwrap_err(), error);
    }

    #[test]
    fn a_builder_failure_fuses_before_a_second_rejected_text_event() {
        let mut engine =
            ByteParseEngine::<RejectText>::new(ByteReader::new(), &DocumentOptions::default())
                .unwrap();
        let mut operation = engine.push("<r>first<a/>second</r>").unwrap();
        let error = operation.next_item().unwrap().unwrap_err();
        assert_eq!(error.context(), Some("test tree capacity"));
        assert_eq!(operation.failure(), Some(&error));
        assert!(operation.next_item().is_none());
        assert!(operation.next_item().is_none());
    }
}
