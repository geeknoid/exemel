//! Shared incremental byte→text decoding buffer for the streaming reader.
//!
//! [`IoEventReader`](crate::stream::adapters::IoEventReader) (blocking, over `std::io::Read`)
//! feeds raw source bytes into this buffer and reads decoded UTF-8 text back out. The BOM/encoding
//! detection, partial-multibyte stitching, stateful non-UTF-8 decoding, and consumed-prefix
//! compaction all live here, separate from the source read itself, so a caller driving
//! [`PushReader`](crate::reader::PushReader) with its own execution model can reuse the same decoding
//! behaviour rather than reimplementing it.

use crate::reader::encoding::{self, Encoding, InitialEncoding};
use crate::{Error, Position, Result};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::mem;
use core::result;
use core::str;
use encoding_rs::{Decoder, DecoderResult, UTF_16BE, UTF_16LE};

/// Decode at most this many non-UTF-8 source bytes per decoder call. Decoding errors in a larger
/// chunk follow the events of the slices of this size before them.
pub(super) const READ_CHUNK: usize = 4096;

/// Compact the input buffer once at least this many leading bytes have been consumed, so the
/// memmove cost is amortized while keeping peak memory bounded.
pub(super) const COMPACT_THRESHOLD: usize = 16 * 1024;

#[derive(Debug)]
enum DecodeMode {
    Undecided,
    Utf8 {
        declaration_checked: bool,
        check_bom_declaration: bool,
    },
    Incremental {
        decoder: IncrementalDecoder,
        encoding: Encoding,
        declaration_checked: bool,
        check_bom_declaration: bool,
    },
    Finished,
}

enum IncrementalDecoder {
    Ascii,
    Latin1,
    EncodingRs(Decoder),
}

impl fmt::Debug for IncrementalDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ascii => f.write_str("Ascii"),
            Self::Latin1 => f.write_str("Latin1"),
            Self::EncodingRs(_) => f.write_str("EncodingRs"),
        }
    }
}

impl IncrementalDecoder {
    fn new(encoding: Encoding) -> Self {
        match encoding {
            Encoding::Ascii => Self::Ascii,
            Encoding::Latin1 => Self::Latin1,
            Encoding::Utf16Le => Self::EncodingRs(UTF_16LE.new_decoder_without_bom_handling()),
            Encoding::Utf16Be => Self::EncodingRs(UTF_16BE.new_decoder_without_bom_handling()),
            Encoding::Other(encoding) => {
                Self::EncodingRs(encoding.new_decoder_without_bom_handling())
            }
            Encoding::Utf8 => unreachable!("UTF-8 uses DecodeMode::Utf8"),
        }
    }

    fn decode(&mut self, source: &[u8], text: &mut String, complete: bool) -> Result<()> {
        match self {
            Self::Ascii => {
                if !source.is_ascii() {
                    let invalid = source
                        .iter()
                        .position(|&byte| byte >= 0x80)
                        .expect("non-ASCII source has a high byte");
                    text.push_str(
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The slice is entirely ASCII: either the whole source passed is_ascii or the prefix ends before the first non-ASCII byte. UTF-8 conversion cannot fail. Campaign: d8d56c125fda.")]
                        str::from_utf8(&source[..invalid])?,
                    );
                    return Err(invalid_encoding());
                }
                text.push_str(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The slice is entirely ASCII: either the whole source passed is_ascii or the prefix ends before the first non-ASCII byte. UTF-8 conversion cannot fail. Campaign: 79804868a82e.")]
                    str::from_utf8(source)?,
                );
                Ok(())
            }
            Self::Latin1 => {
                push_latin1(source, text);
                Ok(())
            }
            Self::EncodingRs(decoder) => decode_encoding_rs(decoder, source, text, complete),
        }
    }
}

/// The decoded-text buffer shared by the streaming readers: raw bytes go in via [`push_bytes`] /
/// [`finish`], decoded UTF-8 comes out via [`text`], and the already-parsed prefix is dropped via
/// [`drain_consumed`].
///
/// [`push_bytes`]: DecodeBuffer::push_bytes
/// [`finish`]: DecodeBuffer::finish
/// [`text`]: DecodeBuffer::text
/// [`drain_consumed`]: DecodeBuffer::drain_consumed
#[derive(Debug)]
pub(crate) struct DecodeBuffer {
    buf: String,
    /// Source bytes held only until encoding selection, or while a UTF-8 sequence is incomplete.
    byte_buf: Vec<u8>,
    decode_mode: DecodeMode,
    /// Source bytes accepted so far. This mirrors [`ReaderOptions::max_document_size`]
    /// (`crate::stream::ReaderOptions::max_document_size`), which is a raw-byte limit even when decoding
    /// expands a legacy encoding to UTF-8.
    source_len: usize,
    max_document_size: usize,
    max_declaration_len: usize,
    declaration_scanned_to: usize,
    buf_base: Position,
    previous_byte: u8,
}

impl DecodeBuffer {
    pub(crate) fn new(max_document_size: usize) -> Self {
        Self {
            buf: String::new(),
            byte_buf: Vec::new(),
            decode_mode: DecodeMode::Undecided,
            source_len: 0,
            max_document_size,
            max_declaration_len: super::options::ReaderOptions::default().declaration_limit(),
            declaration_scanned_to:
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:65666fcb8d6b A declaration terminator cannot start before its five-byte XML prefix; starting its retained search hint at one skips no possible terminator.")]
            0,
            buf_base: Position::START,
            previous_byte: 0,
        }
    }

    pub(crate) fn with_max_declaration_len(mut self, limit: usize) -> Self {
        self.max_declaration_len = limit;
        self
    }

    /// The decoded text available so far.
    pub(crate) fn text(&self) -> &str {
        &self.buf
    }

    pub(super) fn position(&self) -> Position {
        self.position_after(&[])
    }

