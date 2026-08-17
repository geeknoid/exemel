//! Caller-fed encoded XML byte input.

use alloc::boxed::Box;

use super::chunk_driver::Driver;
use super::chunk_output::{Buffer, ChunkOutput, OwnedBuffer};
use super::event_engine::EventEngine;
use super::event_input::emit_event;
use super::{CanonicalizationChunks, CanonicalizationEngine, CanonicalizerError};
use crate::reader::decode_buffer::DecodeBuffer;
use crate::{Error, Position};
use crate::{reader::PushReader, stream::ReaderOptions};
use bytesbuf::mem::Memory;
use core::num::NonZeroUsize;

#[derive(Debug)]
struct State {
    engine: EventEngine,
    reader: PushReader,
    decoder: DecodeBuffer,
}

impl State {
    async fn drain<M: Copy>(
        &mut self,
        complete: bool,
        output: &ChunkOutput<impl Buffer<M>, M>,
    ) -> Result<(), CanonicalizerError> {
        while let Some(event) = self
            .reader
            .next_event_without_resources(self.decoder.text(), complete)?
        {
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "State::drain receives only normalized, namespace-resolved, expanded, non-recovery PushReader events from its one stable interner")]
            emit_event(&mut self.engine, &event, self.reader.interner(), output).await?;
            let consumed = self.reader.consumed();
            self.reader.release_consumed(self.decoder.text(), consumed);
            self.decoder
                .drain_consumed(consumed, self.reader.line_base());
        }
        Ok(())
    }
}

/// A session that canonicalizes encoded XML that arrives in byte chunks of any size.
///
/// Start a session with [`CanonicalizationEngine::canonicalize_bytes`] or
/// [`CanonicalizationEngine::canonicalize_bytes_with_options`]. It needs the `std` feature.
/// A chunk can end in the middle of a character or an XML token.
/// The session detects the encoding as [`crate::stream::adapters::IoEventReader`] does,
/// from the XML declaration or a byte order mark.
/// The reader options control the parser limits and the DTD handling.
/// The session never fetches external resources.
///
/// Each push returns [`CanonicalizationChunks`]. Read it until it returns `None` before
/// you supply another chunk. At the end of the input, read the iterator from
/// [`finish`](Self::finish) until it returns `None`.
/// The session checks the encoding and the completeness of the document only then.
/// Dropping an iterator before its end cancels the session.
/// A processing error ends the session, and each later call returns the same error.
/// The session is `Send` but not `Sync`.
///
/// # Examples
///
/// A UTF-16 document with a byte order mark gives UTF-8 output:
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::CanonicalizationEngine;
///
/// let mut input = vec![0xFF, 0xFE];
/// for unit in "<song>Café</song>".encode_utf16() {
///     input.extend_from_slice(&unit.to_le_bytes());
/// }
/// let engine = CanonicalizationEngine::builder().build();
/// let memory = GlobalPool::new();
/// let mut session = engine.canonicalize_bytes(&memory);
/// let mut output = Vec::new();
/// for piece in input.chunks(3) {
///     for chunk in session.push(piece)? {
///         chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
///     }
/// }
/// for chunk in session.finish()? {
///     chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
/// }
/// assert_eq!(output, "<song>Café</song>".as_bytes());
/// # Ok(())
/// # }
/// ```
#[derive(Debug)]
#[must_use = "finish the byte session and drain its output iterator"]
pub struct ByteCanonicalizer<'a> {
    state: Option<Box<State>>,
    failure: Option<CanonicalizerError>,
    memory: &'a (dyn Memory + Sync),
    output_chunk_size: NonZeroUsize,
    spare: Option<ChunkOutput<OwnedBuffer, &'a (dyn Memory + Sync)>>,
}

impl<'a> ByteCanonicalizer<'a> {
    pub(super) fn new(
        options: &CanonicalizationEngine,
        reader_options: ReaderOptions,
        memory: &'a (dyn Memory + Sync),
    ) -> Self {
        Self {
            state: Some(Box::new(State {
                engine: EventEngine::new(options),
                decoder: DecodeBuffer::new(reader_options.max_document_size())
                    .with_max_declaration_len(reader_options.declaration_limit()),
                // DecodeBuffer limits source bytes; decoded UTF-8 can be larger.
                reader: PushReader::with_options(&reader_options)
                    .with_source_size_checked_externally(),
            })),
            failure: None,
            memory,
            output_chunk_size: options.output_chunk_size(),
            spare: None,
        }
    }
}

