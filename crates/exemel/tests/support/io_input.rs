//! UTF-16 input that alternates short reads and interruptions.
#![expect(dead_code, reason = "shared fixture APIs vary by test target")]
use std::error::Error;
use std::io::{self, Read};

pub(crate) struct Input {
    pub(crate) bytes: Vec<u8>,
    pub(crate) position: usize,
    interrupted: bool,
    fail_at_end: bool,
}

impl Input {
    pub(crate) fn new(xml: &str) -> Self {
        Self {
            bytes: [0xff, 0xfe]
                .into_iter()
                .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
                .collect(),
            position: 0,
            interrupted: true,
            fail_at_end: false,
        }
    }

    pub(crate) fn failing(xml: &str) -> Self {
        Self {
            fail_at_end: true,
            ..Self::new(xml)
        }
    }
}

impl Read for Input {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.interrupted {
            self.interrupted = false;
            return Err(io::ErrorKind::Interrupted.into());
        }
        if self.position == self.bytes.len() && self.fail_at_end {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "reader failure"));
        }
        let count = buf.len().min(1).min(self.bytes.len() - self.position);
        buf[..count].copy_from_slice(&self.bytes[self.position..self.position + count]);
        self.position += count;
        self.interrupted = true;
        Ok(count)
    }
}

#[track_caller]
pub(crate) fn assert_io_source(mut error: &(dyn Error + 'static)) {
    loop {
        if let Some(error) = error.downcast_ref::<io::Error>() {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            return;
        }
        error = error.source().expect("original I/O error must be retained");
    }
}
