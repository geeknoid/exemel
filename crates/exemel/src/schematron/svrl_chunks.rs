use alloc::boxed::Box;
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::fmt;
use core::iter::FusedIterator;
use core::num::NonZeroUsize;

use super::svrl::{Part, Pieces};
use super::svrl_serializer::{State, cancelled};
use crate::Result;

/// An iterator yielding owned UTF-8 byte chunks of SVRL output.
///
/// Yields the chunks produced by one SVRL push or by finishing the document.
/// [`SvrlSerializer::push`](super::SvrlSerializer::push) and
/// [`SvrlSerializer::finish`](super::SvrlSerializer::finish) return this iterator. Each chunk
/// is a `BytesView` with at most 65,536 bytes by default, and it can have more than one memory
/// segment. A chunk can split a UTF-8 character or an XML escape. If you join the chunks, you
/// get both back complete. Drain the iterator through `None` before you use the session again.
/// If you drop it before `None`, the session ends. The document is complete only after the
/// operation of `finish` returns `None`.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use core::num::NonZeroUsize;
/// use exemel::schematron::SvrlSerializer;
///
/// let memory = GlobalPool::new();
/// let size = NonZeroUsize::new(10).ok_or("zero")?;
/// let mut joined = Vec::new();
/// for chunk in SvrlSerializer::new(&memory).with_output_chunk_size(size).finish()? {
///     let mut chunk = chunk?;
///     assert!(chunk.len() <= 10);
///     chunk.consume_all_slices(|slice| joined.extend_from_slice(slice));
/// }
/// assert!(String::from_utf8(joined)?.starts_with("<svrl:schematron-output"));
/// # Ok(())
/// # }
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// ```
#[must_use = "exhaust this iterator or dropping it cancels SVRL serialization"]
pub struct SvrlChunks<'a> {
    state: Option<&'a mut State>,
    memory: &'a (dyn Memory + Sync),
    parts: Box<dyn Iterator<Item = Part<'a>> + Send + 'a>,
    pieces: Option<Pieces<'a>>,
    pending: &'a [u8],
    finishing: bool,
    done: bool,
    output_chunk_size: NonZeroUsize,
}

impl fmt::Debug for SvrlChunks<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SvrlChunks")
            .field("finishing", &self.finishing)
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl<'a> SvrlChunks<'a> {
    pub(super) fn new(
        state: Option<&'a mut State>,
        memory: &'a (dyn Memory + Sync),
        parts: Box<dyn Iterator<Item = Part<'a>> + Send + 'a>,
        finishing: bool,
        output_chunk_size: NonZeroUsize,
    ) -> Self {
        Self {
            state,
            memory,
            parts,
            pieces: None,
            pending: &[],
            finishing,
            done: false,
            output_chunk_size,
        }
    }

    fn next_piece(&mut self) -> Option<&'a str> {
        loop {
            if let Some(pieces) = &mut self.pieces
                && let Some(piece) = pieces.next()
            {
                return Some(piece);
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The parts iterator must install its next set of pieces.")]
            self.pieces =
                // #[gamma::skip(option.some_to_none, tag = "timeout", reason = "Discarding every set of pieces prevents output progress.")]
                Some(self.parts.next()?.pieces(false));
        }
    }
}

impl Iterator for SvrlChunks<'_> {
    type Item = Result<BytesView>;

    fn next(&mut self) -> Option<Self::Item> {
        if
        // #[gamma::skip(cond.always_false, tag = "equivalent", reason = "All constructors supply fused document_parts iterators. Once exhausted, their exhausted Pieces and parts keep returning None without allocating; revisiting that state returns the same None and leaves done true.")]
        self.done {
            return None;
        }
        let mut buffer = BytesBuf::new();
        while
        // #[gamma::skip(relational.lt_to_le, tag = "timeout", reason = "A full buffer leaves zero space and cannot advance pending output.")]
        buffer.len() < self.output_chunk_size.get() {
            if
            // #[gamma::skip(cond.always_false, cond.negate, tag = "timeout", reason = "Pending output must be replenished before copying.")]
            self.pending.is_empty() {
                let Some(piece) = self.next_piece() else {
                    // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "Exhausted output must terminate chunk generation.")]
                    break;
                };
                self.pending = piece.as_bytes();
            }
            let count = self
                .pending
                .len()
                .min(self.output_chunk_size.get() - buffer.len());
            if buffer.remaining_capacity() < count {
                buffer.reserve(self.output_chunk_size.get(), self.memory);
            }
            buffer.put_slice(&self.pending[..count]);
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "Copied bytes must be removed from pending output.")]
            self.pending = &self.pending[count..];
        }
        if buffer.is_empty() {
            self.done = true;
            if let Some(state) = &mut self.state {
                // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "SvrlSerializer::operation lends its state only after matching Ready. Exclusive borrowing prevents any other state write during this operation, and Drop cannot set Failed once done is true.")]
                **state = State::Ready;
            }
            None
        } else {
            Some(Ok(buffer.consume_all()))
        }
    }
}