    fn position_after(&self, bytes: &[u8]) -> Position {
        let buffered = self.buf.as_bytes();
        let (line, column) = super::helpers::advance_line_column(
            self.buf_base.line,
            self.buf_base.column,
            self.previous_byte,
            buffered,
        );
        let previous = buffered.last().copied().unwrap_or(self.previous_byte);
        let (line, column) = super::helpers::advance_line_column(line, column, previous, bytes);
        Position::new(
            self.buf_base
                .byte_offset
                .saturating_add(buffered.len())
                .saturating_add(bytes.len()),
            line,
            column,
        )
    }

    /// Source and decoded bytes waiting to be parsed, excluding the decoder's fixed-size state.
    #[cfg(all(
        feature = "std",
        any(feature = "xsd", feature = "xslt", all(test, feature = "schematron"))
    ))]
    pub(crate) fn buffered_len(&self) -> usize {
        self.buf.len() + self.byte_buf.len()
    }

    /// Append a freshly-read chunk of source bytes and decode as much as is currently possible.
    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        self.source_len = self
            .source_len
            .checked_add(bytes.len())
            .ok_or_else(|| size_limit_error().relocated(self.position()))?;
        if self.source_len > self.max_document_size {
            return Err(size_limit_error().relocated(self.position()));
        }
        if matches!(self.decode_mode, DecodeMode::Utf8 { .. }) && self.byte_buf.is_empty() {
            return self.decode_utf8_direct(bytes);
        }
        for chunk in bytes.chunks(READ_CHUNK) {
            if matches!(self.decode_mode, DecodeMode::Utf8 { .. }) && self.byte_buf.is_empty() {
                self.decode_utf8_direct(chunk)?;
            } else if
            // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "Entering incremental mode takes the entire staging buffer; success restores it empty and failure leaves it empty, so every later incremental push already has no staged bytes.")]
            matches!(self.decode_mode, DecodeMode::Incremental { .. })
                && self.byte_buf.is_empty()
            {
                self.decode_incremental_from(chunk, false)?;
            } else {
                self.byte_buf.extend_from_slice(chunk);
                self.process_bytes(false)?;
            }
        }
        Ok(())
    }

    /// Decode a complete chunk, passing the decoded buffer to `check` after each step.
    ///
    /// Valid UTF-8 within the size limit decodes in one step. Otherwise, or when `check` rejects
    /// that step, the chunk decodes in [`READ_CHUNK`] slices. When a later slice fails to decode
    /// or fails `check`, keep only the text before it and store the error in `deferred`. The
    /// caller reports that error after it parses the kept text, so errors follow the same events
    /// as with chunks of at most [`READ_CHUNK`] bytes. Such a chunk is a single slice whose errors
    /// precede all of its events, so it decodes without `check`.
    pub(super) fn push_bytes_deferring(
        &mut self,
        bytes: &[u8],
        deferred: &mut Option<Error>,
        mut check: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        if bytes.len() <= READ_CHUNK {
            return self.push_bytes(bytes);
        }
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:8c8f70613a93 Removing a whole-chunk fast admission routes through the READ_CHUNK fallback with the same deterministic parser character/size preflight. It retains the same accepted prefix and first deferred failure.")]
        self.push_checked_utf8(bytes, &mut check)? {
            return Ok(());
        }
        let (first, rest) = bytes.split_at(bytes.len().min(READ_CHUNK));
        self.push_bytes(first)?;
        check(&self.buf)?;
        // The first slice can select UTF-8, which lets the rest skip slicing.
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:7c39de930c2c Removing a whole-chunk fast admission routes through the READ_CHUNK fallback with the same deterministic parser character/size preflight. It retains the same accepted prefix and first deferred failure.")]
        self.push_checked_utf8(rest, &mut check)? {
            return Ok(());
        }
        for slice in rest.chunks(READ_CHUNK) {
            let kept = self.buf.len();
            if let Err(error) = self.push_bytes(slice).and_then(|()| check(&self.buf)) {
                self.buf.truncate(kept);
                *deferred = Some(error);
                break;
            }
        }
        Ok(())
    }

    /// Append `bytes` in one step when the decoder is in UTF-8 mode with no partial sequence
    /// pending, and the bytes are within the size limit and hold no invalid sequence. When
    /// `check` rejects the result, undo the append and return `false`.
    fn push_checked_utf8(
        &mut self,
        bytes: &[u8],
        check: &mut impl FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        let Some(source_len) = self
            .source_len
            .checked_add(bytes.len())
            .filter(|&len| len <= self.max_document_size)
        else {
            return Ok(false);
        };
        let (kept, scanned_to) = (self.buf.len(), self.declaration_scanned_to);
        if !matches!(self.decode_mode, DecodeMode::Utf8 { .. })
            || !self.byte_buf.is_empty()
            || self.push_utf8_direct(bytes).is_err()
        {
            return Ok(false);
        }
        self.check_utf8_declaration()?;
        if check(&self.buf).is_ok() {
            self.source_len = source_len;
            return Ok(true);
        }
        self.buf.truncate(kept);
        self.byte_buf.clear();
        self.declaration_scanned_to = scanned_to;
        Ok(false)
    }

    /// Signal end of input and decode any remaining buffered bytes (erroring on a truncated
    /// multi-byte sequence or an as-yet-undecodable non-UTF-8 stream).
    pub(crate) fn finish(&mut self) -> Result<()> {
        self.process_bytes(true)
    }

    /// Drop the first `consumed` bytes of decoded text — the already-parsed prefix — so peak
    /// memory tracks the largest single unparsed span rather than the whole stream.
    ///
    /// `line_base` is the parser's line/column base after it released the same bytes, with the
    /// byte before it. When it lies at the new start of the buffer, its line and column are
    /// taken as they are; otherwise the dropped bytes are counted here.
    pub(crate) fn drain_consumed(&mut self, consumed: usize, line_base: (Position, u8)) {
        let bytes = &self.buf.as_bytes()[..consumed];
        let offset = self.buf_base.byte_offset.saturating_add(consumed);
        let count = || {
            let (line, column) = super::helpers::advance_line_column(
                self.buf_base.line,
                self.buf_base.column,
                self.previous_byte,
                bytes,
            );
            (
                Position::new(offset, line, column),
                bytes.last().copied().unwrap_or(self.previous_byte),
            )
        };
        let (base, previous) = if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "The parser-provided base is debug-asserted equal to the decoder's count; computing it again yields exactly the same base and previous byte. Campaign: 2da1fa93b07b.")]
        line_base.0.byte_offset == offset {
            debug_assert_eq!(
                line_base,
                count(),
                "the parser and the decoder must agree on the line and column of the bytes they drop"
            );
            line_base
        } else {
            count()
        };
        self.buf_base = base;
        self.previous_byte = previous;
        self.buf.drain(..consumed);
    }

    fn process_bytes(&mut self, complete: bool) -> Result<()> {
        match self.decode_mode {
            DecodeMode::Undecided => {
                let declaration_complete = encoding::declaration_complete(
                    &self.byte_buf,
                    &mut self.declaration_scanned_to,
                    self.max_declaration_len,
                )?;
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "Dec10:9255186bbba2 initial_encoding already defers incomplete non-BOM declarations. BOM-selected decoders can start earlier, but their unchanged decoded declaration check enforces the same length and encoding consistency before the parser can emit a declaration event.")]
                // #[gamma::skip(logical.and_remove_left, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                !complete && !declaration_complete {
                    return Ok(());
                }
                match encoding::initial_encoding(&self.byte_buf, complete)? {
                    None => Ok(()),
                    Some(InitialEncoding::Utf8 {
                        strip_bom,
                        check_bom_declaration,
                    }) => {
                        if
                        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "Draining 0..0 when there is no BOM leaves the exact same bytes and decoder state. Campaign: 1d7e2eced6dd 74ed12a05c47.")]
                        strip_bom >
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:d56f15e783ee An absent BOM drains the empty range; present UTF-8/UTF-16 BOMs have length three/two, never one. The changed guards therefore remove the same bytes.")]
                        0
                        {
                            self.byte_buf.drain(..strip_bom);
                        }
                        self.decode_mode = DecodeMode::Utf8 {
                            declaration_checked: false,
                            check_bom_declaration,
                        };
                        self.decode_utf8(complete)
                    }
                    Some(InitialEncoding::Incremental {
                        encoding,
                        strip_bom,
                        check_bom_declaration,
                    }) => {
                        if
                        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Dec10:26fca9e9f432 An absent BOM drains the empty range; present UTF-8/UTF-16 BOMs have length three/two, never one. The changed guards therefore remove the same bytes.")]
                        // #[gamma::skip(relational.gt_to_ge, tag = "equivalent", reason = "Dec10:826c0e8a489c An absent BOM drains the empty range; present UTF-8/UTF-16 BOMs have length three/two, never one. The changed guards therefore remove the same bytes.")]
                        strip_bom >
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:bb5fc0f113f6 An absent BOM drains the empty range; present UTF-8/UTF-16 BOMs have length three/two, never one. The changed guards therefore remove the same bytes.")]
                        0
                        {
                            self.byte_buf.drain(..strip_bom);
                        }
                        self.decode_mode = DecodeMode::Incremental {
                            decoder: IncrementalDecoder::new(encoding),
                            encoding,
                            declaration_checked: false,
                            check_bom_declaration,
                        };
                        self.decode_incremental(complete)
                    }
                }
            }
            DecodeMode::Utf8 { .. } => self.decode_utf8(complete),
            DecodeMode::Incremental { .. } => self.decode_incremental(complete),
            DecodeMode::Finished => Ok(()),
        }
    }

    fn decode_incremental(&mut self, complete: bool) -> Result<()> {
        let mut source = mem::take(&mut self.byte_buf);
        let result = self.decode_incremental_from(&source, complete);
        if
        // #[gamma::skip(logical.and_remove_right, tag = "equivalent", reason = "On error the source Vec is cleared before reuse instead of dropped. Both leave an empty byte buffer and return the same decoder error; only retained allocation capacity differs. Campaign: 4105fe00190d.")]
        !complete && result.is_ok() {
            source.clear();
            self.byte_buf = source;
        }
        result
    }

    fn decode_incremental_from(&mut self, source: &[u8], complete: bool) -> Result<()> {
        let DecodeMode::Incremental {
            decoder,
            encoding,
            declaration_checked,
            check_bom_declaration,
        } = &mut self.decode_mode
        else {
            unreachable!("decode_incremental requires an incremental decoder");
        };
        if let Err(error) = decoder.decode(source, &mut self.buf, complete) {
            return Err(error.relocated(self.position()));
        }
        if *check_bom_declaration
            && !*declaration_checked
            && encoding::declaration_complete(
                self.buf.as_bytes(),
                &mut self.declaration_scanned_to,
                self.max_declaration_len,
            )?
        {
            *declaration_checked = encoding::check_bom_declaration(*encoding, &self.buf)?;
        }
        if complete {
            self.decode_mode = DecodeMode::Finished;
        }
        Ok(())
    }

    fn decode_utf8(&mut self, complete: bool) -> Result<()> {
        self.flush_valid_utf8(complete)?;
        self.check_utf8_declaration()
    }

    /// Decode a chunk when no partial sequence is pending, without staging it in `byte_buf`.
    fn decode_utf8_direct(&mut self, bytes: &[u8]) -> Result<()> {
        if let Err(valid) = self.push_utf8_direct(bytes) {
            return Err(Error::invalid_encoding(
                self.position_after(&bytes[..valid]),
            ));
        }
        self.check_utf8_declaration()
    }

    /// Append a chunk when no partial sequence is pending, keeping an incomplete final sequence in
    /// `byte_buf`. An invalid sequence changes nothing and returns the length of the valid prefix.
    #[expect(
        clippy::inline_always,
        reason = "keep the small-refill UTF-8 path a single call"
    )]
    #[inline(always)]
    fn push_utf8_direct(&mut self, bytes: &[u8]) -> result::Result<(), usize> {
        match str::from_utf8(bytes) {
            Ok(s) => self.buf.push_str(s),
            Err(e) => {
                if e.error_len().is_some() {
                    return Err(e.valid_up_to());
                }
                let (valid, pending) = bytes.split_at(e.valid_up_to());
                self.buf.push_str(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "simdutf8 already returned this precise prefix as valid UTF-8; the subsequent core::str conversion cannot fail. Campaign: 8b178ac62017.")]
                    str::from_utf8(valid).map_err(|e| e.valid_up_to())?,
                );
                self.byte_buf.extend_from_slice(pending);
            }
        }
        Ok(())
    }

    fn check_utf8_declaration(&mut self) -> Result<()> {
        let DecodeMode::Utf8 {
            declaration_checked,
            check_bom_declaration,
        } = &mut self.decode_mode
        else {
            unreachable!("decode_utf8 requires the UTF-8 decoder");
        };
        if *check_bom_declaration
            && !*declaration_checked
            && encoding::declaration_complete(
                self.buf.as_bytes(),
                &mut self.declaration_scanned_to,
                self.max_declaration_len,
            )?
        {
            *declaration_checked = encoding::check_bom_declaration(Encoding::Utf8, &self.buf)?;
        }
        Ok(())
    }

    /// Move the valid-UTF-8 prefix of `byte_buf` into `buf`, keeping any trailing partial
    /// multi-byte sequence in `byte_buf` for the next refill.
    fn flush_valid_utf8(&mut self, complete: bool) -> Result<()> {
        match str::from_utf8(&self.byte_buf) {
            Ok(s) => {
                self.buf.push_str(s);
                self.byte_buf.clear();
            }
            Err(e) => {
                if e.error_len().is_some() {
                    return Err(Error::invalid_encoding(
                        self.position_after(&self.byte_buf[..e.valid_up_to()]),
                    ));
                }
                let valid = e.valid_up_to();
                if complete {
                    return Err(Error::invalid_encoding(
                        self.position_after(&self.byte_buf[..valid]),
                    ));
                }
                if
                // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "valid_up_to identifies a valid UTF-8 prefix, including the empty prefix; converting it cannot fail and draining or appending an empty prefix changes no state. Campaign: b8407cc1e0c2.")]
                valid == 0 {
                    return Ok(());
                }
                let s =
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "valid_up_to identifies a valid UTF-8 prefix, including the empty prefix; converting it cannot fail and draining or appending an empty prefix changes no state. Campaign: 883b7142e9fe.")]
                str::from_utf8(&self.byte_buf[..valid])?;
                self.buf.push_str(s);
                self.byte_buf.drain(..valid);
            }
        }
        Ok(())
    }
}

