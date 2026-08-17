//! Storage filtering shared by the mutable and packed builders.

use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::DocumentFilter;
use crate::model::Declaration;
use crate::sink::{Sink, SinkAttr, SinkNs};

#[derive(Debug)]
pub(super) struct FilteredSink<S> {
    inner: S,
    filter: DocumentFilter,
    unfiltered: bool,
    preserve: Vec<bool>,
    pending: String,
    text_started: bool,
}

impl<S> FilteredSink<S> {
    pub(crate) fn new(inner: S, filter: DocumentFilter) -> Self {
        Self {
            inner,
            filter,
            unfiltered: filter == DocumentFilter::NONE,
            preserve: Vec::new(),
            pending: String::new(),
            text_started: false,
        }
    }

    pub(crate) fn into_inner(self) -> S {
        self.inner
    }

    pub(super) fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }
}

impl<S: Sink> FilteredSink<S> {
    fn end_text(&mut self) {
        self.pending.clear();
        self.text_started = false;
    }
}

impl<S: super::tree_builder::TreeBuilder> FilteredSink<S> {
    #[expect(
        clippy::inline_always,
        reason = "select direct event dispatch inside the loading loop"
    )]
    #[inline(always)]
    pub(super) fn push_event(
        &mut self,
        event: &crate::XmlEvent<'_>,
        names: &crate::Interner,
    ) -> Result<(), S::Error> {
        if S::DIRECT_EVENTS && self.unfiltered {
            self.inner.push_event(event, names)
        } else {
            crate::sink::forward_event(event, names, self)
        }
    }
}

impl<S: Sink> Sink for FilteredSink<S> {
    type Error = S::Error;

    fn event_origin(&mut self, origin: crate::model::EventOrigin<'_>, kind: crate::NodeKind) {
        if kind != crate::NodeKind::ProcessingInstruction || !self.filter.processing_instructions {
            self.inner.event_origin(origin, kind);
        }
    }

    fn start_document(&mut self, declaration: Option<&Declaration>) -> Result<(), S::Error> {
        self.inner.start_document(if self.filter.declaration {
            None
        } else {
            declaration
        })
    }

