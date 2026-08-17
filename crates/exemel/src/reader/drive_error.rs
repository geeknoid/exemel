//! Typed failures from driving an XML event consumer.

use alloc::boxed::Box;
use core::error;
use core::fmt::{self, Display, Formatter};

use super::DriveErrorCause;
use crate::Error;

/// An error from driving a sink: either a parse error or a sink error.
#[derive(Debug)]
pub(crate) struct DriveError<E> {
    kind: DriveErrorCause<E>,
}

impl<E> DriveError<E> {
    /// Construct an error caused by the parser.
    #[must_use]
    pub(crate) fn parse(error: Error) -> Self {
        Self::new(DriveErrorCause::Parse(Box::new(error)))
    }

    /// Construct an error caused by the sink.
    #[must_use]
    pub(crate) fn sink(error: E) -> Self {
        Self::new(DriveErrorCause::Sink(error))
    }

    fn new(kind: DriveErrorCause<E>) -> Self {
        Self { kind }
    }

    /// Whether the parser failed.
    #[must_use]
    pub(super) const fn is_parse(&self) -> bool {
        matches!(self.kind, DriveErrorCause::Parse(_))
    }

    /// Whether the sink failed.
    #[cfg(test)]
    #[must_use]
    pub(super) const fn is_sink(&self) -> bool {
        matches!(self.kind, DriveErrorCause::Sink(_))
    }

    /// Access the parser error, if any.
    #[cfg(test)]
    #[must_use]
    pub(super) fn parse_error(&self) -> Option<&Error> {
        match &self.kind {
            DriveErrorCause::Parse(error) => Some(error.as_ref()),
            DriveErrorCause::Sink(_) => None,
        }
    }

    /// Access the sink error, if any.
    #[cfg(test)]
    #[must_use]
    pub(super) const fn sink_error(&self) -> Option<&E> {
        match &self.kind {
            DriveErrorCause::Parse(_) => None,
            DriveErrorCause::Sink(error) => Some(error),
        }
    }

    /// Consume the error, retaining its explicitly identified parser or sink cause.
    #[must_use]
    pub(crate) fn into_cause(self) -> DriveErrorCause<E> {
        self.kind
    }
}

impl<E> From<Error> for DriveError<E> {
    fn from(e: Error) -> Self {
        Self::parse(e)
    }
}

impl<E: Display> Display for DriveError<E> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match &self.kind {
            DriveErrorCause::Parse(e) => write!(f, "parse error: {e}"),
            DriveErrorCause::Sink(e) => write!(f, "sink error: {e}"),
        }
    }
}

impl<E: error::Error + 'static> error::Error for DriveError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match &self.kind {
            DriveErrorCause::Parse(e) => Some(e),
            DriveErrorCause::Sink(e) => Some(e),
        }
    }
}