/// Append Latin-1 `source` to `text` in place, with no intermediate buffer or UTF-8 validation.
fn push_latin1(source: &[u8], text: &mut String) {
    const ZEROS: &str = "\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
                         \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let start = text.len();
    // Each Latin-1 byte becomes at most two UTF-8 bytes.
    let needed = source.len().saturating_mul(
        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "This only over-reserves and overfills zeroed scratch space; the converter writes the actual output and truncate uses its returned byte count. Campaign: 59cc42c9febe.")]
        2,
    );
    // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Later String appends reserve as needed; the converter writes the actual output and truncate uses its returned byte count. Campaign: 24dfec5467a3.")]
    text.reserve(needed);
    // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    text.push_str(&ZEROS[..needed.min(ZEROS.len())]);
    // #[gamma::skip(relational.lt_to_le, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
    while text.len() - start < needed {
        let filled = text.len() - start;
        // #[gamma::skip(stmt.delete_call, tag = "timeout", reason = "Interrupted campaign: this mutation prevents streaming progress or exhausts memory.")]
        text.extend_from_within(
            start
                // #[gamma::skip(arith.add_to_mul, tag = "timeout", reason = "written by cargo gamma suppress 2026-12-21")]
                ..start
                    + filled.min(
                        // #[gamma::skip(arith.sub_to_add, tag = "equivalent", reason = "This only overfills zeroed scratch space; the converter writes the actual output and truncate uses its returned byte count. Campaign: 0b64b399e375.")]
                        // #[gamma::skip(arith.sub_to_div, tag = "equivalent", reason = "Dec10:6988177ec69c The Latin-1 zero-fill loop starts with positive scratch length when entered; division cannot divide by zero and adds at least one byte until enough scratch exists. The converter writes the same source and truncate keeps only its actual byte count.")]
                        needed - filled,
                    ),
        );
    }
    let written = encoding_rs::mem::convert_latin1_to_str(source, &mut text.as_mut_str()[start..]);
    text.truncate(start + written);
}

