use bytesbuf::BytesView;

use super::OutputEncoding;
use super::emit::{
    ChunkBuffer, CompactMode, CompactOptions, ConfiguredMode, EmissionMode, Emitter, OutputOptions,
};
use super::event_structure::EventStructure;
#[cfg(feature = "std")]
use super::scoped_element::ScopedElement;
#[cfg(feature = "std")]
use crate::model::{Attributes, Namespaces, XmlName};
#[cfg(feature = "std")]
use crate::sink::Sink;
use crate::sink::forward_event;
use crate::{Error, Interner, Position, Result, XmlEvent};
#[cfg(feature = "std")]
use core::ptr;

#[derive(Debug)]
pub(crate) struct EventWriterCore<'m, M: EmissionMode> {
    pub(super) writer: Emitter<ChunkBuffer<'m>, M>,
    structure: EventStructure,
    pub(super) active: bool,
    ended: bool,
    failure: Option<Error>,
    scoped: usize,
}

impl<'m> EventWriterCore<'m, ConfiguredMode> {
    pub(crate) fn configured(
        options: super::WriterOptions,
        memory: &'m (dyn bytesbuf::mem::Memory + Sync),
    ) -> Self {
        let output = ChunkBuffer::new(memory, options.output_chunk_size());
        let fragments = options.fragments();
        Self::new(Emitter::with_output(options, output), fragments)
    }
}

impl<'m> EventWriterCore<'m, CompactMode> {
    pub(crate) fn compact(
        options: CompactOptions,
        fragments: bool,
        memory: &'m (dyn bytesbuf::mem::Memory + Sync),
    ) -> Self {
        let output = ChunkBuffer::new(memory, options.output_chunk_size());
        Self::new(Emitter::with_output(options, output), fragments)
    }
}

impl<'m, M: EmissionMode> EventWriterCore<'m, M> {
    pub(crate) fn new(writer: Emitter<ChunkBuffer<'m>, M>, fragments: bool) -> Self {
        Self {
            writer,
            structure: if fragments {
                EventStructure::fragments()
            } else {
                EventStructure::document()
            },
            active: false,
            ended: false,
            failure: None,
            scoped: 0,
        }
    }

    pub(crate) fn failure(&self) -> Option<&Error> {
        self.failure.as_ref()
    }

    pub(crate) fn encoding(&self) -> OutputEncoding {
        self.writer.encoding()
    }

    pub(crate) fn flush(&mut self) -> Result<Option<BytesView>> {
        self.check_ready()?;
        self.writer.close_start_tag();
        Ok(self.writer.take_chunk())
    }

    pub(crate) fn finish(mut self) -> Result<Option<BytesView>> {
        self.check_complete()?;
        Ok(self.writer.take_chunk())
    }

    pub(crate) fn check_complete(&mut self) -> Result<()> {
        self.check_ready()?;
        if self.scoped != 0 {
            return Err(self.record_failure(Error::unexpected_eof(Position::START)));
        }
        self.structure
            .finish()
            .map_err(|error| self.record_failure(error))
    }

    // Complete encoding before exposing chunks, so I/O retries never retain input borrows.
    pub(crate) fn emit_event(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        let result = (|| {
            if matches!(event, XmlEvent::EntityReference(_)) {
                return Err(Error::unsupported_feature(Position::START)
                    .with_context("event writing requires expanded entity values"));
            }
            self.structure.push(event, names)?;
            forward_event(event, names, &mut self.writer)?;
            self.ended = matches!(event, XmlEvent::EndDocument);
            Ok(())
        })();
        result.map_err(|error| self.record_failure(error))
    }

    #[cfg(feature = "std")]
    pub(crate) fn push_buffered(&mut self, event: &XmlEvent<'_>, names: &Interner) -> Result<()> {
        self.check_input()?;
        self.emit_event(event, names)
    }

