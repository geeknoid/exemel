//! Bounded canonical token output shared by resumable input adapters.

use alloc::sync::Arc;
use alloc::vec::Vec;
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::fmt::Debug;
use core::mem;
use core::num::NonZeroUsize;
use core::pin::Pin;
use core::task::{Context, Poll};

use super::CanonicalizerError;
use super::escape::first_c14n_text_escape;
use super::serializer::Escape;
use crate::SpinCell;
use crate::escape::{EscapeConfig, escape_byte};
use crate::simd::first_attr_escape;
use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;

#[cfg(all(test, feature = "dsig"))]
pub(super) fn canonical_length(text: &str, escape: Escape) -> Option<u64> {
    let mut count = u64::try_from(text.len()).ok()?;
    let config = match escape {
        Escape::None => return Some(count),
        Escape::Text => EscapeConfig::C14N_TEXT,
        Escape::Attribute => EscapeConfig::C14N_ATTR,
    };
    let mut start = 0;
    loop {
        let relative = match escape {
            // coverage:off -- the preceding match returns immediately for literal, unescaped text.
            Escape::None => unreachable!("literal text returned above"),
            // coverage:on
            Escape::Text => first_c14n_text_escape(&text.as_bytes()[start..]),
            Escape::Attribute => first_attr_escape(&text.as_bytes()[start..]),
        };
        let Some(relative) = relative else {
            return Some(count);
        };
        let index = start + relative;
        if let Some(replacement) = escape_byte(text.as_bytes()[index], config) {
            count = count.checked_add(u64::try_from(replacement.len() - 1).ok()?)?;
            // coverage:off -- the text and attribute scanners return only bytes present in the selected escape configuration.
        }
        // coverage:on
        start = index + 1;
    }
}

/// Pending canonical output that the producer appends to and the driver publishes.
///
/// `M` is what the buffer needs to grow. It travels with each [`ChunkOutput`] handle instead of
/// inside the shared buffer, so a buffer without borrows can outlive the memory borrow of one
/// producer and carry its capacity to the next one.
pub(super) trait Buffer<M>: Debug {
    type Chunk;

    /// The number of pending bytes that no complete chunk holds yet.
    fn len(&self) -> usize;
    /// Append `piece` from byte `start` on, completing each chunk of at most `limit` bytes as it
    /// fills, until the piece ends or the producer must suspend.
    ///
    /// Returns where the piece continues, and whether the producer must suspend so the driver
    /// publishes the complete chunks before more output arrives. Only whole characters go into a
    /// chunk when `limit` can hold any of them.
    fn split(&mut self, memory: M, piece: &str, start: usize, limit: usize) -> (usize, bool);
    /// Append `pieces`, whose lengths sum to `total`, with one capacity check.
    fn append_pieces(&mut self, memory: M, total: usize, pieces: &[&str], reserve: usize);
    /// Take every pending byte once no complete chunk waits for publication.
    ///
    /// This always returns `Some`. The option lets an incremental buffer pass on the chunk it
    /// gets from `BytesBuf` without copying it out first.
    fn take(&mut self) -> Option<Self::Chunk>;

    /// Whether a complete chunk waits for publication.
    fn sealed(&self) -> bool {
        false
    }

    /// The oldest complete chunk, or else the pending bytes when `pending` holds and there are
    /// any.
    ///
    /// `sealed` reports whether complete chunks remain after a returned complete chunk.
    fn next_chunk(&mut self, pending: bool, sealed: &mut bool) -> Option<Self::Chunk>;
}

/// XML signatures collect the canonical text from bounded chunks, so each chunk can be charged
/// before the caller retains it.
impl Buffer<()> for Vec<u8> {
    type Chunk = Self;

    fn len(&self) -> usize {
        Self::len(self)
    }

    // #[gamma::skip(fn_value.tuple, tag = "timeout", reason = "returning a fixed cursor with false never advances the chunk producer; operator also covers the two historical true tuple variants")]
    fn split(&mut self, (): (), piece: &str, start: usize, limit: usize) -> (usize, bool) {
        #[cfg(all(test, feature = "std"))]
        crate::dom::campaign_work::record(crate::dom::campaign_work::Work::CanonicalSplitCopy);
        let mut end = start + (piece.len() - start).min(limit - self.len());
        if limit >= 4 {
            while !piece.is_char_boundary(end) {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "without cursor decrement the UTF-8 boundary search loops forever")]
                end -=
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "subtracting zero never advances the UTF-8 boundary search")]
                    1;
            }
        }
        self.extend_from_slice(&piece.as_bytes()[start..end]);
        // A full chunk, or one that cannot take the next character, waits for publication.
        (end, end < piece.len() || self.len() == limit)
    }

    #[inline]
    fn append_pieces(&mut self, (): (), total: usize, pieces: &[&str], _: usize) {
        self.reserve(total);
        for piece in pieces {
            #[cfg(all(test, feature = "std"))]
            if self.capacity() < self.len() + piece.len() {
                crate::dom::campaign_work::record(
                    crate::dom::campaign_work::Work::CanonicalBufferGrowth,
                );
            }
            self.extend_from_slice(piece.as_bytes());
        }
    }

    // #[gamma::skip(fn_value.some_default, tag="timeout", reason="Dec10 9e1f762741b8 returns empty output without consuming pending bytes and timed out.")]
    fn take(&mut self) -> Option<Self::Chunk> {
        Some(mem::take(self))
    }

    fn next_chunk(&mut self, pending: bool, _: &mut bool) -> Option<Self::Chunk> {
        if pending && !self.is_empty() {
            self.take()
        } else {
            None
        }
    }
}