fn decode_encoding_rs(
    decoder: &mut Decoder,
    source: &[u8],
    text: &mut String,
    complete: bool,
) -> Result<()> {
    for chunk in source.chunks(
        // #[gamma::skip(expr.decrement, expr.increment, tag = "equivalent", reason = "8191, 8192, and 8193 are positive bounded input quanta. The same stateful decoder consumes every source byte and receives the same final empty flush; only internal chunk boundaries change.")]
        READ_CHUNK,
    ) {
        decode_encoding_chunk(decoder, chunk, text, false)?;
    }
    if complete {
        decode_encoding_chunk(decoder, &[], text, true)?;
    }
    Ok(())
}

fn decode_encoding_chunk(
    decoder: &mut Decoder,
    source: &[u8],
    text: &mut String,
    complete: bool,
) -> Result<()> {
    // #[gamma::skip(try.propagate_to_unwrap, tag="equivalent", reason="Only decode_encoding_rs calls this helper, with at most READ_CHUNK (8192) source bytes, including empty final flushes. encoding_rs's bounded per-byte expansion and finite decoder state cannot overflow a usize at this size.")]
    let reserve = decoder
        .max_utf8_buffer_length_without_replacement(
            // #[gamma::skip(expr.increment, tag="equivalent", reason="The source length is at most 8192. One additional byte only raises the safe reservation estimate; conversion consumes the unchanged source slice and retains the actual produced length.")]
            source.len(),
        )
        .ok_or_else(invalid_encoding)?;
    // The reservation covers the worst case, so the decoder never stops for output space.
    text.reserve(reserve);
    let (result, _) = decoder.decode_to_string_without_replacement(source, text, complete);
    if matches!(result, DecoderResult::InputEmpty) {
        Ok(())
    } else {
        Err(invalid_encoding())
    }
}

