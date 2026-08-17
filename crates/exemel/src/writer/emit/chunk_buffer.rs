use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::num::NonZeroUsize;

use super::output::Output;

/// The size of the inline buffer that gathers small writes before they reach the pooled buffer.
const STAGE: usize = 256;

/// Pooled output that gathers the many small markup writes of a document into an inline buffer, so
/// the pooled buffer sees one append per [`STAGE`] bytes rather than one per name or delimiter.
#[derive(Debug)]
pub(crate) struct ChunkBuffer<'a> {
    bytes: BytesBuf,
    memory: &'a (dyn Memory + Sync),
    chunk_size: NonZeroUsize,
    staged: [u8; STAGE],
    /// The number of bytes of `staged` written but not yet appended to `bytes`.
    staged_len: usize,
}

impl<'a> ChunkBuffer<'a> {
    pub(crate) fn new(memory: &'a (dyn Memory + Sync), chunk_size: NonZeroUsize) -> Self {
        Self {
            bytes: BytesBuf::new(),
            memory,
            chunk_size,
            staged: [
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Dec10:2d7518c8f1ca The initial inline stage is logically empty. All bytes become visible only after a slice copy overwrites them and advances staged_len; initial zero versus one bytes are unobserved.")]
            0; STAGE],
            staged_len: 0,
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "construct pooled views directly in the destination adapter"
    )]
    #[inline(always)]
    pub(crate) fn take(&mut self, limit: NonZeroUsize) -> Option<BytesView> {
        self.flush_staged();
        (!self.bytes.is_empty()).then(|| self.bytes.consume(self.bytes.len().min(limit.get())))
    }

    #[inline]
    fn ensure_capacity(&mut self, len: usize) {
        if
        // #[gamma::skip(cond.always_true, relational.lt_to_le, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 96989ccc480b 684b00172f89.")]
        self.bytes.remaining_capacity() < len {
            let additional = len.max(self.bytes.len()).max(self.chunk_size.get());
            self.bytes.reserve(additional, self.memory);
        }
    }

    fn flush_staged(&mut self) {
        if
        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 6c980ced8a9c d4ebcbcd1990.")]
        self.staged_len > 0 {
            self.ensure_capacity(self.staged_len);
            self.bytes.put_slice(&self.staged[..self.staged_len]);
            // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "written by cargo gamma suppress 2026-12-21")]
            self.staged_len = 0;
        }
    }

    /// Append `bytes`, which do not fit in the free part of the inline buffer.
    #[inline(never)]
    fn extend_unstaged(&mut self, bytes: &[u8]) {
        self.flush_staged();
        if
        // #[gamma::skip(cond.always_false, relational.lt_to_le, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 2e1493a847b4 a8eae85bb4b0.")]
        bytes.len() < STAGE {
            self.staged[..bytes.len()].copy_from_slice(bytes);
            self.staged_len = bytes.len();
        } else {
            self.ensure_capacity(
                // #[gamma::skip(expr.increment, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 886e18554ca0.")]
                bytes.len(),
            );
            self.bytes.put_slice(bytes);
        }
    }
}

