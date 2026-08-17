//! Incremental encoded XML validation.

use super::schematron_for_streaming::EventValidator as EventValidatorEngine;
use core::fmt;

use super::validation_messages::MessageOutput;
use super::{SchematronForStreaming, ValidationMessages};
use crate::reader::decode_buffer::DecodeBuffer;
use crate::{Error, Position, Result};
use crate::{
    reader::{PushReader, PushReaderStep},
    stream::ReaderOptions,
};
use alloc::boxed::Box;

struct State<'a> {
    events: EventValidatorEngine<'a>,
    decoder: DecodeBuffer,
    reader: PushReader,
}

impl State<'_> {
    async fn drain(&mut self, complete: bool, output: &MessageOutput) -> Result<()> {
        loop {
            match self.reader.next_event(self.decoder.text(), complete) {
                PushReaderStep::Event(event) => {
                    self.events
                        .push_and_deliver(&event, self.reader.interner(), output)
                        .await?;
                }
                // A complete reader reports a truncated document as an error, not `NeedMore`;
                // `finish` rejects any document that did not end.
                PushReaderStep::NeedMore | PushReaderStep::Eof =>
                // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "An exhausted reader must terminate the input loop.")]
                {
                    // #[gamma::skip(loop.delete_break, tag="timeout", reason="Dec10 5c917abd100a repeats a completed validation drain indefinitely.")]
                    break;
                }
                PushReaderStep::Error(error) => return Err(error),
                PushReaderStep::NeedResource(_) => {
                    return Err(Error::well_formedness(Position::START)
                        .with_context("external XML resources require caller-owned parsing"));
                }
            }
        }
        let consumed = self.reader.consumed();
        self.reader.release_consumed(self.decoder.text(), consumed);
        self.decoder
            .drain_consumed(consumed, self.reader.line_base());
        Ok(())
    }
}

/// A session that validates XML byte chunks against a streaming schema, without a document tree.
///
/// [`SchematronForStreaming::byte_validator`] and
/// [`SchematronForStreaming::byte_validator_with_options`] create the session. It needs the
/// `std` feature. A chunk can end anywhere, also inside a byte order mark, a declaration, a
/// token, or an encoded character. Each push returns a [`ValidationMessages`] operation. Drain
/// it through `None`. At the end of the input, call [`Self::finish`] and drain its operation
/// too. The findings are final only after that operation ends without an error.
///
/// If you drop an operation before `None`, the session ends. The session keeps no findings.
/// The parser still uses memory for incomplete tokens, open elements, names, and sibling counts.
/// To limit the parser, pass a [`ReaderOptions`] value to `byte_validator_with_options`.
///
/// # Examples
///
/// ```
/// use exemel::dom::ReadOnlyDocument;
/// use exemel::schematron::SchematronForStreaming;
/// use exemel::stream::adapters::StringEventReader;
///
/// let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str(
///     r#"<schema><pattern><rule context="item"><assert test="@id">No id.</assert></rule></pattern></schema>"#,
/// ))?)?
/// .into_result()?;
///
/// let mut validation = schema.byte_validator();
/// let mut findings = Vec::new();
/// for chunk in [b"<list><it".as_slice(), b"em/><item id".as_slice(), b"='2'/></list>".as_slice()] {
///     for message in validation.push(chunk)? {
///         findings.push(message?);
///     }
/// }
/// for message in validation.finish()? {
///     findings.push(message?);
/// }
/// assert_eq!(findings.len(), 1);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A borrowed chunk stays borrowed until the operation ends:
///
/// ```compile_fail,E0502
/// # fn example(checked: &exemel::schematron::SchematronForStreaming) {
/// let mut validation = checked.byte_validator();
/// let mut bytes = b"<r/>".to_vec();
/// let mut findings = validation.push(&bytes).unwrap();
/// bytes.clear();
/// findings.next();
/// # }
/// ```
#[must_use = "finish and drain validation at end of input"]
pub struct ByteValidator<'a> {
    state: Option<State<'a>>,
    failure: Option<Error>,
    output: Option<MessageOutput>,
}

