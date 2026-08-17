//! Invalid pending-output consumption.

use core::error::Error;
use core::fmt;

/// A caller reported consuming more bytes than the producer has pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingBytesError;

impl fmt::Display for PendingBytesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("consumed more bytes than are pending")
    }
}

impl Error for PendingBytesError {}