/// The most complete chunks that wait for publication at one time.
const SEALED_CHUNKS: usize = 32;

/// The complete-chunk bytes after which the producer suspends for publication.
///
/// A chunk at least this large suspends the producer at once, so the default chunk size keeps
/// at most one complete chunk pending. Smaller chunks run ahead, which saves a suspension each.
const SEALED_BYTES: usize = 1024;

/// Lengths of the complete chunks at the front of an [`OwnedBuffer`], oldest first.
///
/// The producer only completes chunks while the driver polls it, and the driver only polls
/// once every complete chunk was published, so the queue fills from empty and drains to empty.
#[derive(Debug)]
struct SealedChunks {
    lengths: [usize; SEALED_CHUNKS],
    count: usize,
    next: usize,
    bytes: usize,
}

impl SealedChunks {
    /// Complete a chunk of `len` bytes, and return whether the producer must suspend.
    // #[gamma::skip(fn_value.bool_true, tag = "timeout", reason = "Suspending without recording a chunk prevents producer progress.")]
    fn push(&mut self, len: usize) -> bool {
        debug_assert!(
            len != 0 && self.next == 0,
            "a complete chunk holds bytes and the producer runs only while none are published"
        );
        self.lengths[self.count] = len;
        self.count += 1;
        self.bytes += len;
        let full = self.count == SEALED_CHUNKS;
        full || self.bytes >= SEALED_BYTES
    }
}

#[derive(Debug)]
pub(super) struct OwnedBuffer {
    buffer: BytesBuf,
    sealed: SealedChunks,
}

impl OwnedBuffer {
    /// Prepare to publish every complete chunk and then the pending bytes, and return whether
    /// the producer must suspend for that.
    ///
    /// Without complete chunks, the driver takes the pending bytes directly when the producer
    /// suspends, so only pending bytes that follow complete chunks need a chunk of their own.
    fn flush(&mut self) -> bool {
        let len = self.buffer.len() - self.sealed.bytes;
        if self.sealed.count != 0 {
            if len != 0 {
                self.sealed.push(len);
            }
            true
        } else {
            len != 0
        }
    }

    pub(super) fn new() -> Self {
        Self {
            buffer: BytesBuf::new(),
            sealed: SealedChunks {
                lengths: [
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every published length is overwritten by push before count makes that slot readable.")]
                    0; SEALED_CHUNKS],
                count: 0,
                next: 0,
                bytes: 0,
            },
        }
    }
}

pub(super) type SharedOutput = Arc<SpinCell<OwnedBuffer>>;

impl<M: Copy> ChunkOutput<OwnedBuffer, M> {
    pub(super) fn reuse(buffer: Option<SharedOutput>, memory: M, limit: NonZeroUsize) -> Self
    where
        OwnedBuffer: Buffer<M>,
    {
        match buffer {
            Some(buffer) => Self(buffer, limit, memory),
            None => Self::new(OwnedBuffer::new(), memory, limit),
        }
    }

    /// Publish every complete chunk and then the pending bytes as one more chunk.
    ///
    /// The decision happens when this is called rather than when it is first polled, which is
    /// the same thing for a producer that awaits it at once, and keeps the call inline.
    #[inline]
    pub(super) fn flush(&self) -> Yield {
        Yield(self.0.borrow_mut().flush())
    }

    pub(super) fn reclaim_shared(self) -> Option<SharedOutput> {
        let empty = self.0.borrow_mut().buffer.is_empty();
        empty.then_some(self.0)
    }

    /// Keep this output and its spare capacity for the next producer once every byte was published.
    #[cfg(feature = "std")]
    pub(super) fn reclaim(self) -> Option<Self> {
        let empty = self.0.borrow_mut().buffer.is_empty();
        empty.then_some(self)
    }
}

impl Buffer<&(dyn Memory + Sync)> for OwnedBuffer {
    type Chunk = BytesView;

    fn len(&self) -> usize {
        self.buffer.len() - self.sealed.bytes
    }

