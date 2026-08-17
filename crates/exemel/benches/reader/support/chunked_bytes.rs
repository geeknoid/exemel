use std::io;

pub(super) struct ChunkedBytes<'a> {
    bytes: &'a [u8],
    maximum: usize,
}

impl<'a> ChunkedBytes<'a> {
    pub(super) fn new(bytes: &'a [u8], maximum: usize) -> Self {
        assert!(maximum > 0);
        Self { bytes, maximum }
    }
}

impl io::Read for ChunkedBytes<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = buf.len().min(self.maximum).min(self.bytes.len());
        buf[..count].copy_from_slice(&self.bytes[..count]);
        self.bytes = &self.bytes[count..];
        Ok(count)
    }
}