    fn doctype(
        &mut self,
        name: &str,
        public_id: Option<&str>,
        system_id: Option<&str>,
    ) -> Result<(), S::Error> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="In a well-formed event stream a doctype occurs only before the root. The root start clears this pending whitespace before any retained character data can use it.")]
        self.end_text();
        if self.filter.doctype {
            Ok(())
        } else {
            self.inner.doctype(name, public_id, system_id)
        }
    }

    fn start_element(
        &mut self,
        prefix: Option<&str>,
        local: &str,
        attributes: &[SinkAttr<'_>],
        namespaces: &[SinkNs<'_>],
    ) -> Result<(), S::Error> {
        self.end_text();
        if self.filter.whitespace_only_text {
            let inherited = self.preserve.last().copied().unwrap_or(false);
            let preserve = attributes
                .iter()
                .find(|a| a.prefix == Some("xml") && a.local == "space")
                .map_or(inherited, |a| match a.value {
                    "preserve" => true,
                    "default" => false,
                    _ => inherited,
                });
            #[cfg(all(test, feature = "std"))]
            super::campaign_work::record(super::campaign_work::Work::FilterScopePush);
            self.preserve.push(preserve);
        }
        self.inner
            .start_element(prefix, local, attributes, namespaces)
    }

    fn end_element(&mut self, prefix: Option<&str>, local: &str) -> Result<(), S::Error> {
        self.end_text();
        self.preserve.pop();
        self.inner.end_element(prefix, local)
    }

    fn text(&mut self, text: &str) -> Result<(), S::Error> {
        if !self.filter.whitespace_only_text || self.preserve.last().copied().unwrap_or(false) {
            return self.inner.text(text);
        }
        if self.text_started {
            return self.inner.text(text);
        }
        if text
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.pending.push_str(text);
            return Ok(());
        }
        if !self.pending.is_empty() {
            self.inner.text(&self.pending)?;
            self.pending.clear();
        }
        self.text_started = true;
        self.inner.text(text)
    }

    fn cdata(&mut self, text: &str) -> Result<(), S::Error> {
        if self.filter.whitespace_only_text {
            self.text(text)
        } else {
            self.inner.cdata(text)
        }
    }

    fn comment(&mut self, text: &str) -> Result<(), S::Error> {
        if self.filter.comments {
            Ok(())
        } else {
            self.end_text();
            self.inner.comment(text)
        }
    }

    fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), S::Error> {
        if self.filter.processing_instructions {
            Ok(())
        } else {
            self.end_text();
            self.inner.processing_instruction(target, data)
        }
    }

    fn end_document(&mut self) -> Result<(), S::Error> {
        // #[gamma::skip(stmt.delete_call, tag="equivalent", reason="No text event follows EndDocument in an admitted stream; clearing the private pending-text staging has no further consumer.")]
        self.end_text();
        self.inner.end_document()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::tree_builder::TreeBuilder;
    use alloc::format;
    use alloc::string::ToString;
    use alloc::vec;

    #[derive(Debug, Default)]
    struct Recording<const DIRECT: bool> {
        calls: Vec<(&'static str, Option<String>, String)>,
        origins: Vec<crate::NodeKind>,
        direct: usize,
    }

    impl<const DIRECT: bool> Recording<DIRECT> {
        fn record(&mut self, kind: &'static str, prefix: Option<&str>, value: &str) {
            self.calls
                .push((kind, prefix.map(ToString::to_string), value.to_string()));
        }
    }

    impl<const DIRECT: bool> Sink for Recording<DIRECT> {
        type Error = crate::Error;
        fn event_origin(&mut self, _origin: crate::model::EventOrigin<'_>, kind: crate::NodeKind) {
            self.origins.push(kind);
        }
        fn start_document(&mut self, _declaration: Option<&Declaration>) -> crate::Result<()> {
            self.record("start-document", None, "");
            Ok(())
        }
        fn doctype(
            &mut self,
            name: &str,
            _public_id: Option<&str>,
            _system_id: Option<&str>,
        ) -> crate::Result<()> {
            self.record("doctype", None, name);
            Ok(())
        }
        fn start_element(
            &mut self,
            prefix: Option<&str>,
            local: &str,
            _attributes: &[SinkAttr<'_>],
            _namespaces: &[SinkNs<'_>],
        ) -> crate::Result<()> {
            self.record("start", prefix, local);
            Ok(())
        }
        fn end_element(&mut self, prefix: Option<&str>, local: &str) -> crate::Result<()> {
            self.record("end", prefix, local);
            Ok(())
        }
        fn text(&mut self, text: &str) -> crate::Result<()> {
            self.record("text", None, text);
            Ok(())
        }
        fn cdata(&mut self, text: &str) -> crate::Result<()> {
            self.record("cdata", None, text);
            Ok(())
        }
        fn comment(&mut self, text: &str) -> crate::Result<()> {
            self.record("comment", None, text);
            Ok(())
        }
        fn processing_instruction(&mut self, target: &str, data: &str) -> crate::Result<()> {
            self.record("pi", Some(target), data);
            Ok(())
        }
        fn end_document(&mut self) -> crate::Result<()> {
            self.record("end-document", None, "");
            Ok(())
        }
    }

    impl<const DIRECT: bool> TreeBuilder for Recording<DIRECT> {
        type Document = Self;
        const DIRECT_EVENTS: bool = DIRECT;
        fn new() -> crate::Result<Self> {
            Ok(Self::default())
        }
        fn push_event(
            &mut self,
            event: &crate::XmlEvent<'_>,
            names: &crate::Interner,
        ) -> crate::Result<()> {
            if !DIRECT {
                return Err(crate::Error::unsupported_feature(crate::Position::START)
                    .with_context("direct event dispatch is unavailable"));
            }
            self.direct += 1;
            crate::sink::forward_event(event, names, self)
        }
        fn absorb_metadata(
            &mut self,
            _metadata: crate::dom::dtd_metadata::DtdMetadata<'_>,
        ) -> crate::Result<()> {
            Ok(())
        }
        fn set_base_uri(&mut self, _uri: Option<String>) {}
        fn finish_tree(self, _parser_checked: bool) -> Self::Document {
            self
        }
    }

    #[test]
    fn unfiltered_sink_preserves_document_markup_whitespace_cdata_and_qualified_end_names() {
        let mut sink = FilteredSink::new(Recording::<false>::default(), DocumentFilter::NONE);
        sink.start_document(None).expect("start");
        sink.doctype("p:r", None, None).expect("doctype");
        sink.start_element(Some("p"), "r", &[], &[])
            .expect("element");
        sink.text(" ").expect("unfiltered whitespace");
        sink.cdata("content").expect("CDATA");
        sink.end_element(Some("p"), "r").expect("end element");
        sink.end_document().expect("end document");
        assert_eq!(
            sink.into_inner().calls,
            [
                ("start-document", None, String::new()),
                ("doctype", None, "p:r".to_string()),
                ("start", Some("p".to_string()), "r".to_string()),
                ("text", None, " ".to_string()),
                ("cdata", None, "content".to_string()),
                ("end", Some("p".to_string()), "r".to_string()),
                ("end-document", None, String::new()),
            ]
        );
    }

    #[test]
    fn whitespace_preservation_requires_both_xml_prefix_and_space_local_name() {
        for (prefix, local, preserve) in [
            (None, "space", false),
            (Some("xml"), "lang", false),
            (Some("xml"), "space", true),
        ] {
            let mut sink = FilteredSink::new(
                Recording::<false>::default(),
                DocumentFilter::NONE.with_strip_whitespace_only_text(true),
            );
            let attributes = [SinkAttr {
                prefix,
                local,
                value: "preserve",
            }];
            sink.start_element(None, "r", &attributes, &[])
                .expect("element");
            sink.text(" ").expect("whitespace");
            sink.end_element(None, "r").expect("end element");
            assert_eq!(
                sink.inner
                    .calls
                    .iter()
                    .any(|(kind, _, text)| *kind == "text" && text == " "),
                preserve
            );
        }
    }

    #[test]
    fn pending_whitespace_is_published_once_or_discarded_at_real_markup_boundaries() {
        for boundary in ["text", "element", "pi"] {
            let mut sink = FilteredSink::new(
                Recording::<false>::default(),
                DocumentFilter::NONE.with_strip_whitespace_only_text(true),
            );
            sink.start_element(None, "r", &[], &[]).expect("element");
            if boundary == "element" {
                sink.start_element(None, "child", &[], &[]).expect("child");
            }
            sink.text(" ").expect("pending whitespace");
            match boundary {
                "element" => sink.end_element(None, "child").expect("child end"),
                "pi" => sink.processing_instruction("target", "data").expect("PI"),
                _ => {}
            }
            sink.text("value").expect("non-whitespace");
            let text: Vec<_> = sink
                .inner
                .calls
                .iter()
                .filter(|(kind, _, _)| *kind == "text")
                .map(|(_, _, value)| value.as_str())
                .collect();
            assert_eq!(
                text,
                if boundary == "text" {
                    vec![" ", "value"]
                } else {
                    vec!["value"]
                }
            );
            assert!(format!("{sink:?}").contains("pending: \"\""));
        }
        let mut sink = FilteredSink::new(
            Recording::<false>::default(),
            DocumentFilter::NONE.with_strip_whitespace_only_text(true),
        );
        sink.start_element(None, "r", &[], &[]).expect("element");
        sink.text("value").expect("first non-whitespace");
        assert_eq!(
            sink.inner
                .calls
                .iter()
                .filter(|(kind, _, _)| *kind == "text")
                .count(),
            1
        );
    }

    #[test]
    fn removed_processing_instructions_do_not_forward_their_origins_to_visible_nodes() {
        let mut sink = FilteredSink::new(
            Recording::<false>::default(),
            DocumentFilter::NONE.with_strip_processing_instructions(true),
        );
        sink.event_origin(
            crate::model::EventOrigin::new("urn:removed"),
            crate::NodeKind::ProcessingInstruction,
        );
        sink.processing_instruction("removed", "data")
            .expect("filtered PI");
        sink.event_origin(
            crate::model::EventOrigin::new("urn:kept"),
            crate::NodeKind::Text,
        );
        sink.text("kept").expect("text");
        assert_eq!(sink.into_inner().origins, [crate::NodeKind::Text]);
    }

    #[test]
    fn direct_dispatch_honors_each_builders_capability_instead_of_bypassing_callbacks() {
        let event = crate::XmlEvent::Text(crate::XmlText::from("text"));
        let names = crate::Interner::new();
        let mut direct = FilteredSink::new(Recording::<true>::default(), DocumentFilter::NONE);
        direct.push_event(&event, &names).expect("direct builder");
        assert_eq!(direct.inner.direct, 1);
        let mut callbacks = FilteredSink::new(Recording::<false>::default(), DocumentFilter::NONE);
        callbacks
            .push_event(&event, &names)
            .expect("callback-only builder");
        assert_eq!(callbacks.inner.calls, [("text", None, "text".to_string())]);
        assert_eq!(callbacks.inner.direct, 0);
    }

    #[cfg(feature = "std")]
    #[test]
    fn disabled_whitespace_filter_does_not_build_a_preservation_scope() {
        let mut sink = FilteredSink::new(Recording::<false>::default(), DocumentFilter::NONE);
        let ((), work) = crate::dom::campaign_work::observe(|| {
            sink.start_element(
                None,
                "r",
                &[SinkAttr {
                    prefix: Some("xml"),
                    local: "space",
                    value: "preserve",
                }],
                &[],
            )
            .expect("element");
            sink.text(" ").expect("unfiltered text");
        });
        assert!(!work.contains_key(&crate::dom::campaign_work::Work::FilterScopePush));
        assert!(
            sink.inner
                .calls
                .iter()
                .any(|(kind, _, text)| *kind == "text" && text == " ")
        );
    }
}
