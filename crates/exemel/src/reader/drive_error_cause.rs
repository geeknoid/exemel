//! The original cause of a driving failure.

use alloc::boxed::Box;

use crate::Error;

/// The original parser or sink failure from an event-driving operation.
#[derive(Debug)]
pub(crate) enum DriveErrorCause<E> {
    /// The XML event source failed.
    Parse(Box<Error>),
    /// The event consumer failed.
    Sink(E),
}