impl Output for ChunkBuffer<'_> {
    const COALESCE_MARKUP: bool = true;

    fn len(&self) -> usize {
        self.bytes.len() + self.staged_len
    }

    fn capacity(&self) -> usize {
        // #[gamma::skip(expr.increment, tag="equivalent", reason="Held output, its free pooled storage, and the inline stage occupy distinct live allocations and leave room for their metadata, so this sum is below usize::MAX. An extra hinted byte only delays eager reservation; appends independently ensure their actual capacity.")]
        self.len().saturating_add(self.bytes.remaining_capacity())
    }

    fn reserve_exact(&mut self, additional: usize) {
        self.bytes.reserve(additional, self.memory);
    }

    #[inline]
    fn extend_from_slice(&mut self, bytes: &[u8]) {
        let end = self.staged_len + bytes.len();
        if let Some(staged) = self.staged.get_mut(self.staged_len..end) {
            staged.copy_from_slice(bytes);
            self.staged_len = end;
        } else {
            self.extend_unstaged(bytes);
        }
    }

    #[expect(
        clippy::inline_always,
        reason = "copy tiny markup fragments straight into the inline buffer"
    )]
    #[inline(always)]
    fn extend_from_slices(&mut self, parts: &[&[u8]]) {
        let len = parts.iter().fold(
            // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 56b774ade6ca.")]
            0usize,
            |len, part| len.saturating_add(part.len()),
        );
        if
        // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 1363fa7d8cd8 3653bd4425a8.")]
        len > STAGE - self.staged_len {
            self.flush_staged();
            if
            // #[gamma::skip(cond.always_true, relational.gt_to_ge, tag = "equivalent", reason = "Only eager reservation, stage flushing, or staged-versus-direct append selection changes. All paths append the same bytes in order, and offsets use actual part lengths, not the conservative reservation sum. Campaign: 21999a1e5b9b 223909824086.")]
            len > STAGE {
                self.ensure_capacity(len);
                for part in parts {
                    self.bytes.put_slice(*part);
                }
                return;
            }
        }
        let mut offset = self.staged_len;
        for part in parts {
            self.staged[offset..offset + part.len()].copy_from_slice(part);
            offset += part.len();
        }
        self.staged_len = offset;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;

    #[test]
    fn interrupted_campaign_large_append_reserves_the_last_byte_beyond_remaining_capacity() {
        let memory = bytesbuf::mem::GlobalPool::new();
        for coalesced in [false, true] {
            let mut output = ChunkBuffer::new(
                &memory,
                NonZeroUsize::new(256).expect("campaign fixture must succeed"),
            );
            output.reserve_exact(STAGE);
            let bytes = vec![b'x'; output.bytes.remaining_capacity() + 1];
            if coalesced {
                output.extend_from_slices(&[&bytes]);
            } else {
                output.extend_unstaged(&bytes);
            }
            assert_eq!(output.len(), bytes.len());
            assert_eq!(
                output
                    .take(NonZeroUsize::new(bytes.len()).expect("campaign fixture must succeed"))
                    .expect("campaign fixture must succeed")
                    .to_vec(),
                bytes
            );
            assert!(
                output
                    .take(NonZeroUsize::new(1).expect("campaign fixture must succeed"))
                    .is_none()
            );
        }
    }

    #[test]
    fn fragmented_writes_preserve_staged_and_pooled_bytes_across_chunk_boundaries() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut output = ChunkBuffer::new(&memory, NonZeroUsize::new(9).expect("nonzero"));
        let before_reservation = output.capacity();
        output.reserve_exact(4);
        assert!(output.capacity() > before_reservation);
        assert!(output.capacity() >= 4);
        let a = "a".repeat(120);
        let b = "b".repeat(120);
        output.extend_from_slices(&[a.as_bytes(), b.as_bytes()]);
        output.extend_from_slices(&[b"CCCCCCCCCC", b"DDDDDDDDDD"]);
        let e = "e".repeat(150);
        let f = "f".repeat(150);
        output.extend_from_slices(&[e.as_bytes(), f.as_bytes()]);
        output.push(b'!');
        let expected = format!("{a}{b}CCCCCCCCCCDDDDDDDDDD{e}{f}!");
        assert_eq!(output.len(), expected.len());
        assert!(output.capacity() >= output.len());
        let limit = NonZeroUsize::new(17).expect("nonzero");
        let mut actual = Vec::new();
        while let Some(chunk) = output.take(limit) {
            assert!(!chunk.is_empty());
            assert!(chunk.len() <= limit.get());
            actual.extend(chunk.to_vec());
        }
        assert_eq!(actual, expected.as_bytes());
        assert_eq!(output.take(limit), None);
    }
}