    // #[gamma::skip(fn_value.tuple, tag = "timeout", reason = "Replacing the splitter's progress/result tuple prevents the producer from consuming its input or publishing pending bytes.")]
    fn split(
        &mut self,
        memory: &(dyn Memory + Sync),
        piece: &str,
        mut start: usize,
        limit: usize,
    ) -> (usize, bool) {
        let bytes = piece.as_bytes();
        let first = start;
        let mut pending = self.len();
        let reserve = (limit - pending).min(DEFAULT_OUTPUT_CHUNK_SIZE.get());
        let mut publish = false;
        // Complete the chunks first and append their bytes with one call afterwards. Nothing
        // reads the chunks before the producer suspends or returns.
        while
        // #[gamma::skip(cond.negate, relational.lt_to_gt, tag = "timeout", reason = "Skipping nonempty input returns no progress and the enclosing producer retries the same input.")]
        start < bytes.len() {
            let mut end = start + (bytes.len() - start).min(limit - pending);
            if limit >= 4 {
                while !piece.is_char_boundary(end) {
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "Removing this retreat repeatedly checks the same non-boundary UTF-8 byte.")]
                    end -= 1;
                }
            }
            // No progress means the pending chunk cannot take the next character.
            let complete = if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Ignoring a full pending chunk prevents its publication and leaves the next character unconsumed.")]
            end == start {
                // #[gamma::skip(literal.bool_flip, tag = "timeout", reason = "A full pending chunk must be published before the unconsumed character can advance.")]
                true
            } else {
                pending += end - start;
                start = end;
                pending == limit
            };
            if
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "Never sealing completed chunks leaves the producer unable to consume the remaining input.")]
            complete {
                // Either way the pending bytes are non-empty.
                publish = self.sealed.push(pending);
                pending = 0;
                // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "publishing after each sealed chunk rather than a bounded batch changes only suspension frequency; the same chunks and bytes are delivered in order")]
                if publish {
                    break;
                }
            }
        }
        let appended = &bytes[first..start];
        if
        // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "an empty slice needs no reservation and put_slice appends zero bytes")]
        !appended.is_empty() {
            if self.buffer.remaining_capacity() < appended.len() {
                self.buffer.reserve(appended.len().max(reserve), memory);
            }
            self.buffer.put_slice(appended);
        }
        (start, publish)
    }

    #[inline]
    fn append_pieces(
        &mut self,
        memory: &(dyn Memory + Sync),
        total: usize,
        pieces: &[&str],
        reserve: usize,
    ) {
        if self.buffer.remaining_capacity() < total {
            self.buffer.reserve(
                total.max(reserve.min(DEFAULT_OUTPUT_CHUNK_SIZE.get())),
                memory,
            );
        }
        if
        // #[gamma::skip(cond.always_false, logical.and_remove_right, relational.le_to_lt, tag = "equivalent", reason = "Falling through to the piece-by-piece loop or coalescing 0/1 pieces within total <= 64 writes the exact same bytes into the already-reserved buffer.")]
        total
            <=
            // #[gamma::skip(literal.int_decrement, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "Lowering the small-batch coalescing threshold only routes more batches through the equivalent piece-by-piece loop without exceeding the 64-byte stack buffer.")]
            64
            &&
            // #[gamma::skip(relational.gt_to_ge, relational.gt_to_lt, tag = "equivalent", reason = "Coalescing 0 or 1 pieces within total <= 64 copies the exact same bytes as the piece-by-piece loop.")]
            pieces.len()
                >
                // #[gamma::skip(literal.int_decrement, literal.int_increment, tag = "equivalent", reason = "Changing the piece-count threshold between 0, 1, and 2 only chooses between identical coalesced and piece-by-piece copies within the 64-byte buffer.")]
                1
        {
            let mut combined = [
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Every byte in combined[..end] is overwritten from pieces before put_slice reads it, so the initial filler value is never observed.")]
                0_u8; 64
            ];
            let mut end = 0;
            for piece in pieces {
                let next = end + piece.len();
                combined[end..next].copy_from_slice(piece.as_bytes());
                end = next;
            }
            self.buffer.put_slice(&combined[..end]);
            return;
        }
        for piece in pieces {
            if
            // #[gamma::skip(cond.always_true, tag = "equivalent", reason = "Putting an empty byte slice does not change the buffer.")]
            !piece.is_empty() {
                self.buffer.put_slice(piece.as_bytes());
            }
        }
    }

    fn take(&mut self) -> Option<BytesView> {
        debug_assert!(
            self.sealed.count == 0,
            "the driver publishes every complete chunk before the pending bytes"
        );
        self.buffer.consume_checked(self.buffer.len())
    }

    fn sealed(&self) -> bool {
        self.sealed.count != 0
    }

    fn next_chunk(&mut self, pending: bool, sealed: &mut bool) -> Option<BytesView> {
        // One consume call moves the view straight into the result, without a copy per branch.
        let chunks = &mut self.sealed;
        let len = if chunks.count != 0 {
            let len = chunks.lengths[chunks.next];
            chunks.next += 1;
            chunks.bytes -= len;
            if chunks.next == chunks.count {
                chunks.count = 0;
                chunks.next = 0;
            }
            *sealed = chunks.count != 0;
            debug_assert!(
                len <= self.buffer.len(),
                "complete chunks are pending bytes"
            );
            len
        } else if pending && !self.buffer.is_empty() {
            self.buffer.len()
        } else {
            return None;
        };
        self.buffer.consume_checked(len)
    }
}

