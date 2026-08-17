use alloc::boxed::Box;

use crate::stream::{ByteReader, ReaderItem, ReaderItems};
use crate::{Error, Result};

use super::dtd_metadata::DtdMetadata;
use super::load_builder::LoadBuilder;
use super::tree_builder::TreeBuilder;
use super::{DocumentFinish, DocumentOptions, ParserItem};
#[cfg(feature = "xinclude")]
use alloc::string::String;

#[derive(Debug)]
struct BuildState<B> {
    builder: Option<LoadBuilder<B>>,
    failure: Option<Error>,
}

#[derive(Debug)]
enum State<'a, B> {
    Borrowed(&'a mut BuildState<B>),
    Owned(Box<BuildState<B>>),
}

impl<B> State<'_, B> {
    fn get(&self) -> &BuildState<B> {
        match self {
            Self::Borrowed(state) => state,
            Self::Owned(state) => state,
        }
    }

    fn get_mut(&mut self) -> &mut BuildState<B> {
        match self {
            Self::Borrowed(state) => state,
            Self::Owned(state) => state,
        }
    }
}

#[derive(Debug)]
pub(super) struct ByteParseEngine<B> {
    reader: ByteReader,
    state: BuildState<B>,
}

impl<B: TreeBuilder> ByteParseEngine<B>
where
    B::Error: Into<Error>,
{
    pub(super) fn new(reader: ByteReader, options: &DocumentOptions) -> Result<Self> {
        Ok(Self {
            reader,
            state: BuildState {
                builder: Some(LoadBuilder::new(options)?),
                failure: None,
            },
        })
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        self.state
            .failure
            .as_ref()
            .or_else(|| self.reader.failure())
    }

    pub(super) fn push<I: AsRef<[u8]>>(&mut self, input: I) -> Result<Operation<'_, I, B>> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        Ok(Operation {
            reader: self.reader.push(input)?,
            state: State::Borrowed(&mut self.state),
            done: false,
            finalizing: false,
            completion: None,
            #[cfg(feature = "xinclude")]
            base_uri:
                // #[gamma::skip(option.none_to_some, tag = "equivalent", reason = "Dec13 f424b038a47e: A nonfinalizing push neither accepts a source URI nor consumes base_uri; only the separately constructed finish operation uses it.")]
                None,
            started:
                // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "A nonfinalizing push rejects set_base_uri regardless of started and next_item immediately sets started.")]
                false,
        })
    }

    pub(super) fn finish(self) -> Result<Operation<'static, [u8; 0], B>> {
        if let Some(error) = self.failure() {
            return Err(error.clone());
        }
        Ok(Operation {
            reader: self.reader.finish()?,
            state: State::Owned(Box::new(self.state)),
            done: false,
            finalizing: true,
            completion: None,
            #[cfg(feature = "xinclude")]
            base_uri: None,
            started: false,
        })
    }
}

#[derive(Debug)]
pub(super) struct Operation<'a, I, B: TreeBuilder> {
    reader: ReaderItems<'a, I>,
    state: State<'a, B>,
    done: bool,
    finalizing: bool,
    completion: Option<DocumentFinish<B::Document>>,
    #[cfg(feature = "xinclude")]
    base_uri: Option<String>,
    started: bool,
}