fn invalid_encoding() -> Error {
    Error::invalid_encoding(Position::START)
}

fn size_limit_error() -> Error {
    Error::resource_limit(Position::START).with_context("document size limit exceeded")
}

#[cfg(test)]
mod tests {
    #![expect(
        clippy::assertions_on_result_states,
        clippy::unwrap_used,
        reason = "test code"
    )]

    use core::slice;
    use encoding_rs::SHIFT_JIS;

    #[test]
    fn completed_utf16_decoding_can_be_finished_again() {
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend("<r/>".encode_utf16().flat_map(u16::to_le_bytes));
        let mut buffer = super::DecodeBuffer::new(usize::MAX);
        buffer.push_bytes(&bytes).unwrap();
        buffer.finish().unwrap();
        assert_eq!(buffer.text(), "<r/>");
        buffer.finish().unwrap();
        assert_eq!(buffer.text(), "<r/>");
    }

    #[test]
    fn zero_campaign_legacy_decoder_preserves_multibyte_state_across_bounded_chunks() {
        let mut bytes = vec![b'a'; super::READ_CHUNK - 1];
        bytes.extend_from_slice(&[0x82, 0xa0]);
        let mut decoder = SHIFT_JIS.new_decoder_without_bom_handling();
        let mut text = String::from("prefix:");
        super::decode_encoding_rs(&mut decoder, &bytes, &mut text, true).unwrap();
        assert_eq!(
            text,
            format!("prefix:{}あ", "a".repeat(super::READ_CHUNK - 1)),
        );

        let mut decoder = SHIFT_JIS.new_decoder_without_bom_handling();
        let mut text = String::new();
        let bytes = vec![0xa1; super::READ_CHUNK * 2 + 1];
        super::decode_encoding_rs(&mut decoder, &bytes, &mut text, true).unwrap();
        assert_eq!(text, "｡".repeat(bytes.len()));

        let mut decoder = SHIFT_JIS.new_decoder_without_bom_handling();
        let mut text = String::new();
        super::decode_encoding_rs(&mut decoder, &[0x82], &mut text, false).unwrap();
        assert_eq!(text, "");
        assert!(
            super::decode_encoding_rs(&mut decoder, &[], &mut text, true)
                .unwrap_err()
                .is_invalid_encoding()
        );

        let mut decoder = SHIFT_JIS.new_decoder_without_bom_handling();
        assert!(
            super::decode_encoding_rs(&mut decoder, &[0x82, 0x20], &mut text, true)
                .unwrap_err()
                .is_invalid_encoding()
        );
    }

    #[test]
    fn campaign_utf8_direct_chunk_errors_are_returned_not_panicked() {
        let mut decoder = super::DecodeBuffer::new(usize::MAX);
        let mut bytes = vec![b'a'; super::READ_CHUNK];
        bytes[..3].copy_from_slice(b"<r>");
        bytes.push(0xff);
        assert!(
            decoder
                .push_bytes(&bytes)
                .unwrap_err()
                .is_invalid_encoding()
        );
        assert_eq!(decoder.text().as_bytes(), &bytes[..super::READ_CHUNK]);
        assert_eq!(decoder.byte_buf, [] as [u8; 0]);
        let mut decoder = super::DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"<r>").unwrap();
        assert!(
            decoder
                .push_bytes(&bytes)
                .unwrap_err()
                .is_invalid_encoding()
        );
        assert_eq!(decoder.text(), "<r>");
    }
    use super::*;
    use alloc::format;
    use alloc::vec;

    #[test]
    fn dec10_pending_utf8_is_not_bypassed_by_whole_chunk_admission() {
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"<r>\xc3").unwrap();
        let bytes = vec![b'x'; READ_CHUNK + 1];
        let error = decoder
            .push_bytes_deferring(&bytes, &mut None, |_| Ok(()))
            .expect_err("ASCII cannot complete the pending UTF-8 character");
        assert!(error.is_invalid_encoding());
        assert_eq!(decoder.text(), "<r>");
    }

    #[test]
    fn dec10_rejected_utf8_admission_discards_its_partial_character() {
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"<r>").unwrap();
        assert!(
            !decoder
                .push_checked_utf8(b"rejected\xc3", &mut |_| {
                    Err(Error::invalid_char(Position::START))
                })
                .unwrap()
        );
        decoder.push_bytes(b"next").unwrap();
        assert_eq!(decoder.text(), "<r>next");
    }

    #[test]
    fn dec10_single_slice_admission_does_not_run_the_multi_slice_preflight() {
        for length in [1, READ_CHUNK] {
            let mut decoder = DecodeBuffer::new(usize::MAX);
            let bytes = vec![b'x'; length];
            let mut deferred = None;
            decoder
                .push_bytes_deferring(&bytes, &mut deferred, |_| {
                    Err(Error::invalid_char(Position::START))
                })
                .expect("one slice is decoded before its consumer checks it");
            assert_eq!(decoder.text().as_bytes(), bytes);
            assert!(deferred.is_none());
        }
    }

    #[test]
    fn interrupted_campaign_partial_declarations_choose_the_declared_decoder_and_finish_the_prefix()
    {
        let bytes = b"<?xml version='1.0' encoding='windows-1252'?><r>\x80</r>";
        let mut decoder = DecodeBuffer::new(usize::MAX);
        for byte in bytes {
            decoder.push_bytes(slice::from_ref(byte)).unwrap();
        }
        decoder.finish().unwrap();
        assert!(decoder.text().ends_with("<r>€</r>"));
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"<?xm").unwrap();
        decoder.finish().unwrap();
        assert_eq!(decoder.text(), "<?xm");
    }

    #[test]
    fn interrupted_campaign_bom_declarations_obey_the_decoded_length_limit() {
        let declaration = "<?xml version='1.0' encoding='UTF-8'?>";
        let mut decoder = DecodeBuffer::new(usize::MAX).with_max_declaration_len(8);
        assert!(
            decoder
                .push_bytes(format!("\u{feff}{declaration}").as_bytes())
                .is_err()
        );
        let declaration = "<?xml version='1.0' encoding='UTF-16'?>";
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(utf16le(declaration));
        let mut decoder = DecodeBuffer::new(usize::MAX).with_max_declaration_len(8);
        assert!(decoder.push_bytes(&bytes).is_err());
    }

    #[test]
    fn interrupted_campaign_ascii_failures_retain_del_and_latin1_starts_with_no_allocation() {
        let mut text = String::new();
        assert!(
            IncrementalDecoder::Ascii
                .decode(&[0x7f, 0x80], &mut text, true)
                .is_err()
        );
        assert_eq!(text, "\u{7f}");
        let mut text = String::new();
        push_latin1(&[0x80, b'A'], &mut text);
        assert_eq!(text, "\u{80}A");
    }

    fn utf16le(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn interrupted_campaign_checked_utf8_admission_is_exact_and_failed_checks_roll_back() {
        let mut decoder = DecodeBuffer::new(6);
        decoder.push_bytes(b"<r>").unwrap();
        assert!(decoder.push_checked_utf8(b"abc", &mut |_| Ok(())).unwrap());
        assert_eq!(decoder.source_len, 6);
        assert_eq!(decoder.text(), "<r>abc");
        assert!(!decoder.push_checked_utf8(b"x", &mut |_| Ok(())).unwrap());
        assert_eq!(decoder.source_len, 6);
        assert_eq!(decoder.text(), "<r>abc");

        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"<r>").unwrap();
        assert!(
            !decoder
                .push_checked_utf8(b"abc", &mut |_| Err(Error::invalid_char(Position::START)))
                .unwrap()
        );
        assert_eq!(decoder.text(), "<r>");
        assert_eq!(decoder.source_len, 3);
        assert!(decoder.push_checked_utf8(b"def", &mut |_| Ok(())).unwrap());
        assert_eq!(decoder.text(), "<r>def");
        assert_eq!(decoder.source_len, 6);
    }

    #[test]
    fn interrupted_campaign_deferring_preserves_first_rejection_and_its_accepted_prefix() {
        let mut decoder = DecodeBuffer::new(usize::MAX);
        let mut deferred = None;
        let bytes = vec![b'x'; READ_CHUNK * 4];
        let failure = Error::invalid_char(Position::START).with_context("first check failure");
        let result = decoder.push_bytes_deferring(&bytes, &mut deferred, |_| Err(failure.clone()));
        assert_eq!(result, Err(failure));
        assert_eq!(decoder.text().len(), READ_CHUNK);
        assert!(deferred.is_none());

        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder
            .push_bytes(b"<?xml version='1.0' encoding='US-ASCII'?>")
            .unwrap();
        let prefix = decoder.text().len();
        let mut bytes = vec![b'x'; READ_CHUNK * 4];
        bytes[READ_CHUNK + 1] = 0xff;
        bytes[READ_CHUNK * 3] = 0xfe;
        decoder
            .push_bytes_deferring(&bytes, &mut deferred, |_| Ok(()))
            .unwrap();
        assert_eq!(decoder.text().len(), prefix + READ_CHUNK);
        assert!(
            deferred
                .expect("the first invalid slice is deferred")
                .is_invalid_encoding()
        );
    }

    #[test]
    fn interrupted_campaign_compaction_advances_absolute_positions_across_crlf() {
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(b"a\r\nb\nc").unwrap();
        decoder.drain_consumed(2, (Position::START, 0));
        assert_eq!(decoder.text(), "\nb\nc");
        assert_eq!(decoder.buf_base, Position::new(2, 2, 1));
        decoder.drain_consumed(1, (Position::new(3, 2, 1), b'\n'));
        assert_eq!(decoder.text(), "b\nc");
        assert_eq!(decoder.buf_base, Position::new(3, 2, 1));
        decoder.drain_consumed(2, (Position::START, 0));
        assert_eq!(decoder.buf_base, Position::new(5, 3, 1));
        assert_eq!(decoder.text(), "c");
    }

    #[test]
    fn a_source_length_overflow_is_a_size_limit_error() {
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.source_len = usize::MAX;
        let error = decoder.push_bytes(b"x").unwrap_err();
        assert_eq!(error.category(), crate::ErrorCategory::ResourceLimit);
        assert_eq!(error.context(), Some("document size limit exceeded"));
        assert_eq!(decoder.source_len, usize::MAX);
    }

    #[test]
    fn latin1_bulk_conversion_preserves_every_byte_value() {
        let source: Vec<_> = (u8::MIN..=u8::MAX).collect();
        let expected: String = source.iter().map(|&byte| char::from(byte)).collect();
        let mut text = String::from("prefix");
        IncrementalDecoder::Latin1
            .decode(&source, &mut text, false)
            .unwrap();
        assert_eq!(text, format!("prefix{expected}"));
    }

    #[test]
    fn incremental_ascii_reuses_staging_and_preserves_invalid_prefix_position() {
        let declaration = b"<?xml version='1.0' encoding='US-ASCII'?><r>";
        let mut decoder = DecodeBuffer::new(usize::MAX);
        decoder.push_bytes(declaration).unwrap();
        let capacity = decoder.byte_buf.capacity();
        assert!(capacity >= declaration.len());
        let source = vec![b'x'; READ_CHUNK * 2];
        decoder.push_bytes(&source).unwrap();
        assert_eq!(decoder.byte_buf.capacity(), capacity);
        assert_eq!(decoder.byte_buf.len(), 0);
        let previous = decoder.text().len();
        let error = decoder.push_bytes(b"ok\xC3\xA9").unwrap_err();
        assert!(error.is_invalid_encoding());
        assert_eq!(error.position().byte_offset, previous + 2);
        assert!(decoder.text().ends_with("ok"));
    }

    #[test]
    fn bom_declaration_encoding_mismatch_propagates_through_checked_utf8_admission() {
        let prefix = b"\xef\xbb\xbf<?xml version=\"1.0\"";
        let suffix = b" encoding=\"UTF-16\"?><r/>";

        // Single chunk > READ_CHUNK: first slice selects UTF-8 BOM mode with incomplete declaration,
        // then `rest` enters the second `push_checked_utf8` call and fails `check_utf8_declaration`.
        let mut single = prefix.to_vec();
        single.resize(READ_CHUNK, b' ');
        single.extend_from_slice(suffix);
        let mut decoder = DecodeBuffer::new(usize::MAX).with_max_declaration_len(usize::MAX);
        let mut deferred = None;
        let err = decoder
            .push_bytes_deferring(&single, &mut deferred, |_| Ok(()))
            .expect_err("BOM UTF-8 declaration claiming UTF-16 must fail");
        assert!(err.is_invalid_encoding(), "{err}");

        // Two chunks: first (== READ_CHUNK) selects UTF-8 BOM mode with incomplete declaration,
        // second (> READ_CHUNK) enters the first `push_checked_utf8` call and fails `check_utf8_declaration`.
        let mut first = prefix.to_vec();
        first.resize(READ_CHUNK, b' ');
        let mut second = vec![b' '; READ_CHUNK];
        second.extend_from_slice(suffix);
        let mut decoder = DecodeBuffer::new(usize::MAX).with_max_declaration_len(usize::MAX);
        decoder
            .push_bytes_deferring(&first, &mut deferred, |_| Ok(()))
            .unwrap();
        let err = decoder
            .push_bytes_deferring(&second, &mut deferred, |_| Ok(()))
            .expect_err("split BOM UTF-8 declaration claiming UTF-16 must fail");
        assert!(err.is_invalid_encoding(), "{err}");
    }

    #[test]
    fn rejected_utf8_preflight_restores_declaration_scan_cursor() {
        let mut first = b"\xef\xbb\xbf<?xml version=\"1.0\"".to_vec();
        first.resize(READ_CHUNK, b' ');
        let mut decoder = DecodeBuffer::new(usize::MAX).with_max_declaration_len(usize::MAX);
        decoder.push_bytes(&first).unwrap();

        let second = vec![b' '; READ_CHUNK + 800];
        let mut deferred = None;
        decoder
            .push_bytes_deferring(&second, &mut deferred, |text| {
                if text.len() > READ_CHUNK * 2 {
                    Err(Error::invalid_char(Position::START))
                } else {
                    Ok(())
                }
            })
            .unwrap();
        assert!(deferred.is_some());
    }

    #[test]
    fn deferred_push_keeps_only_the_slices_before_a_failure() {
        let mut bytes = b"<?xml version='1.0' encoding='US-ASCII'?>".to_vec();
        bytes.resize(READ_CHUNK * 3, b'x');
        bytes[READ_CHUNK * 2 + 10] = 0x80;
        let deferred = |decoder: &mut DecodeBuffer, bytes: &[u8]| {
            let mut deferred = None;
            decoder
                .push_bytes_deferring(bytes, &mut deferred, |_| Ok(()))
                .unwrap();
            deferred.expect("a later slice fails")
        };
        let mut decoder = DecodeBuffer::new(usize::MAX);
        let error = deferred(&mut decoder, &bytes);
        assert!(error.is_invalid_encoding());
        assert_eq!(error.position().byte_offset, READ_CHUNK * 2 + 10);
        assert_eq!(decoder.text().len(), READ_CHUNK * 2);

        let mut decoder = DecodeBuffer::new(READ_CHUNK * 2 - 1);
        let error = deferred(&mut decoder, &bytes);
        assert!(!error.is_invalid_encoding());
        assert_eq!(error.position().byte_offset, READ_CHUNK);
        assert_eq!(decoder.text().len(), READ_CHUNK);

        bytes[..3].copy_from_slice(b"<r>");
        let mut decoder = DecodeBuffer::new(usize::MAX);
        let error = deferred(&mut decoder, &bytes);
        assert!(error.is_invalid_encoding());
        assert_eq!(error.position().byte_offset, READ_CHUNK * 2 + 10);
        assert_eq!(decoder.text().len(), READ_CHUNK * 2);
        let error = DecodeBuffer::new(usize::MAX)
            .push_bytes_deferring(&bytes[READ_CHUNK + 20..], &mut None, |_| Ok(()))
            .unwrap_err();
        assert_eq!(error.position().byte_offset, READ_CHUNK - 10);
    }

    #[test]
    fn direct_incremental_utf16_preserves_state_at_every_source_split() {
        let text = "<r>é🙂汉</r>";
        let mut bytes = vec![0xFF, 0xFE];
        bytes.extend_from_slice(&utf16le(text));
        for split in 0..=bytes.len() {
            let mut decoder = DecodeBuffer::new(bytes.len());
            decoder.push_bytes(&bytes[..split]).unwrap();
            decoder.push_bytes(&bytes[split..]).unwrap();
            decoder.finish().unwrap();
            assert_eq!(decoder.text(), text, "split {split}");
            assert_eq!(decoder.byte_buf.capacity(), 0, "split {split}");
        }
        let mut decoder = DecodeBuffer::new(bytes.len());
        decoder.push_bytes(&bytes[..bytes.len() - 1]).unwrap();
        assert!(decoder.finish().unwrap_err().is_invalid_encoding());
    }

    #[test]
    fn decode_state_edges() {
        let mut d = DecodeBuffer::new(usize::MAX);
        d.byte_buf = utf16le("<r/>");
        assert!(d.process_bytes(false).is_ok());
        assert!(matches!(d.decode_mode, DecodeMode::Incremental { .. }));
        assert_eq!(d.buf, "<r/>");
        assert!(d.process_bytes(true).is_ok());
        assert!(d.process_bytes(false).is_ok());

        let mut d = DecodeBuffer::new(usize::MAX);
        d.decode_mode = DecodeMode::Utf8 {
            declaration_checked: false,
            check_bom_declaration: false,
        };
        d.byte_buf = Vec::from([0xF0]);
        assert!(d.flush_valid_utf8(false).is_ok());
        d.byte_buf = b"a\xF0\x9F".to_vec();
        assert!(d.flush_valid_utf8(false).is_ok());
        assert_eq!(d.buf, "a");

        let mut d = DecodeBuffer::new(usize::MAX);
        d.byte_buf = b"<r/>".to_vec();
        assert!(d.process_bytes(false).is_ok());
        let mut d = DecodeBuffer::new(usize::MAX);
        d.byte_buf = b"\xEF\xBB\xBF<r/>".to_vec();
        assert!(d.process_bytes(false).is_ok());
        assert_eq!(d.buf, "<r/>");

        let mut d = DecodeBuffer::new(usize::MAX);
        d.byte_buf = utf16le("<r/>");
        assert!(d.process_bytes(true).is_ok());
    }

    #[test]
    #[should_panic(expected = "UTF-8 uses DecodeMode::Utf8")]
    fn incremental_decoder_rejects_utf8_mode() {
        let _ = IncrementalDecoder::new(Encoding::Utf8);
    }

    #[test]
    #[should_panic(expected = "decode_incremental requires an incremental decoder")]
    fn decode_incremental_rejects_wrong_mode() {
        let _ = DecodeBuffer::new(usize::MAX).decode_incremental(false);
    }

    #[test]
    #[should_panic(expected = "decode_utf8 requires the UTF-8 decoder")]
    fn decode_utf8_rejects_wrong_mode() {
        let _ = DecodeBuffer::new(usize::MAX).decode_utf8(false);
    }

    #[test]
    fn incremental_utf16_decodes_before_eof_and_keeps_no_source_backlog() {
        let mut d = DecodeBuffer::new(usize::MAX);
        let bytes = utf16le("<r><record>first</record>");
        for chunk in bytes.chunks(3) {
            d.push_bytes(chunk).unwrap();
        }
        assert_eq!(d.text(), "<r><record>first</record>");
        assert_eq!((d.byte_buf).len(), 0);
        d.push_bytes(&utf16le("<record>later</record></r>"))
            .unwrap();
        d.finish().unwrap();
        assert_eq!(
            d.text(),
            "<r><record>first</record><record>later</record></r>"
        );
    }

    #[test]
    fn incremental_decoder_rejects_truncated_utf16_at_eof() {
        let mut d = DecodeBuffer::new(usize::MAX);
        d.push_bytes(&[0xFF, 0xFE, b'<']).unwrap();
        assert!(d.finish().unwrap_err().is_invalid_encoding());
    }

    #[test]
    fn drain_consumed_drops_parsed_prefix() {
        let mut d = DecodeBuffer::new(usize::MAX);
        d.push_bytes(b"<root/>").unwrap();
        assert_eq!(d.text(), "<root/>");
        d.drain_consumed(2, (Position::START, 0));
        assert_eq!(d.text(), "oot/>");
    }

    #[test]
    fn reader_support_incremental_decoder_modes_are_observable() {
        let mut ascii = IncrementalDecoder::new(Encoding::Ascii);
        let mut text = String::new();
        ascii.decode(b"\x7f", &mut text, false).unwrap();
        assert_eq!(text, "\u{7f}");
        assert!(
            ascii
                .decode(b"\x80", &mut text, true)
                .unwrap_err()
                .is_invalid_encoding()
        );
        let mut valid_non_ascii = IncrementalDecoder::new(Encoding::Ascii);
        assert!(
            valid_non_ascii
                .decode("A\u{a0}".as_bytes(), &mut String::new(), true)
                .unwrap_err()
                .is_invalid_encoding()
        );

        let mut latin1 = IncrementalDecoder::new(Encoding::Latin1);
        let mut text = String::new();
        latin1.decode(b"A\x80\xff", &mut text, true).unwrap();
        assert_eq!(text, "A\u{80}\u{ff}");

        let mut utf16 = IncrementalDecoder::new(Encoding::Utf16Be);
        let mut text = String::new();
        utf16
            .decode(&[0, b'<', 0, b'r', 0, b'/', 0, b'>'], &mut text, true)
            .unwrap();
        assert_eq!(text, "<r/>");

        assert_eq!(format!("{ascii:?}"), "Ascii");
        assert_eq!(format!("{latin1:?}"), "Latin1");
        assert_eq!(format!("{utf16:?}"), "EncodingRs");
    }

    #[test]
    fn reader_support_bom_stripping_and_declaration_state_are_exact() {
        let mut utf8 = DecodeBuffer::new(usize::MAX);
        utf8.push_bytes(b"\xEF\xBB\xBF<?xml encoding='utf-8'?><r/>")
            .unwrap();
        assert_eq!(utf8.text(), "<?xml encoding='utf-8'?><r/>");
        assert_eq!((utf8.byte_buf).len(), 0);
        assert!(matches!(
            utf8.decode_mode,
            DecodeMode::Utf8 {
                declaration_checked: true,
                check_bom_declaration: true,
            }
        ));

        let mut utf16 = DecodeBuffer::new(usize::MAX);
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend(utf16le("<?xml encoding='utf-16'?><r/>"));
        utf16.push_bytes(&bytes).unwrap();
        assert_eq!(utf16.text(), "<?xml encoding='utf-16'?><r/>");
        assert_eq!((utf16.byte_buf).len(), 0);
        assert!(matches!(
            utf16.decode_mode,
            DecodeMode::Incremental {
                declaration_checked: true,
                check_bom_declaration: true,
                ..
            }
        ));
    }

    #[test]
    fn reader_support_utf8_partial_prefix_is_drained_exactly() {
        let mut d = DecodeBuffer::new(usize::MAX);
        d.decode_mode = DecodeMode::Utf8 {
            declaration_checked: true,
            check_bom_declaration: false,
        };
        d.byte_buf = b"ab\xF0\x9F".to_vec();
        d.flush_valid_utf8(false).unwrap();
        assert_eq!(d.buf, "ab");
        assert_eq!(d.byte_buf, [0xF0, 0x9F]);

        d.byte_buf.extend_from_slice(&[0x98, 0x80]);
        d.flush_valid_utf8(false).unwrap();
        assert_eq!(d.buf, "ab😀");
        assert_eq!(d.byte_buf.len(), 0);

        d.byte_buf = vec![0xff];
        assert!(d.flush_valid_utf8(false).unwrap_err().is_invalid_encoding());
    }
}