#[derive(Debug)]
pub(super) struct ChunkOutput<B, M>(Arc<SpinCell<B>>, NonZeroUsize, M);

impl<B, M: Copy> Clone for ChunkOutput<B, M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0), self.1, self.2)
    }
}

impl<B: Buffer<M>, M: Copy> ChunkOutput<B, M> {
    pub(super) fn new(buffer: B, memory: M, limit: NonZeroUsize) -> Self {
        Self(Arc::new(SpinCell::new(buffer)), limit, memory)
    }

    pub(super) fn len(&self) -> usize {
        self.0.borrow_mut().len()
    }

    pub(super) fn remaining(&self) -> usize {
        self.1.get() - self.len()
    }

    /// Discard the pending bytes.
    pub(super) fn discard(&self) {
        self.0.borrow_mut().take();
    }

    /// The next complete chunk, or else the pending bytes when `pending` holds and there are any.
    ///
    /// `sealed` reports whether complete chunks remain after the returned chunk.
    #[inline]
    pub(super) fn next_chunk(&self, pending: bool, sealed: &mut bool) -> Option<B::Chunk> {
        self.0.borrow_mut().next_chunk(pending, sealed)
    }

    /// Publish every complete chunk before the producer continues.
    ///
    /// Producers drain before they read more input, so they read it only after the caller reads
    /// the output that precedes it. Like the flush of an owned buffer, it decides when called.
    #[inline]
    pub(super) fn drain(&self) -> Yield {
        Yield(self.0.borrow_mut().sealed())
    }