impl FusedIterator for SvrlChunks<'_> {}

impl Drop for SvrlChunks<'_> {
    fn drop(&mut self) {
        if !self.done
            && let Some(state) = &mut self.state
        {
            **state = State::Failed(cancelled());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ValidationMessage;
    use super::*;
    use alloc::format;
    use alloc::vec;
    use alloc::vec::Vec;
    use bytesbuf::mem::testing::FixedBlockMemory;
    use core::iter;
    use core::num::NonZeroU32;
    use core::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountedMemory {
        inner: FixedBlockMemory,
        requests: AtomicUsize,
    }

    impl Memory for CountedMemory {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            self.requests.fetch_add(1, Ordering::Relaxed);
            self.inner.reserve(min_bytes)
        }
    }

    fn memory() -> CountedMemory {
        CountedMemory {
            inner: FixedBlockMemory::new(NonZeroU32::new(1).expect("positive block")),
            requests: AtomicUsize::new(0),
        }
    }

    #[test]
    fn serializer_debug_distinguishes_new_started_and_cancelled_output() {
        let memory = memory();
        let mut serializer = super::super::SvrlSerializer::new(&memory);
        let initial = format!("{serializer:?}");
        assert!(initial.contains("started: false"), "{initial}");
        assert!(initial.contains("failed: false"), "{initial}");
        let message = ValidationMessage::new(
            super::super::MessageKind::Assert,
            None,
            None,
            "false()".into(),
            "/".into(),
            "finding".into(),
            vec![],
            vec![],
        );
        {
            let mut chunks = serializer.push(&message).expect("finding output");
            chunks
                .next()
                .expect("first output chunk")
                .expect("serialized finding")
        };
        let cancelled = format!("{serializer:?}");
        assert!(cancelled.contains("started: true"), "{cancelled}");
        assert!(cancelled.contains("failed: true"), "{cancelled}");
        serializer
            .push(&message)
            .expect_err("dropping undrained output cancels serialization");
    }

    #[test]
    fn exact_remaining_capacity_does_not_allocate_another_block() {
        let memory = memory();
        let mut chunks = SvrlChunks::new(
            None,
            &memory,
            Box::new([Part::Literal("a"), Part::Literal("bcd")].into_iter()),
            false,
            NonZeroUsize::new(4).expect("positive limit"),
        );
        let mut bytes = Vec::new();
        chunks
            .next()
            .expect("one chunk")
            .expect("successful output")
            .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        assert_eq!(bytes, b"abcd");
        assert_eq!(memory.requests.load(Ordering::Relaxed), 1);
        assert!(chunks.next().is_none());
    }

    #[test]
    fn xml10_output_keeps_legal_line_end_characters_and_reports_completion() {
        let memory = memory();
        let mut chunks = SvrlChunks::new(
            None,
            &memory,
            Box::new(iter::once(Part::Text("\u{85}\u{2028}"))),
            false,
            NonZeroUsize::new(16).expect("positive limit"),
        );
        let initial = format!("{chunks:?}");
        assert!(initial.contains("finishing: false"), "{initial}");
        assert!(initial.contains("done: false"), "{initial}");
        let mut bytes = Vec::new();
        for chunk in chunks.by_ref() {
            chunk
                .expect("successful output")
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, "\u{85}\u{2028}".as_bytes());
        let completed = format!("{chunks:?}");
        assert!(completed.contains("finishing: false"), "{completed}");
        assert!(completed.contains("done: true"), "{completed}");
        assert!(chunks.next().is_none());
    }
}