impl<I: AsRef<[u8]>, B: TreeBuilder> Operation<'_, I, B>
where
    B::Error: Into<Error>,
{
    #[cfg(feature = "xinclude")]
    pub(super) fn set_base_uri(&mut self, uri: impl Into<String>) -> Result<()> {
        if !self.finalizing || self.started {
            return Err(Error::xinclude(crate::Position::START)
                .with_context("set the source URI before advancing finalization"));
        }
        if !matches!(self.state.get().builder, Some(LoadBuilder::Include { .. })) {
            return Err(Error::xinclude(crate::Position::START)
                .with_context("XInclude loading is disabled"));
        }
        self.base_uri = Some(uri.into());
        Ok(())
    }

    pub(super) fn failure(&self) -> Option<&Error> {
        self.state
            .get()
            .failure
            .as_ref()
            .or_else(|| self.completion.as_ref().and_then(DocumentFinish::failure))
            .or_else(|| self.reader.failure())
    }

    pub(super) fn next_item(&mut self) -> Option<Result<ParserItem<'_, B::Document>>> {
        if self.done {
            return None;
        }
        self.started = true;
        if self.completion.is_some() {
            return self.next_completion();
        }
        let (public_id, system_id) = loop {
            match self.reader.next_item() {
                Some(Ok(ReaderItem::Event(event))) => {
                    let origin = event.event_origin();
                    let (event, names) =
                        event.lending_raw_parts().expect("native byte-reader event");
                    let builder = self
                        .state
                        .get_mut()
                        .builder
                        .as_mut()
                        .expect("an unfinished operation retains its builder");
                    if let Err(error) = builder.push(event, names, None) {
                        self.state.get_mut().failure = Some(error.clone());
                        self.done = true;
                        return Some(Err(error));
                    }
                    builder.retain_origin(event, origin);
                }
                Some(Ok(ReaderItem::Resource(request))) => break request.detach(),
                Some(Err(error)) => {
                    self.done = true;
                    return Some(Err(error));
                }
                None => {
                    if !self.finalizing {
                        // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "An exhausted nonfinalizing reader keeps returning None without touching the builder.")]
                        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "A nonfinalizing operation retains the same exhausted immutable input on every subsequent call. next_event returns None again without accessing or finalizing the builder.")]
                        self.done = true;
                        return None;
                    }
                    let builder = self
                        .state
                        .get_mut()
                        .builder
                        .take()
                        .expect("finalization owns its builder");
                    #[cfg(feature = "xinclude")]
                    let base_uri = self.base_uri.take();
                    #[cfg(not(feature = "xinclude"))]
                    let base_uri = None;
                    let parser = self.reader.parser();
                    let completion = builder.finish_with_metadata(
                        Some(DtdMetadata::from_parser(parser)),
                        base_uri,
                        parser.emits_writer_safe_events(),
                    );
                    match completion {
                        Ok(completion) => {
                            self.completion = Some(completion);
                            return self.next_completion();
                        }
                        Err(error) => {
                            self.done = true;
                            self.state.get_mut().failure = Some(error.clone());
                            return Some(Err(error));
                        }
                    }
                }
            }
        };
        Some(Ok(ParserItem::Resource(
            self.reader.bind_resource(public_id, system_id),
        )))
    }

    // #[gamma::skip(stmt.delete_assign, literal.bool_flip, option.some_to_none, match_arm.never_matches, tag = "equivalent", reason = "DocumentFinish retains terminal completion and failures itself; subsequent calls and failure() still consult that same completion before the exhausted reader.")]
    fn next_completion(&mut self) -> Option<Result<ParserItem<'static, B::Document>>> {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Both callers either test completion.is_some or have just installed Some(completion), so as_mut cannot return None.")]
        let item = self.completion.as_mut()?.next_item();
        match &item {
            Some(Err(error)) => {
                self.state.get_mut().failure = Some(error.clone());
                self.done = true;
            }
            Some(Ok(ParserItem::Complete(_))) | None => self.done = true,
            _ => {}
        }
        item
    }
}

#[cfg(all(test, feature = "readwrite-dom"))]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::ByteParseEngine;
    use crate::dom::DocumentOptions;
    use crate::dom::dtd_metadata::DtdMetadata;
    use crate::dom::tree_builder::TreeBuilder;
    use crate::sink::{Sink, SinkAttr, SinkNs};
    use crate::stream::ByteReader;
    use crate::{Declaration, Error, Position, Result};
    use alloc::string::String;

    #[derive(Debug)]
    struct RejectMetadata;

    impl Sink for RejectMetadata {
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

    impl TreeBuilder for RejectMetadata {
        type Document = ();
        fn new() -> Result<Self> {
            Ok(Self)
        }
        fn absorb_metadata(&mut self, _: DtdMetadata<'_>) -> Result<()> {
            Err(Error::capacity_exceeded(Position::START).with_context("test metadata capacity"))
        }
        fn set_base_uri(&mut self, _: Option<String>) {}
        fn finish_tree(self, _: bool) {}
    }

    #[test]
    fn a_metadata_failure_while_finishing_ends_the_operation() {
        let mut engine =
            ByteParseEngine::<RejectMetadata>::new(ByteReader::new(), &DocumentOptions::default())
                .unwrap();
        assert!(engine.push("<r/>").unwrap().next_item().is_none());
        let mut operation = engine.finish().unwrap();
        let error = operation.next_item().unwrap().unwrap_err();
        assert_eq!(error.context(), Some("test metadata capacity"));
        assert_eq!(operation.failure(), Some(&error));
        assert!(operation.next_item().is_none());
    }

    #[test]
    fn incomplete_reader_finish_is_terminal_without_finishing_the_builder() {
        let mut engine = ByteParseEngine::<crate::dom::DocumentSink>::new(
            ByteReader::new(),
            &DocumentOptions::default(),
        )
        .unwrap();
        assert!(engine.push("<r>").unwrap().next_item().is_none());
        let mut operation = engine.finish().unwrap();
        let error = operation.next_item().unwrap().unwrap_err();
        assert_eq!(operation.failure(), Some(&error));
        assert!(operation.next_item().is_none());
        assert!(operation.next_item().is_none());
    }

    #[cfg(feature = "xinclude")]
    #[test]
    #[expect(
        clippy::panic,
        reason = "assert the parser fixture completes rather than requesting a resource"
    )]
    fn byte_finalization_without_a_source_retains_absent_uri_metadata() {
        for options in [
            DocumentOptions::default(),
            DocumentOptions::default().with_xinclude(crate::dom::XIncludeOptions::new()),
        ] {
            let mut engine =
                ByteParseEngine::<crate::dom::DocumentSink>::new(ByteReader::new(), &options)
                    .unwrap();
            assert!(engine.push("<r/>").unwrap().next_item().is_none());
            let mut completion = engine.finish().unwrap();
            let super::ParserItem::Complete(document) = completion.next_item().unwrap().unwrap()
            else {
                panic!("complete document")
            };
            assert_eq!(document.base_uri(), None);
            assert!(completion.next_item().is_none());
        }
    }
}