    /// Append `pieces` when they fit strictly below the chunk limit.
    ///
    /// Strictly below means the append cannot complete a chunk, so the result is exactly what
    /// appending each piece through [`Self::literal`] would produce, without any suspension.
    /// Every caller passes a fixed number of pieces, so inlining unrolls both loops.
    #[expect(
        clippy::inline_always,
        reason = "the per-event fast path; an outlined call costs more than the whole append"
    )]
    #[inline(always)]
    fn try_append(&self, pieces: &[&str]) -> bool {
        let total = pieces.iter().fold(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Overestimating the reservation by one only selects the equivalent split-pieces path sooner.")]
            0_usize,
            |total, piece| total.saturating_add(piece.len()),
        );
        let mut buffer = self.0.borrow_mut();
        let remaining = self.1.get() - buffer.len();
        if total < remaining {
            buffer.append_pieces(self.2, total, pieces, remaining);
            true
        } else {
            false
        }
    }

    /// Append each piece as literal text, in order.
    async fn pieces<const N: usize>(&self, pieces: &[&str; N]) -> Result<(), CanonicalizerError> {
        if !self.try_append(pieces) {
            self.split_pieces(pieces).await;
        }
        Ok(())
    }

    pub(super) async fn literal(&self, text: &str) -> Result<(), CanonicalizerError> {
        let pieces = [text];
        if !self.try_append(&pieces) {
            self.split_pieces(&pieces).await;
        }
        Ok(())
    }

    /// Append `pieces` across chunk boundaries, completing each chunk as it fills.
    async fn split_pieces(&self, pieces: &[&str]) {
        let limit = self.1.get();
        for piece in pieces {
            let mut start = 0;
            while
            // #[gamma::skip(relational.lt_to_le, tag = "timeout", reason = "An exhausted piece cannot advance the output cursor.")]
            start < piece.len() {
                let publish;
                (start, publish) = self.0.borrow_mut().split(self.2, piece, start, limit);
                if publish {
                    Yield(true).await;
                }
            }
        }
    }

    pub(super) async fn open(
        &self,
        prefix: Option<&str>,
        local: &str,
    ) -> Result<(), CanonicalizerError> {
        match prefix {
            Some(prefix) => self.pieces(&["<", prefix, ":", local]).await,
            None => self.pieces(&["<", local]).await,
        }
    }

    pub(super) async fn close(
        &self,
        prefix: Option<&str>,
        local: &str,
    ) -> Result<(), CanonicalizerError> {
        match prefix {
            Some(prefix) => self.pieces(&["</", prefix, ":", local, ">"]).await,
            None => self.pieces(&["</", local, ">"]).await,
        }
    }

    pub(super) async fn namespace(
        &self,
        prefix: Option<&str>,
        uri: &str,
    ) -> Result<(), CanonicalizerError> {
        match prefix {
            Some(prefix) => {
                self.quoted(&[" xmlns", ":", prefix, "=\""], uri, Escape::Attribute)
                    .await
            }
            None => {
                self.quoted(&[" xmlns", "=\""], uri, Escape::Attribute)
                    .await
            }
        }
    }

    pub(super) async fn attribute(
        &self,
        prefix: Option<&str>,
        local: &str,
        value: &str,
    ) -> Result<(), CanonicalizerError> {
        match prefix {
            Some(prefix) => {
                self.quoted(&[" ", prefix, ":", local, "=\""], value, Escape::Attribute)
                    .await
            }
            None => {
                self.quoted(&[" ", local, "=\""], value, Escape::Attribute)
                    .await
            }
        }
    }

    /// Write `head`, then `value` with `escape`, then a closing quote.
    async fn quoted<const N: usize>(
        &self,
        head: &[&str; N],
        value: &str,
        escape: Escape,
    ) -> Result<(), CanonicalizerError> {
        let Some(first) = first_escape(value, 0, escape) else {
            const { assert!(N <= 6, "quoted heads hold at most six pieces") };
            let mut pieces = [
                // #[gamma::skip(literal.str_to_xyzzy, tag = "equivalent", reason = "Every slot inside the emitted 0..N+2 range is overwritten below.")]
                ""; 8];
            pieces[..N].copy_from_slice(head);
            pieces[N] = value;
            pieces[N + 1] = "\"";
            let pieces = &pieces[
                // #[gamma::skip(range.exclusive_to_inclusive, tag = "equivalent", reason = "All callers have N<=5, so the extra eighth-or-earlier slot exists and is an empty string.")]
                ..N +
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All callers have N<=5; the additional slot is in bounds and contains an empty string.")]
                2];
            if !self.try_append(pieces) {
                self.split_pieces(pieces).await;
            }
            return Ok(());
        };
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "pieces only appends or awaits unit-returning split_pieces, then returns Ok")]
        self.pieces(head).await?;
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "write_from propagates only literal and pieces results; both unconditionally return Ok")]
        self.write_from(value, escape, first).await?;
        self.literal("\"").await
    }

    pub(super) async fn comment(&self, value: &str) -> Result<(), CanonicalizerError> {
        self.pieces(&["<!--", value, "-->"]).await
    }

    pub(super) async fn pi(
        &self,
        target: &str,
        data: Option<&str>,
    ) -> Result<(), CanonicalizerError> {
        match data {
            Some(data) => self.pieces(&["<?", target, " ", data, "?>"]).await,
            None => self.pieces(&["<?", target, "?>"]).await,
        }
    }

    pub(super) async fn write(&self, text: &str, escape: Escape) -> Result<(), CanonicalizerError> {
        match first_escape(text, 0, escape) {
            None => self.literal(text).await,
            Some(first) => self.write_from(text, escape, first).await,
        }
    }

    /// Write `text` with `escape`, given the index of its first byte that may need escaping.
    async fn write_from(
        &self,
        text: &str,
        escape: Escape,
        first: usize,
    ) -> Result<(), CanonicalizerError> {
        debug_assert!(
            !matches!(escape, Escape::None),
            "unescaped canonical text has no escape candidates"
        );
        let config = match escape {
            Escape::Attribute => EscapeConfig::C14N_ATTR,
            Escape::Text | Escape::None => EscapeConfig::C14N_TEXT,
        };
        let mut start = 0;
        let mut next = Some(first);
        let mut dense =
            // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "both scanners return the first escape; dense only chooses the search strategy")]
            false;
        while let Some(index) = next {
            if let Some(replacement) = escape_byte(text.as_bytes()[index], config) {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "pieces only appends or awaits split_pieces and unconditionally returns Ok(())")]
                self.pieces(&[&text[start..index], replacement]).await?;
            } else {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "literal only appends or awaits split_pieces and unconditionally returns Ok(())")]
                self.literal(&text[start..=index]).await?;
            }
            start = index + 1;
            next = if
            // #[gamma::skip(cond.always_false, cond.always_true, cond.negate, tag = "equivalent", reason = "the bounded linear scan followed by first_escape returns the same first matching byte as first_escape alone")]
            dense {
                let bytes = &text.as_bytes()[start..];
                let inspected = bytes.len().min(
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_one, literal.int_to_zero, tag = "equivalent", reason = "every scanned prefix is bounded by bytes.len; first_escape resumes at its end, including the zero-length prefix")]
                    16,
                );
                bytes[..inspected]
                    .iter()
                    .position(|&byte| escape_byte(byte, config).is_some())
                    .map(|offset| start + offset)
                    .or_else(|| first_escape(text, start + inspected, escape))
            } else {
                first_escape(text, start, escape)
            };
            // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Dense and sparse searches return the identical next escape; only scanning strategy changes.")]
            dense =
                // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "Dense and sparse searches return the identical next escape.")]
                next.is_some_and(|next|
                    // #[gamma::skip(arith.sub_to_add, arith.sub_to_div, relational.lt_to_gt, relational.lt_to_le, tag = "equivalent", reason = "This only selects equivalent escape-search strategies; start is nonzero and both offsets are bounded by str length.")]
                    next - start <
                    // #[gamma::skip(literal.int_decrement, literal.int_increment, literal.int_to_zero, literal.int_to_one, tag = "equivalent", reason = "Changing this threshold only selects between equivalent escape-search strategies.")]
                    8);
        }
        self.literal(&text[start..]).await
    }
}

