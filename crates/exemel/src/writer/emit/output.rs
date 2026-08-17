use alloc::vec::Vec;
use core::fmt::Debug;

pub(crate) trait Output: Debug {
    const COALESCE_MARKUP: bool = false;

    fn len(&self) -> usize;
    fn capacity(&self) -> usize;
    fn reserve_exact(&mut self, additional: usize);
    fn extend_from_slice(&mut self, bytes: &[u8]);

    fn extend_from_slices(&mut self, parts: &[&[u8]]) {
        for part in parts {
            self.extend_from_slice(part);
        }
    }

    fn push(&mut self, byte: u8) {
        self.extend_from_slice(&[byte]);
    }
}

impl Output for Vec<u8> {
    const COALESCE_MARKUP: bool = true;

    fn len(&self) -> usize {
        self.len()
    }

    fn capacity(&self) -> usize {
        // #[gamma::skip(expr.increment, tag="equivalent", reason="A Vec<u8> allocation is bounded by isize::MAX, so adding one cannot overflow usize. This eager-reservation hint can skip one reservation byte, but every subsequent Vec append independently grows before writing.")]
        self.capacity()
    }

    fn reserve_exact(&mut self, additional: usize) {
        self.reserve_exact(additional);
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }

    fn extend_from_slices(&mut self, parts: &[&[u8]]) {
        // #[gamma::skip(stmt.delete_call, tag = "equivalent", reason = "Dec10:6e37c3f683b4 Each subsequent Vec::extend_from_slice grows for its part as needed. Removing combined preallocation preserves exactly the same ordered bytes.")]
        self.reserve(parts.iter().map(|part| part.len()).sum());
        for part in parts {
            self.extend_from_slice(part);
        }
    }

    fn push(&mut self, byte: u8) {
        self.push(byte);
    }
}