impl<'s> ByteCanonicalizer<'s> {
    /// Pushes the next chunk of encoded XML and returns an iterator over the new output.
    ///
    /// The chunk can split a character or an XML token. An empty chunk does not end the input.
    /// The operation keeps the input until you finish reading its output.
    /// It takes ownership of owned input and keeps borrowed input borrowed.
    /// The session can buffer an incomplete XML construct until that construct ends.
    /// See the [type example](Self#examples).
    ///
    /// # Errors
    ///
    /// Returns an error for a failed or cancelled session. The returned iterator reports
    /// decoder, parser, and event errors with their original reader cause.
    pub fn push<'a>(
        &'a mut self,
        bytes: impl AsRef<[u8]> + Send + 'a,
    ) -> Result<CanonicalizationChunks<'a>, CanonicalizerError> {
        let mut state = self.take_state()?;
        let output = self.spare.take().unwrap_or_else(|| {
            ChunkOutput::new(OwnedBuffer::new(), self.memory, self.output_chunk_size)
        });
        let sink = output.clone();
        Ok(CanonicalizationChunks::new(Driver::new(
            Box::pin(async move {
                let bytes: &[u8] = bytes.as_ref();
                let result = async {
                    for chunk in bytes.chunks(4096) {
                        #[cfg(all(test, feature = "std"))]
                        crate::dom::campaign_work::record(
                            crate::dom::campaign_work::Work::CanonicalByteFeed,
                        );
                        state.decoder.push_bytes(chunk)?;
                        state.drain(false, &sink).await?;
                    }
                    sink.flush().await;
                    Ok::<(), CanonicalizerError>(())
                }
                .await;
                match result {
                    Ok(()) => {
                        self.state = Some(state);
                        self.spare = sink.reclaim();
                        Ok(())
                    }
                    Err(error) => {
                        self.failure = Some(error.clone());
                        Err(error)
                    }
                }
            }),
            output,
        )))
    }

    /// Ends the encoded input and returns an iterator over the remaining canonical output.
    ///
    /// This call consumes the session.
    /// Read the iterator until it returns `None`. Otherwise, the final XML checks do not run.
    ///
    /// ```compile_fail,E0382
    /// # use exemel::c14n::ByteCanonicalizer;
    /// fn finish_twice(session: ByteCanonicalizer<'_>) {
    ///     let _ = session.finish();
    ///     let _ = session.finish();
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error for a cancelled or failed session. The returned iterator reports
    /// decoding errors and incomplete documents, and those errors end the session.
    pub fn finish(mut self) -> Result<CanonicalizationChunks<'s>, CanonicalizerError> {
        let mut state = self.take_state()?;
        let output = self.spare.take().unwrap_or_else(|| {
            ChunkOutput::new(OwnedBuffer::new(), self.memory, self.output_chunk_size)
        });
        let sink = output.clone();
        Ok(CanonicalizationChunks::new(Driver::new(
            Box::pin(async move {
                state.decoder.finish()?;
                state.drain(true, &sink).await?;
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "After decoder.finish and successful drain(complete=true), PushReader must have emitted EndDocument; otherwise it returns its incomplete-input error")]
                state.engine.finish()?;
                sink.flush().await;
                Ok(())
            }),
            output,
        )))
    }

    fn take_state(&mut self) -> Result<Box<State>, CanonicalizerError> {
        if let Some(error) = &self.failure {
            return Err(error.clone());
        }
        self.state.take().ok_or_else(|| {
            let error = CanonicalizerError::from(
                Error::cancelled(Position::START).with_context("canonicalization cancelled"),
            );
            self.failure = Some(error.clone());
            error
        })
    }
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test code")]
    use crate::c14n::test_support::CollectCanonicalization as _;

    use super::*;
    use crate::c14n::CanonicalizerErrorKind;
    use crate::stream::adapters::StringEventReader;
    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn malformed_byte_input_is_a_terminal_read_error() {
        let engine = CanonicalizationEngine::builder().build();
        let mut session = engine.canonicalize_bytes(crate::c14n::test_memory());
        let error = drain_operation(session.push(b"<r></wrong>").unwrap(), &mut Vec::new())
            .expect_err("decoded malformed markup must return its reader failure");
        assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
        assert_eq!(
            session
                .finish()
                .expect_err("the parser failure is terminal")
                .read_error(),
            error.read_error()
        );
    }

    #[test]
    fn dropping_a_byte_operation_preserves_its_cancellation_on_every_later_operation() {
        let engine = CanonicalizationEngine::builder().build();
        let mut session = engine.canonicalize_bytes(crate::c14n::test_memory());
        drop(session.push(b"<r/>").unwrap());
        let error = session
            .push(b"")
            .expect_err("the dropped operation cannot resume");
        assert_eq!(
            error.read_error().unwrap().context(),
            Some("canonicalization cancelled")
        );
        assert!(format!("{session:?}").contains("Cancelled"));
        let next = session.finish().expect_err("cancellation remains sticky");
        assert_eq!(next.read_error(), error.read_error());
    }

    #[cfg(feature = "std")]
    #[test]
    fn encoded_feeding_preserves_bounded_work_at_exact_and_one_over_internal_blocks() {
        use crate::dom::campaign_work::{self, Work};
        for (length, feeds) in [(4096, 1), (4097, 2)] {
            let engine = CanonicalizationEngine::builder().build();
            let mut session = engine.canonicalize_bytes(crate::c14n::test_memory());
            let xml = format!("<r>{}</r>", "x".repeat(length - 7));
            let mut output = Vec::new();
            let ((), work) = campaign_work::observe(|| {
                for chunk in session.push(xml.as_bytes()).unwrap() {
                    chunk
                        .unwrap()
                        .consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
            });
            for chunk in session.finish().unwrap() {
                chunk
                    .unwrap()
                    .consume_all_slices(|bytes| output.extend_from_slice(bytes));
            }
            assert_eq!(output, xml.as_bytes());
            assert_eq!(work.get(&Work::CanonicalByteFeed), Some(&feeds));
        }
    }

    fn drain_event(
        mut operation: CanonicalizationChunks<'_>,
        output: &mut Vec<u8>,
    ) -> Result<Option<bytesbuf::BytesView>, CanonicalizerError> {
        loop {
            match operation.next().transpose()? {
                Some(mut bytes) => {
                    assert!(!bytes.is_empty());
                    assert!(bytes.len() <= 65_536);
                    bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                None => return Ok(None),
            }
        }
    }

    fn drain_operation(
        mut operation: CanonicalizationChunks<'_>,
        output: &mut Vec<u8>,
    ) -> Result<Option<bytesbuf::BytesView>, CanonicalizerError> {
        loop {
            match operation.next().transpose()? {
                Some(mut bytes) => {
                    assert!(!bytes.is_empty());
                    assert!(bytes.len() <= 65_536);
                    bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                None => {
                    return Ok(None);
                }
            }
        }
    }

    fn canonicalize(bytes: &[u8], chunk_size: usize) -> Vec<u8> {
        let mut session = ByteCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            ReaderOptions::default(),
            crate::c14n::test_memory(),
        );
        let mut output = Vec::new();
        for chunk in bytes.chunks(chunk_size) {
            assert_eq!(
                drain_event(session.push(chunk).unwrap(), &mut output).unwrap(),
                None
            );
        }
        assert_eq!(
            drain_operation(session.finish().unwrap(), &mut output).unwrap(),
            None
        );
        output
    }

    #[test]
    fn byte_feeds_preserve_boms_encodings_and_character_boundaries() {
        let xml = "<r a='é &amp; &#x9;'>π😀\r\n</r>";
        let expected = crate::c14n::CanonicalizationEngine::builder()
            .build()
            .collect_reader(&mut StringEventReader::from_str(xml))
            .unwrap();
        let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
        utf8_bom.extend_from_slice(xml.as_bytes());
        let mut little_endian = vec![0xff, 0xfe];
        let mut big_endian = vec![0xfe, 0xff];
        for value in xml.encode_utf16() {
            little_endian.extend_from_slice(&value.to_le_bytes());
            big_endian.extend_from_slice(&value.to_be_bytes());
        }
        for bytes in [&utf8_bom, &little_endian, &big_endian] {
            for split in [1, 2, 3, 7, 4096] {
                assert_eq!(canonicalize(bytes, split), expected.as_bytes());
            }
        }
        assert_eq!(
            canonicalize(b"<?xml version='1.0' encoding='ISO-8859-1'?><r>\xe9</r>", 1),
            "<r>é</r>".as_bytes()
        );
    }

    #[test]
    fn large_individual_values_stream_through_bounded_output() {
        let text = "é&amp;&lt;&#xD;".repeat(6000);
        let xml = format!("<r a='{text}'>{text}</r>");
        let expected = crate::c14n::CanonicalizationEngine::builder()
            .build()
            .collect_reader(&mut StringEventReader::from_str(&xml))
            .unwrap();
        assert_eq!(canonicalize(xml.as_bytes(), xml.len()), expected.as_bytes());
        assert_eq!(canonicalize(xml.as_bytes(), 101), expected.as_bytes());
    }

    #[test]
    fn decoding_and_parser_errors_keep_read_causes_and_poison_session() {
        for input in [
            b"<r>\xff".as_slice(),
            b"<r>\xc3".as_slice(),
            b"<r>".as_slice(),
        ] {
            let mut session = ByteCanonicalizer::new(
                &crate::c14n::CanonicalizationEngine::builder().build(),
                ReaderOptions::default(),
                crate::c14n::test_memory(),
            );
            let mut output = Vec::new();
            let error = match drain_event(session.push(input).unwrap(), &mut output) {
                Err(error) => {
                    assert_eq!(
                        session.push(b"</r>").unwrap_err().category(),
                        error.category()
                    );
                    assert_eq!(session.finish().unwrap_err().category(), error.category());
                    error
                }
                Ok(_) => drain_operation(session.finish().unwrap(), &mut output).unwrap_err(),
            };
            assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
            assert!(error.read_error().is_some());
        }
    }

    #[test]
    fn retained_views_survive_reusing_output_on_later_pushes() {
        let options = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::new(8).unwrap())
            .build();
        let mut session = ByteCanonicalizer::new(
            &options,
            ReaderOptions::default(),
            crate::c14n::test_memory(),
        );
        let first: Vec<_> = session
            .push(b"<r><a>first</a>")
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let saved: Vec<_> = first.iter().map(bytesbuf::BytesView::to_vec).collect();
        let mut later: Vec<_> = session
            .push(b"<b>second</b></r>")
            .unwrap()
            .map(Result::unwrap)
            .collect();
        later.extend(session.finish().unwrap().map(Result::unwrap));
        for (view, expected) in first.iter().zip(saved) {
            assert_eq!(view.to_vec(), expected);
        }
        let mut actual = Vec::new();
        for mut view in first.into_iter().chain(later) {
            assert!(view.len() <= 8);
            view.consume_all_slices(|slice| actual.extend_from_slice(slice));
        }
        assert_eq!(actual, b"<r><a>first</a><b>second</b></r>");
    }

    #[test]
    fn dropping_feed_or_finalization_driver_is_terminal() {
        let mut session = ByteCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            ReaderOptions::default(),
            crate::c14n::test_memory(),
        );
        drop(session.push(b"<r/>").unwrap());
        assert_eq!(
            session
                .finish()
                .expect_err("unfinished byte operation")
                .read_error()
                .expect("cancellation error")
                .context(),
            Some("canonicalization cancelled")
        );

        let mut session = ByteCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder()
                .output_chunk_size(NonZeroUsize::new(3).unwrap())
                .build(),
            ReaderOptions::default(),
            crate::c14n::test_memory(),
        );
        let mut operation = session.push(b"<r/>").unwrap();
        assert_eq!(
            operation.next().transpose().unwrap(),
            Some(bytesbuf::BytesView::copied_from_slice(
                b"<r>",
                crate::c14n::test_memory()
            ))
        );
        drop(operation);
        session.push(b"").unwrap_err();

        let mut session = ByteCanonicalizer::new(
            &crate::c14n::CanonicalizationEngine::builder().build(),
            ReaderOptions::default(),
            crate::c14n::test_memory(),
        );
        drain_event(session.push(b"<r/>").unwrap(), &mut Vec::new()).unwrap();
        drop(session.finish().unwrap());
    }
}