/// Yields once while it holds `true`, so the driver can publish the pending chunks.
#[must_use = "a producer must await the yield for the driver to publish"]
pub(super) struct Yield(bool);

impl Future for Yield {
    type Output = ();

    #[inline]
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if mem::take(&mut self.0) {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

/// The index of the first byte at or after `start` that `escape` may replace.
#[inline]
fn first_escape(text: &str, start: usize, escape: Escape) -> Option<usize> {
    let rest = &text.as_bytes()[start..];
    let relative = match escape {
        Escape::None => None,
        Escape::Text => first_c14n_text_escape(rest),
        Escape::Attribute => first_attr_escape(rest),
    };
    relative.map(|relative| start + relative)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "test assertions")]

    use super::{Buffer, DEFAULT_OUTPUT_CHUNK_SIZE, OwnedBuffer};
    #[cfg(feature = "std")]
    use alloc::boxed::Box;
    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;
    use bytesbuf::{
        BytesBuf,
        mem::{Memory, testing::FixedBlockMemory},
    };
    use core::num::NonZeroU32;
    use core::num::NonZeroUsize;
    use core::str;

    #[test]
    fn tiny_collected_chunks_preserve_the_final_partial_piece_without_reading_past_it() {
        let piece = "abcde";
        for limit in 1..=3 {
            let mut cursor = 0;
            let mut output = Vec::new();
            while cursor < piece.len() {
                let mut chunk = Vec::new();
                let (next, _) = Buffer::split(&mut chunk, (), piece, cursor, limit);
                assert!(next > cursor);
                assert!(chunk.len() <= limit);
                output.extend_from_slice(&chunk);
                cursor = next;
            }
            assert_eq!(output, piece.as_bytes());
        }
    }
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[cfg(feature = "std")]
    #[test]
    fn canonical_small_piece_batches_avoid_split_copy_and_reserve_the_entire_batch_once() {
        use crate::dom::campaign_work::{self, Work};
        let output = super::ChunkOutput::new(Vec::new(), (), NonZeroUsize::new(4096).unwrap());
        let sink = output.clone();
        let (chunks, work) = campaign_work::observe(|| {
            let future = Box::pin(async move {
                sink.pieces(&["<", "r", ">"]).await?;
                sink.literal("text").await?;
                sink.quoted(
                    &[" a=\""],
                    "value",
                    crate::c14n::serializer::Escape::Attribute,
                )
                .await?;
                Ok(())
            });
            crate::c14n::chunk_driver::Driver::new(future, output)
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        });
        assert_eq!(chunks.concat(), b"<r>text a=\"value\"");
        assert!(!work.contains_key(&Work::CanonicalSplitCopy));
        let piece = "x".repeat(1024);
        let pieces = [piece.as_str(); 17];
        let mut bytes = Vec::new();
        let ((), work) = campaign_work::observe(|| {
            Buffer::append_pieces(
                &mut bytes,
                (),
                pieces.iter().map(|piece| piece.len()).sum(),
                &pieces,
                0,
            );
        });
        assert_eq!(bytes.len(), 17 * 1024);
        assert!(!work.contains_key(&Work::CanonicalBufferGrowth));
    }

    #[test]
    fn vector_chunks_progress_at_tiny_limits_and_unicode_boundaries() {
        for (piece, start, limit, expected, sealed) in [
            ("éx", 0, 1, &b"\xc3"[..], true),
            ("éx", 0, 2, &b"\xc3\xa9"[..], true),
            ("€x", 0, 3, &b"\xe2\x82\xac"[..], true),
            ("😀", 0, 3, &b"\xf0\x9f\x98"[..], true),
            ("a€z", 1, 4, &b"\xe2\x82\xacz"[..], true),
            ("abc", 1, 8, &b"bc"[..], false),
        ] {
            let mut bytes = Vec::new();
            let (end, full) = Buffer::split(&mut bytes, (), piece, start, limit);
            assert_eq!(bytes, expected);
            assert_eq!(end, start + expected.len());
            assert_eq!(full, sealed);
        }
        let mut bytes = vec![b'a', b'b'];
        let (end, sealed) = Buffer::split(&mut bytes, (), "€x", 0, 4);
        assert_eq!(end, 0);
        assert!(sealed);
        assert_eq!(bytes, b"ab");
    }

    #[derive(Debug)]
    struct BoundedMemory {
        inner: FixedBlockMemory,
        requests: AtomicUsize,
    }

    impl BoundedMemory {
        fn new() -> Self {
            Self {
                inner: FixedBlockMemory::new(NonZeroU32::new(7).unwrap()),
                requests: AtomicUsize::new(0),
            }
        }
    }

