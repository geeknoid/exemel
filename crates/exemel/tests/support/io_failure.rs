//! I/O sources and destinations that fail on every operation.
#![expect(dead_code, reason = "shared fixture APIs vary by test target")]

use std::io::{self, Read, Write};

pub(crate) struct FailingRead(pub(crate) io::ErrorKind);

impl Read for FailingRead {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(self.0.into())
    }
}

pub(crate) struct FailingWrite {
    write_error: (io::ErrorKind, &'static str),
    flush_error: Option<(io::ErrorKind, &'static str)>,
}

impl FailingWrite {
    pub(crate) fn new(kind: io::ErrorKind, message: &'static str) -> Self {
        Self {
            write_error: (kind, message),
            flush_error: None,
        }
    }

    pub(crate) fn with_flush_error(mut self, kind: io::ErrorKind, message: &'static str) -> Self {
        self.flush_error = Some((kind, message));
        self
    }
}

impl Write for FailingWrite {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(self.write_error.0, self.write_error.1))
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.flush_error {
            Some((kind, message)) => Err(io::Error::new(kind, message)),
            None => Ok(()),
        }
    }
}