impl fmt::Debug for ByteValidator<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ByteValidator")
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

impl<'a> ByteValidator<'a> {
    pub(super) fn new(checked: &'a SchematronForStreaming, options: ReaderOptions) -> Self {
        Self {
            state: Some(State {
                events: EventValidatorEngine::new(checked),
                decoder: DecodeBuffer::new(options.max_document_size())
                    .with_max_declaration_len(options.declaration_limit()),
                // DecodeBuffer limits source bytes; decoded UTF-8 can be larger.
                reader: PushReader::with_options(&options).with_source_size_checked_externally(),
            }),
            failure: None,
            output: None,
        }
    }

    /// Returns an operation that decodes and validates one more chunk and yields its findings.
    ///
    /// An empty chunk does not end the input. An owned chunk, such as a `Vec<u8>`, moves into
    /// the operation. A borrowed chunk stays borrowed until the operation ends. The
    /// [type documentation](Self) shows a full loop.
    ///
    /// # Errors
    ///
    /// Returns an error if the session already failed or ended. The operation yields a decode,
    /// parse, or validation error once, and the session keeps it for later calls.
    pub fn push<'b>(
        &'b mut self,
        chunk: impl AsRef<[u8]> + Send + 'b,
    ) -> Result<ValidationMessages<'b>> {
        let mut state = self.take_state()?;
        let output = self.output.take().unwrap_or_default();
        let sink = output.clone();
        Ok(ValidationMessages::new(
            Box::pin(async move {
                let chunk: &[u8] = chunk.as_ref();
                let result: Result<()> = async {
                    for part in chunk.chunks(8192) {
                        #[cfg(all(test, feature = "std"))]
                        crate::dom::campaign_work::record(
                            crate::dom::campaign_work::Work::SchematronByteFeed,
                        );
                        state.decoder.push_bytes(part)?;
                        state.drain(false, &sink).await?;
                    }
                    Ok(())
                }
                .await;
                match result {
                    Ok(()) => {
                        self.state = Some(state);
                        self.output = Some(sink);
                        Ok(())
                    }
                    Err(error) => {
                        self.failure = Some(error.clone());
                        Err(error)
                    }
                }
            }),
            output,
        ))
    }

    /// Returns an operation that ends the input and yields the last findings.
    ///
    /// The operation owns the remaining work and consumes the session. Drain it through `None`.
    ///
    /// ```compile_fail,E0382
    /// # use exemel::schematron::ByteValidator;
    /// fn finish_twice(session: ByteValidator<'_>) {
    ///     let _ = session.finish();
    ///     let _ = session.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if the session already failed or ended. The operation yields an error
    /// for incomplete input once.
    pub fn finish(mut self) -> Result<ValidationMessages<'a>> {
        let mut state = self.take_state()?;
        let output = self.output.take().unwrap_or_default();
        let sink = output.clone();
        Ok(ValidationMessages::new(
            Box::pin(async move {
                state.decoder.finish()?;
                state.drain(true, &sink).await?;
                state.events.finish()
            }),
            output,
        ))
    }

    fn take_state(&mut self) -> Result<State<'a>> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        self.state.take().ok_or_else(|| {
            let error =
                Error::cancelled(Position::START).with_context("Schematron validation cancelled");
            self.failure = Some(error.clone());
            error
        })
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]
    use super::*;
    use crate::schematron::SchematronForStreamingOptions;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec::Vec;

    #[test]
    fn dropping_a_byte_validation_operation_preserves_its_cancelled_status() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<schema/>"),
            )
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut validator = checked.byte_validator();
        drop(validator.push(b"<r/>").unwrap());
        let error = validator
            .push(b"")
            .expect_err("dropped validation cannot resume");
        assert_eq!(error.context(), Some("Schematron validation cancelled"));
        assert!(format!("{validator:?}").contains("Cancelled"));
        assert_eq!(validator.finish().expect_err("sticky cancellation"), error);
    }

    #[test]
    fn byte_validation_feeds_bounded_blocks_at_exact_and_one_over_boundaries() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str("<schema/>"),
            )
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        for length in [8191, 8192, 8193] {
            let xml = format!("<r>{}</r>", "x".repeat(length - 7));
            let mut validator = checked.byte_validator();
            let ((), work) = crate::dom::campaign_work::observe(|| {
                for message in validator.push(xml.as_bytes()).unwrap() {
                    message.unwrap();
                }
                for message in validator.finish().unwrap() {
                    message.unwrap();
                }
            });
            assert_eq!(
                work.get(&crate::dom::campaign_work::Work::SchematronByteFeed),
                Some(&length.div_ceil(8192))
            );
        }
    }

    #[test]
    fn streaming_debug_and_unfinished_event_operations_remain_distinguishable() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str(
                    "<schema><pattern><rule context='item'><assert test='false()'>finding</assert></rule></pattern></schema>",
                ),
            )
            .expect("schema"),
        )
        .expect("compilation")
        .into_result()
        .expect("streamable");
        assert!(format!("{:?}", checked.byte_validator()).contains("ByteValidator {"));
        for drain in [false, true] {
            let mut session = checked.validate_events();
            assert!(format!("{session:?}").contains("EventValidator {"));
            let event = crate::model::XmlEvent::new(crate::model::EventKind::StartDocument {
                declaration: None,
            });
            let operation = session.push(&event).expect("start document");
            if drain {
                for message in operation {
                    message.expect("no start-document finding");
                }
            } else {
                drop(operation);
            }
            let error = session.finish().expect_err("input was not completed");
            assert_eq!(
                error.context(),
                Some(if drain {
                    "incomplete streaming document"
                } else {
                    "Schematron validation cancelled"
                })
            );
        }
    }

    #[test]
    fn parsed_prefixes_are_reclaimed_without_retaining_findings() {
        let options = SchematronForStreamingOptions::default().with_max_work(100_000_000);
        let checked = SchematronForStreaming::compile_with_options(
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(r#"<schema><pattern><rule context="item"><assert test="false()">finding</assert></rule></pattern></schema>"#)).unwrap(),
            options,
        ).unwrap().into_result().unwrap();
        let mut session = checked.byte_validator();
        assert_eq!(session.push(b"<root>").unwrap().count(), 0);
        for _ in 0..20_000 {
            let findings = session
                .push(b"<item/>")
                .unwrap()
                .collect::<Result<Vec<_>>>()
                .unwrap();
            assert_eq!(findings.len(), 1);
            assert!(session.state.as_ref().unwrap().decoder.buffered_len() < 32);
        }
        assert_eq!(session.push(b"</root>").unwrap().count(), 0);
        assert_eq!(session.finish().unwrap().count(), 0);
    }

    #[test]
    fn byte_validation_reuses_its_message_output_between_pushes() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str("<schema/>")).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut session = checked.byte_validator();
        for message in session.push(b"<root>").unwrap() {
            message.unwrap();
        }
        assert!(session.output.is_some());
        for message in session.push(b"</root>").unwrap() {
            message.unwrap();
        }
        assert!(session.output.is_some());
        for message in session.finish().unwrap() {
            message.unwrap();
        }
    }

    #[test]
    fn resource_requests_are_rejected_as_caller_owned_parsing() {
        let checked = SchematronForStreaming::compile(
            crate::dom::ReadOnlyDocument::parse(StringEventReader::from_str(
                "<schema><pattern><rule context=\"r\"><assert test=\"true()\">ok</assert></rule></pattern></schema>",
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        let mut session = checked.byte_validator();
        session.state.as_mut().unwrap().reader =
            PushReader::with_resource_requests(&ReaderOptions::default());
        let error = session
            .push(br#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#)
            .unwrap()
            .collect::<Result<Vec<_>>>()
            .unwrap_err();
        assert!(
            format!("{error}").contains("external XML resources require caller-owned parsing"),
            "{error}"
        );
    }
}