    impl Memory for BoundedMemory {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            assert!(
                min_bytes <= DEFAULT_OUTPUT_CHUNK_SIZE.get(),
                "unbounded output reservation: {min_bytes}"
            );
            self.requests.fetch_add(1, Ordering::Relaxed);
            self.inner.reserve(min_bytes)
        }
    }

    #[test]
    fn large_chunk_limits_still_use_bounded_memory_reservations() {
        let memory = BoundedMemory::new();
        let mut buffer = OwnedBuffer::new();
        Buffer::append_pieces(&mut buffer, &memory as &(dyn Memory + Sync), 1, &["x"], 1);
        let spare = buffer.buffer.remaining_capacity();
        let filling = "x".repeat(spare);
        Buffer::append_pieces(
            &mut buffer,
            &memory as &(dyn Memory + Sync),
            spare,
            &[&filling],
            0,
        );
        assert_eq!(buffer.buffer.remaining_capacity(), 0);
        let (end, _) = Buffer::split(
            &mut buffer,
            &memory as &(dyn Memory + Sync),
            "y",
            0,
            usize::MAX,
        );
        assert_eq!(end, 1);
        let mut bytes = Vec::new();
        let mut chunk = Buffer::take(&mut buffer).unwrap();
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(&bytes[..=spare], "x".repeat(spare + 1).as_bytes());
        assert_eq!(&bytes[spare + 1..], b"y");
    }

    #[test]
    fn an_exactly_fitting_piece_does_not_request_more_caller_memory() {
        let memory = BoundedMemory::new();
        let mut buffer = OwnedBuffer::new();
        Buffer::append_pieces(&mut buffer, &memory as &(dyn Memory + Sync), 1, &["x"], 1);
        let spare = buffer.buffer.remaining_capacity();
        assert!(spare != 0 && spare + 2 <= DEFAULT_OUTPUT_CHUNK_SIZE.get());
        let fitting = "y".repeat(spare);
        let before = memory.requests.load(Ordering::Relaxed);
        let (end, _) = Buffer::split(
            &mut buffer,
            &memory as &(dyn Memory + Sync),
            &fitting,
            0,
            spare + 2,
        );
        assert_eq!(end, fitting.len());
        assert_eq!(memory.requests.load(Ordering::Relaxed), before);
        let mut bytes = Vec::new();
        let mut chunk = Buffer::take(&mut buffer).unwrap();
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(bytes, format!("x{fitting}").as_bytes());
    }

    #[test]
    fn markup_fragments_keep_order_at_the_small_batch_boundary() {
        let memory = BoundedMemory::new();
        for total in [63, 64, 65] {
            let mut buffer = OwnedBuffer::new();
            Buffer::append_pieces(
                &mut buffer,
                &memory as &(dyn Memory + Sync),
                6,
                &["prefix"],
                6,
            );
            let filling = "x".repeat(total - 4);
            Buffer::append_pieces(
                &mut buffer,
                &memory as &(dyn Memory + Sync),
                total,
                &["", "<", "é", &filling, ">", ""],
                total,
            );
            let mut bytes = Vec::new();
            Buffer::take(&mut buffer)
                .unwrap()
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
            assert_eq!(bytes, format!("prefix<é{filling}>").as_bytes());
        }
    }

    #[test]
    fn append_reserves_the_batch_hint_once_and_reuses_sufficient_capacity() {
        let memory = BoundedMemory {
            inner: FixedBlockMemory::new(NonZeroU32::new(1).unwrap()),
            requests: AtomicUsize::new(0),
        };
        let mut buffer = OwnedBuffer::new();
        let reserve = DEFAULT_OUTPUT_CHUNK_SIZE.get();
        Buffer::append_pieces(
            &mut buffer,
            &memory as &(dyn Memory + Sync),
            1,
            &["x"],
            reserve,
        );
        assert_eq!(memory.requests.load(Ordering::Relaxed), 1);
        assert_eq!(buffer.buffer.remaining_capacity(), reserve - 1);
        let fitting = "y".repeat(reserve - 1);
        Buffer::append_pieces(
            &mut buffer,
            &memory as &(dyn Memory + Sync),
            fitting.len(),
            &[&fitting],
            reserve * 2,
        );
        assert_eq!(memory.requests.load(Ordering::Relaxed), 1);
        let mut bytes = Vec::new();
        Buffer::take(&mut buffer)
            .unwrap()
            .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(bytes, format!("x{fitting}").as_bytes());
    }

    #[test]
    fn four_byte_chunk_limits_do_not_split_a_two_byte_character() {
        let mut collecting = Vec::<u8>::new();
        assert_eq!(
            Buffer::split(&mut collecting, (), "aaa\u{e9}", 0, 4),
            (3, true)
        );
        assert_eq!(Buffer::take(&mut collecting).unwrap(), b"aaa");
        assert_eq!(
            Buffer::split(&mut collecting, (), "aaa\u{e9}", 3, 4),
            (5, false)
        );
        assert_eq!(Buffer::take(&mut collecting).unwrap(), "\u{e9}".as_bytes());

        let memory = BoundedMemory::new();
        let mut buffer = OwnedBuffer::new();
        let mut start = 0;
        let mut bytes = Vec::new();
        let mut sealed = false;
        while start < "aaa\u{e9}".len() {
            start = Buffer::split(
                &mut buffer,
                &memory as &(dyn Memory + Sync),
                "aaa\u{e9}",
                start,
                4,
            )
            .0;
            while let Some(mut chunk) = Buffer::next_chunk(&mut buffer, false, &mut sealed) {
                let mut piece = Vec::new();
                chunk.consume_all_slices(|slice| piece.extend_from_slice(slice));
                assert!(str::from_utf8(&piece).is_ok(), "split character");
                bytes.extend_from_slice(&piece);
            }
        }
        let mut chunk = Buffer::next_chunk(&mut buffer, true, &mut sealed).unwrap();
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(bytes, "aaa\u{e9}".as_bytes());
    }

    #[test]
    fn collecting_buffer_publishes_each_chunk_as_it_fills() {
        let mut buffer = Vec::<u8>::new();
        assert_eq!(
            Buffer::split(&mut buffer, (), "skipbody", 4, 16),
            (8, false)
        );
        Buffer::append_pieces(&mut buffer, (), 3, &["<", "x", ">"], usize::MAX);
        assert!(!Buffer::sealed(&buffer));
        let mut sealed = false;
        assert_eq!(Buffer::next_chunk(&mut buffer, false, &mut sealed), None);
        assert_eq!(
            Buffer::next_chunk(&mut buffer, true, &mut sealed),
            Some(b"body<x>".to_vec())
        );
        assert_eq!(Buffer::next_chunk(&mut buffer, true, &mut sealed), None);
        assert_eq!(Buffer::take(&mut buffer), Some(Vec::new()));

        assert_eq!(Buffer::split(&mut buffer, (), "abcdef", 0, 4), (4, true));
        assert_eq!(Buffer::take(&mut buffer), Some(b"abcd".to_vec()));
        assert_eq!(Buffer::split(&mut buffer, (), "ab", 0, 2), (2, true));
        assert_eq!(Buffer::take(&mut buffer), Some(b"ab".to_vec()));
        Buffer::append_pieces(&mut buffer, (), 2, &["ab"], usize::MAX);
        assert_eq!(
            Buffer::split(&mut buffer, (), "\u{e9}\u{e9}", 0, 4),
            (2, true)
        );
        assert_eq!(
            Buffer::take(&mut buffer),
            Some("ab\u{e9}".as_bytes().to_vec())
        );
        assert_eq!(
            Buffer::split(&mut buffer, (), "\u{1f600}", 0, 5),
            (4, false)
        );
        assert_eq!(Buffer::split(&mut buffer, (), "\u{e9}", 0, 5), (0, true));
        assert_eq!(
            Buffer::take(&mut buffer),
            Some("\u{1f600}".as_bytes().to_vec())
        );
    }

    #[test]
    fn sealing_stops_at_either_the_byte_budget_or_the_chunk_count() {
        let mut buffer = OwnedBuffer::new();
        assert!(!buffer.sealed.push(512));
        assert!(
            buffer.sealed.push(512),
            "the exact byte ceiling must suspend"
        );
        let mut buffer = OwnedBuffer::new();
        for index in 0..super::SEALED_CHUNKS {
            assert_eq!(buffer.sealed.push(1), index + 1 == super::SEALED_CHUNKS);
        }
    }

    #[test]
    fn flushing_sealed_chunks_publishes_the_short_tail_once() {
        let memory = BoundedMemory::new();
        let mut buffer = OwnedBuffer::new();
        let text = "abcdefghijklmnopqrstuvw";
        assert_eq!(
            Buffer::split(&mut buffer, &memory as &(dyn Memory + Sync), text, 0, 8),
            (text.len(), false),
        );
        assert!(buffer.flush(), "sealed output requires publication");
        let mut sealed = true;
        let mut pieces = Vec::new();
        while let Some(mut chunk) = Buffer::next_chunk(&mut buffer, false, &mut sealed) {
            let mut bytes = Vec::new();
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            pieces.push(bytes);
        }
        assert_eq!(
            pieces,
            [
                b"abcdefgh".to_vec(),
                b"ijklmnop".to_vec(),
                b"qrstuvw".to_vec()
            ]
        );
        assert!(!sealed);
        assert!(!buffer.flush());
        assert!(Buffer::next_chunk(&mut buffer, true, &mut sealed).is_none());
    }

    #[test]
    fn offset_vector_writes_append_only_the_unconsumed_suffix() {
        let mut buffer = b"head".to_vec();
        assert_eq!(
            Buffer::split(&mut buffer, (), "skip-tail", 5, 64),
            (9, false)
        );
        assert_eq!(buffer, b"headtail");
        assert_eq!(Buffer::len(&buffer), 8);
        let output = super::ChunkOutput::new(buffer, (), NonZeroUsize::new(64).unwrap());
        assert_eq!(output.len(), 8);
        assert_eq!(output.remaining(), 56);
    }
}