    pub(super) fn emit_public_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
    ) -> Result<()> {
        if let Some((event, names)) = event.lending_raw_parts() {
            return self.emit_event(event, names);
        }
        let kind = event
            .public_kind()
            .expect("an event without native parts has a public descriptor");
        let structure = &mut self.structure;
        let ended = &mut self.ended;
        let result = super::public_input::forward(kind, &mut self.writer, || {
            structure.push_event(kind)?;
            *ended = matches!(kind, crate::model::EventKind::EndDocument);
            Ok(())
        });
        result.map_err(|error| self.record_failure(error))
    }

    #[inline]
    pub(crate) fn push_public_buffered(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
    ) -> Result<()> {
        self.check_input()?;
        self.emit_public_event(event)
    }

    #[expect(
        clippy::inline_always,
        reason = "retain chunk descriptors in the caller"
    )]
    #[inline(always)]
    pub(crate) fn take_chunk(&mut self) -> Option<BytesView> {
        if self.has_full_chunk() {
            self.writer.take_chunk()
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn has_full_chunk(&self) -> bool {
        self.writer.pending_len() >= self.writer.output_chunk_size().get()
    }

    #[cfg(feature = "std")]
    pub(crate) fn take_buffered_chunk(&mut self) -> Option<BytesView> {
        self.writer.close_start_tag();
        self.writer.take_chunk()
    }

    pub(crate) fn record_failure(&mut self, error: Error) -> Error {
        self.failure.get_or_insert(error).clone()
    }

    pub(crate) fn cancel(&mut self) {
        self.record_failure(
            Error::cancelled(Position::START).with_context("writer operation was abandoned"),
        );
    }

    fn check_ready(&mut self) -> Result<()> {
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Calling cancel after an existing failure still uses record_failure.get_or_insert, preserving that first error and every writer field. Campaign: cac6e3802112.")]
        self.active && self.failure.is_none() {
            self.cancel();
        }
        match &self.failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    pub(crate) fn check_input(&mut self) -> Result<()> {
        self.check_ready()?;
        if self.scoped != 0 {
            return Err(self.record_failure(
                Error::invalid_state(Position::START)
                    .with_context("flat events cannot interrupt an element scope"),
            ));
        }
        if self.ended {
            return Err(self.record_failure(
                Error::invalid_state(Position::START).with_context("input after end of document"),
            ));
        }
        Ok(())
    }
}

#[cfg(feature = "std")]
impl<M: EmissionMode> EventWriterCore<'_, M> {
    pub(crate) fn begin_scope<'n>(
        &mut self,
        name: XmlName<'n>,
        attributes: Attributes<'n>,
        namespaces: Namespaces<'n>,
    ) -> Result<ScopedElement<'n>> {
        self.check_ready()?;
        let result = (|| {
            self.structure.begin_scope(self.scoped)?;
            self.scoped += 1;
            let depth = self.structure.depth() + self.scoped;
            let namespace_mark =
                super::public_input::start_scoped(&mut self.writer, name, attributes, namespaces)?;
            Ok(ScopedElement {
                name,
                depth,
                namespace_mark,
                owner: ptr::from_ref(self).addr(),
            })
        })();
        result.map_err(|error| self.record_failure(error))
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "closing consumes the noncopyable scope token"
    )]
    pub(crate) fn end_scope(&mut self, element: ScopedElement<'_>) -> Result<()> {
        self.check_ready()?;
        let result = (|| {
            if element.owner != ptr::from_ref(self).addr() {
                return Err(Error::invalid_state(Position::START)
                    .with_context("element scope belongs to another writer"));
            }
            if
            // #[gamma::skip(logical.or_remove_left, tag = "equivalent", reason = "A real token has positive depth. With zero active scopes, its depth cannot equal the flat structural depth at which its scoped element was opened, so the remaining depth check rejects it. Campaign: 50f4f1218638.")]
            self.scoped == 0 || element.depth != self.structure.depth() + self.scoped {
                return Err(Error::invalid_state(Position::START)
                    .with_context("element scope closed out of order"));
            }
            self.scoped -= 1;
            self.writer.end_scoped(
                element.name.prefix,
                element.name.local,
                element.namespace_mark,
            );
            Ok(())
        })();
        result.map_err(|error| self.record_failure(error))
    }

    fn check_scope(&mut self) -> Result<()> {
        self.check_ready()?;
        if self.scoped == 0 {
            return Err(self.record_failure(
                Error::invalid_state(Position::START)
                    .with_context("content requires an active element scope"),
            ));
        }
        Ok(())
    }

    pub(crate) fn scope_text(&mut self, text: &str) -> Result<()> {
        self.check_scope()?;
        let checked = super::checked_text::CheckedText::for_version::<false>(
            text,
            self.writer.xml11_declared(),
        )
        .map_err(|error| self.record_failure(error))?;
        self.writer.text_checked(checked);
        Ok(())
    }

    pub(crate) fn scope_text_element(&mut self, name: XmlName<'_>, text: &str) -> Result<()> {
        self.check_scope()?;
        let result = (|| {
            let checked = super::checked_text::CheckedText::for_version::<false>(
                text,
                self.writer.xml11_declared(),
            )?;
            if
            // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The general scoped start/text/end path emits the same plain element and applies the same name/text checks as the direct plain-text shortcut. Campaign: 58ef33f4c7ff.")]
            name.prefix.is_none()
                && name.namespace.is_none()
                && self.writer.namespace_uri(None).is_none_or(str::is_empty)
            {
                super::validate::validate_qname(None, name.local)?;
                self.writer.text_element_plain(name.local, checked);
            } else {
                let mark = super::public_input::start_scoped(
                    &mut self.writer,
                    name,
                    Attributes::new(&[]),
                    Namespaces::new(&[]),
                )?;
                self.writer.text_checked(checked);
                self.writer.end_scoped(name.prefix, name.local, mark);
            }
            Ok(())
        })();
        result.map_err(|error| self.record_failure(error))
    }

    pub(crate) fn scope_cdata(&mut self, text: &str) -> Result<()> {
        self.check_scope()?;
        Sink::cdata(&mut self.writer, text).map_err(|error| self.record_failure(error))
    }
    pub(crate) fn scope_comment(&mut self, text: &str) -> Result<()> {
        self.check_scope()?;
        Sink::comment(&mut self.writer, text).map_err(|error| self.record_failure(error))
    }
    pub(crate) fn scope_pi(&mut self, target: &str, data: &str) -> Result<()> {
        self.check_scope()?;
        Sink::processing_instruction(&mut self.writer, target, data)
            .map_err(|error| self.record_failure(error))
    }
    pub(crate) fn start_scope_document(&mut self) -> Result<()> {
        self.check_ready()?;
        self.structure
            .start_scope_document()
            .map_err(|error| self.record_failure(error))?;
        Sink::start_document(&mut self.writer, None).map_err(|error| self.record_failure(error))
    }
    pub(crate) fn end_scope_document(&mut self) -> Result<()> {
        self.check_ready()?;
        self.structure
            .end_scope_document(self.scoped)
            .map_err(|error| self.record_failure(error))?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The structural document completion just proved a started, balanced root; scoped and flat emission maintain the same writer structure, so the following emitter end_document cannot fail on an admitted session. Campaign: 8eec3f992918.")]
        Sink::end_document(&mut self.writer).map_err(|error| self.record_failure(error))?;
        self.ended = true;
        Ok(())
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::super::WriterOptions;
    use super::*;
    use bytesbuf::mem::{Memory, testing::FixedBlockMemory};
    use core::num::NonZero;

    #[test]
    fn dec10_scoped_content_requires_a_scope_and_plain_children_require_valid_names() {
        let memory = bytesbuf::mem::GlobalPool::new();
        for operation in 0..4 {
            let mut output = writer(&memory);
            let result = match operation {
                0 => output.scope_cdata("text"),
                1 => output.scope_comment("text"),
                2 => output.scope_pi("target", "data"),
                _ => {
                    let _root = open(&mut output, "root");
                    output.scope_text_element(XmlName::new("invalid:name"), "text")
                }
            };
            let error = result.expect_err("invalid scoped input returns an error");
            if operation < 3 {
                assert_eq!(
                    error.context(),
                    Some("content requires an active element scope")
                );
            } else {
                assert!(error.is_invalid_name());
            }
            assert_eq!(output.failure(), Some(&error));
        }
        let mut output = EventWriterCore::configured(WriterOptions::default(), &memory);
        let error = output
            .begin_scope(
                XmlName::new("root"),
                Attributes::new(&[]),
                Namespaces::new(&[]),
            )
            .expect_err("a document scope requires a start-document boundary");
        assert_eq!(error.context(), Some("expected start of document"));
    }

    #[test]
    fn dec10_flushing_a_held_start_tag_preserves_the_later_end_tag() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let options = WriterOptions::default()
            .with_write_declaration(false)
            .with_self_closing_empty_elements(true);
        let mut output = EventWriterCore::configured(options, &memory);
        output.start_scope_document().expect("valid document start");
        let root = open(&mut output, "root");
        assert_eq!(
            output
                .take_buffered_chunk()
                .expect("held start tag")
                .to_vec(),
            b"<root>"
        );
        output.end_scope(root).expect("the root can still close");
        output
            .end_scope_document()
            .expect("the document is balanced");
        assert_eq!(
            output
                .take_buffered_chunk()
                .expect("matching end tag")
                .to_vec(),
            b"</root>"
        );
    }

    #[cfg(any(feature = "readwrite-dom", feature = "readonly-dom"))]
    #[test]
    fn dec10_flat_raw_events_cannot_interrupt_a_scope() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = writer(&memory);
        let root = open(&mut output, "root");
        let error = output
            .push_buffered(&XmlEvent::Comment("flat".into()), &Interner::new())
            .expect_err("flat input cannot interrupt scoped content");
        assert_eq!(
            error.context(),
            Some("flat events cannot interrupt an element scope")
        );
        assert_eq!(
            output
                .end_scope(root)
                .expect_err("first failure is retained"),
            error
        );
    }

    #[test]
    fn interrupted_campaign_native_structure_errors_and_completed_documents_latch_failures() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let names = Interner::new();
        let mut output = writer(&memory);
        let closing = XmlEvent::EndElement {
            name: crate::QName::local(crate::Atom::XML),
            expanded: crate::ExpandedName::no_namespace(crate::Atom::XML),
        };
        let error = output
            .emit_event(&closing, &names)
            .expect_err("campaign fixture must be rejected");
        assert_eq!(output.failure(), Some(&error));

        let mut output = EventWriterCore::configured(WriterOptions::default(), &memory);
        let mut input = crate::reader::StringEventReader::from_str("<root/>");
        input
            .drive_raw_events(|event, names| output.emit_event(event, names))
            .expect("campaign fixture must succeed");
        assert_eq!(
            output
                .check_input()
                .expect_err("campaign fixture must be rejected")
                .context(),
            Some("input after end of document")
        );
    }

    #[test]
    fn public_name_mismatches_latch_the_first_failure_without_writing() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = writer(&memory);
        let root = XmlName {
            prefix: Some("p"),
            local: "root",
            namespace: Some("urn:root"),
        };
        output
            .push_public_buffered(&crate::model::XmlEvent::start_element(root))
            .expect("the namespaced root opens");
        let before = output.writer.pending_len();
        let wrong = crate::model::XmlEvent::end_element(XmlName {
            prefix: Some("other"),
            ..root
        });
        let error = output
            .push_public_buffered(&wrong)
            .expect_err("the other prefix does not close the root");
        assert_eq!(error.context(), Some("mismatched end element"));
        assert_eq!(output.writer.pending_len(), before);
        assert_eq!(
            output.push_public_buffered(&crate::model::XmlEvent::end_element(root)),
            Err(error.clone())
        );
        assert_eq!(output.failure(), Some(&error));
        assert_eq!(output.writer.pending_len(), before);
    }

    #[test]
    fn interrupted_campaign_failed_sessions_reject_each_scoped_entry_without_panicking() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = writer(&memory);
        let expected = Error::invalid_state(Position::START).with_context("first failure");
        writer.record_failure(expected.clone());
        assert_eq!(
            writer
                .begin_scope(
                    XmlName::new("root"),
                    Attributes::new(&[]),
                    Namespaces::new(&[])
                )
                .expect_err("campaign fixture must be rejected"),
            expected
        );
        assert_eq!(
            writer
                .scope_text_element(XmlName::new("child"), "text")
                .expect_err("campaign fixture must be rejected"),
            expected
        );
        assert_eq!(
            writer
                .end_scope_document()
                .expect_err("campaign fixture must be rejected"),
            expected
        );
    }

    #[test]
    fn interrupted_campaign_scoped_text_elements_preserve_namespace_validation_and_output() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = writer(&memory);
        let root = open(&mut output, "root");
        output
            .scope_text_element(
                XmlName {
                    local: "child",
                    namespace: Some("urn:c"),
                    prefix: None,
                },
                "text",
            )
            .expect("campaign fixture must succeed");
        output
            .end_scope(root)
            .expect("campaign fixture must succeed");
        let bytes = output
            .take_buffered_chunk()
            .expect("campaign fixture must succeed")
            .to_vec();
        assert_eq!(bytes, b"<root><child xmlns=\"urn:c\">text</child></root>");

        let mut output = writer(&memory);
        let _root = open(&mut output, "root");
        assert!(
            output
                .scope_text_element(
                    XmlName {
                        local: "child",
                        namespace: None,
                        prefix: Some("p"),
                    },
                    "text"
                )
                .is_err()
        );
    }

    #[test]
    fn interrupted_campaign_scoped_document_completion_blocks_later_input_at_the_boundary() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = EventWriterCore::configured(WriterOptions::default(), &memory);
        output
            .start_scope_document()
            .expect("campaign fixture must succeed");
        let root = open(&mut output, "root");
        output
            .end_scope(root)
            .expect("campaign fixture must succeed");
        output
            .end_scope_document()
            .expect("campaign fixture must succeed");
        assert_eq!(
            output
                .check_input()
                .expect_err("campaign fixture must be rejected")
                .context(),
            Some("input after end of document")
        );
    }

    fn writer(memory: &(dyn Memory + Sync)) -> EventWriterCore<'_, ConfiguredMode> {
        let options = WriterOptions::default().with_write_declaration(false);
        let buffer = ChunkBuffer::new(memory, options.output_chunk_size());
        EventWriterCore::new(Emitter::with_output(options, buffer), true)
    }

    fn open<'a>(
        writer: &mut EventWriterCore<'_, ConfiguredMode>,
        local: &'a str,
    ) -> ScopedElement<'a> {
        writer
            .begin_scope(
                XmlName::new(local),
                Attributes::new(&[]),
                Namespaces::new(&[]),
            )
            .expect("valid opening")
    }

    #[test]
    fn ending_a_scoped_document_in_a_fragment_writer_fails_and_sticks() {
        let memory = FixedBlockMemory::new(NonZero::new(3).expect("nonzero block size"));
        let mut writer = writer(&memory);
        let error = writer
            .end_scope_document()
            .expect_err("fragments have no document");
        assert_eq!(
            error.context(),
            Some("document boundaries and doctypes are not permitted in fragments")
        );
        assert_eq!(writer.failure.as_ref(), Some(&error));
        assert_eq!(writer.start_scope_document().expect_err("failed"), error);
    }

    #[test]
    fn flat_input_cannot_interrupt_a_scope_or_publish_partial_bytes() {
        let memory = FixedBlockMemory::new(NonZero::new(3).expect("nonzero block size"));
        let mut writer = writer(&memory);
        let token = open(&mut writer, "root");
        let before = writer.writer.pending_len();
        let error = writer.check_input().expect_err("scope is active");
        assert_eq!(error.category(), crate::ErrorCategory::InvalidState);
        assert_eq!(
            error.context(),
            Some("flat events cannot interrupt an element scope")
        );
        assert_eq!(writer.writer.pending_len(), before);
        assert_eq!(
            writer.end_scope(token).expect_err("failure is sticky"),
            error
        );
        assert_eq!(
            writer.flush().expect_err("cannot publish after failure"),
            error
        );
    }

    #[test]
    fn scoped_content_without_a_scope_fails_before_emitting_bytes() {
        let memory = FixedBlockMemory::new(NonZero::new(3).expect("nonzero block size"));
        let mut writer = writer(&memory);
        let before = writer.writer.pending_len();
        let error = writer.scope_text("orphan").expect_err("no scope is active");
        assert_eq!(error.category(), crate::ErrorCategory::InvalidState);
        assert_eq!(
            error.context(),
            Some("content requires an active element scope")
        );
        assert_eq!(writer.writer.pending_len(), before);
        assert_eq!(
            writer.check_complete().expect_err("failure is sticky"),
            error
        );
    }

    #[test]
    fn scopes_reject_out_of_order_closing_before_emitting_bytes() {
        let memory = FixedBlockMemory::new(NonZero::new(3).expect("nonzero block size"));
        let mut writer = writer(&memory);
        let outer = open(&mut writer, "outer");
        let inner = open(&mut writer, "inner");
        let before = writer.writer.pending_len();
        let first = writer
            .end_scope(outer)
            .expect_err("ancestor cannot close before its child");
        assert_eq!(first.category(), crate::ErrorCategory::InvalidState);
        assert_eq!(first.context(), Some("element scope closed out of order"));
        assert_eq!(writer.writer.pending_len(), before);
        assert_eq!(
            writer.end_scope(inner).expect_err("failure is sticky"),
            first
        );
        assert_eq!(
            writer
                .check_complete()
                .expect_err("cannot complete after failure"),
            first
        );
    }

    #[test]
    fn scope_tokens_cannot_close_another_writer_at_the_same_depth() {
        let memory = FixedBlockMemory::new(NonZero::new(3).expect("nonzero block size"));
        let mut source = writer(&memory);
        let mut target = writer(&memory);
        let source_token = open(&mut source, "source");
        let target_token = open(&mut target, "target");
        let before = target.writer.pending_len();
        let first = target
            .end_scope(source_token)
            .expect_err("token belongs to its original writer");
        assert_eq!(first.category(), crate::ErrorCategory::InvalidState);
        assert_eq!(
            first.context(),
            Some("element scope belongs to another writer")
        );
        assert_eq!(target.writer.pending_len(), before);
        assert_eq!(
            target
                .end_scope(target_token)
                .expect_err("failure is sticky"),
            first
        );
        assert_eq!(
            source
                .check_complete()
                .expect_err("source is still open")
                .category(),
            crate::ErrorCategory::InvalidInput
        );
    }
}
