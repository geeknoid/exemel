use crate::writer::output_chunk::DEFAULT_OUTPUT_CHUNK_SIZE;
use alloc::vec::Vec;

use alloc::string::String;
use bytesbuf::mem::Memory;
use bytesbuf::{BytesBuf, BytesView};
use core::num::NonZeroUsize;

#[expect(
    clippy::large_enum_variant,
    reason = "inline output buffers avoid another allocation per writer"
)]
pub(super) enum OutputBuffer<'a> {
    Eager(String),
    Chunked {
        bytes: BytesBuf,
        memory: &'a (dyn Memory + Sync),
    },
}

impl<'a> OutputBuffer<'a> {
    pub(super) fn eager() -> Self {
        Self::Eager(String::new())
    }

    pub(super) fn chunked(memory: &'a (dyn Memory + Sync)) -> Self {
        Self::Chunked {
            bytes: BytesBuf::new(),
            memory,
        }
    }

    pub(super) fn empty_like(&self) -> Self {
        match self {
            Self::Eager(_) => Self::eager(),
            Self::Chunked { memory, .. } => Self::chunked(*memory),
        }
    }

    pub(super) fn push_str(&mut self, value: &str) {
        match self {
            Self::Eager(text) => text.push_str(value),
            Self::Chunked { bytes, memory } => {
                bytes.reserve(value.len(), *memory);
                bytes.put_slice(value.as_bytes());
            }
        }
    }

    pub(super) fn push(&mut self, value: char) {
        self.push_str(value.encode_utf8(&mut [0; 4]));
    }

    pub(super) fn len(&self) -> usize {
        match self {
            Self::Eager(text) => text.len(),
            Self::Chunked { bytes, .. } => bytes.len(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[expect(clippy::panic, reason = "only eager writers materialize strings")]
    pub(super) fn as_str(&self) -> &str {
        match self {
            Self::Eager(text) => text,
            Self::Chunked { .. } => panic!("chunked output cannot be materialized as a string"),
        }
    }

    #[expect(clippy::panic, reason = "only eager writers materialize strings")]
    pub(super) fn into_string(self) -> String {
        match self {
            Self::Eager(text) => text,
            Self::Chunked { .. } => panic!("chunked output cannot be materialized as a string"),
        }
    }

    pub(super) fn consume(&mut self, limit: NonZeroUsize) -> Option<BytesView> {
        match self {
            Self::Chunked { bytes, .. } if
                // #[gamma::skip(match_guard.always_true, match_guard.negate, unary.remove_not, tag = "timeout", reason = "Returning empty chunks from exhausted output makes the consumer poll indefinitely.")]
                !bytes.is_empty() => {
                Some(bytes.consume(bytes.len().min(limit.get())))
            }
            Self::Chunked { .. } => None,
            Self::Eager(_) => self.take_eager_chunk().map(BytesView::from),
        }
    }

    #[expect(clippy::panic, reason = "only eager writers extract copied chunks")]
    pub(super) fn take_eager_chunk(&mut self) -> Option<Vec<u8>> {
        match self {
            Self::Eager(text) if
                // #[gamma::skip(match_guard.always_true, match_guard.negate, unary.remove_not, tag = "timeout", reason = "Returning empty chunks from exhausted output makes the consumer poll indefinitely.")]
                !text.is_empty() => {
                let mut end = text.len().min(DEFAULT_OUTPUT_CHUNK_SIZE.get());
                while !text.is_char_boundary(end) {
                    // #[gamma::skip(stmt.delete_assign, literal.int_decrement, tag = "timeout", reason = "The boundary scan must retreat until it reaches a UTF-8 scalar boundary.")]
                    end -= 1;
                }
                Some(text.drain(..end).collect::<String>().into_bytes())
            }
            Self::Eager(_) =>
                // #[gamma::skip(option.none_to_some, tag = "timeout", reason = "Exhausted output must terminate rather than repeatedly yield an empty chunk.")]
                None,
            Self::Chunked { .. } => panic!("owned chunks must not be copied on extraction"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OutputBuffer;
    use bytesbuf::mem::GlobalPool;

    #[test]
    #[should_panic(expected = "chunked output cannot be materialized as a string")]
    fn chunked_output_has_no_string_view() {
        let memory = GlobalPool::new();
        let _ = OutputBuffer::chunked(&memory).as_str();
    }

    #[test]
    #[should_panic(expected = "chunked output cannot be materialized as a string")]
    fn chunked_output_does_not_convert_into_a_string() {
        let memory = GlobalPool::new();
        let _ = OutputBuffer::chunked(&memory).into_string();
    }

    #[test]
    #[should_panic(expected = "owned chunks must not be copied on extraction")]
    fn chunked_output_does_not_copy_eager_chunks() {
        let memory = GlobalPool::new();
        let _ = OutputBuffer::chunked(&memory).take_eager_chunk();
    }
}
