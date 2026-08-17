use super::Error as SerializationError;
use crate::{Error, ErrorCategory};
use core::{error, fmt};
#[cfg(feature = "std")]
use std::io;

/// An error that occurs when the library writes a Rust value as XML to a destination that you supply.
///
/// The error tells you whether the mapping or the destination failed.
/// [`ToXmlEvents::to_chunks`](super::ToXmlEvents::to_chunks) returns it, for example.
/// The `Display` text and the source are those of the wrapped error.
///
/// # Examples
///
/// The destination rejects the output:
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::ToXmlEvents;
///
/// let memory = bytesbuf::mem::GlobalPool::new();
/// let result = 42_u32.to_chunks(XmlName::new("count"), &memory, |_chunk| Err("disk full"));
/// let error = result.err().ok_or("expected an error")?;
/// assert!(error.is_sink());
/// assert_eq!(error.sink_error(), Some(&"disk full"));
/// assert!(error.encoding_error().is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
pub enum StreamWriteError<E> {
    /// The mapping or the XML writer failed before the output reached the destination.
    Encode(SerializationError),
    /// The destination failed. The variant keeps the error of the destination unchanged.
    Sink(E),
}

impl<E> From<SerializationError> for StreamWriteError<E> {
    fn from(error: SerializationError) -> Self {
        Self::Encode(error)
    }
}

impl<E> StreamWriteError<E> {
    /// Returns `true` if the destination rejected the output.
    #[must_use]
    pub const fn is_sink(&self) -> bool {
        matches!(self, Self::Sink(_))
    }

    /// Returns the error of the destination, or `None` if the mapping failed.
    #[must_use]
    pub const fn sink_error(&self) -> Option<&E> {
        match self {
            Self::Sink(error) => Some(error),
            Self::Encode(_) => None,
        }
    }

    /// Returns the mapping or writer error, or `None` if the destination failed.
    #[must_use]
    pub const fn encoding_error(&self) -> Option<&SerializationError> {
        match self {
            Self::Encode(error) => Some(error),
            Self::Sink(_) => None,
        }
    }
}

impl StreamWriteError<Error> {
    /// Returns the category of the mapping error or of the library error from the destination.
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::Sink(error) => error.category(),
            Self::Encode(error) => error.category(),
        }
    }
}

#[cfg(feature = "std")]
impl StreamWriteError<io::Error> {
    /// Returns the category of the error.
    ///
    /// An I/O error that wraps a library [`Error`](crate::Error) has the category of that error.
    /// Any other I/O error has the category `Io`.
    #[must_use]
    pub fn category(&self) -> ErrorCategory {
        match self {
            Self::Encode(error) => error.category(),
            Self::Sink(error) => error
                .get_ref()
                .and_then(|cause| cause.downcast_ref::<Error>())
                .map_or(ErrorCategory::Io, Error::category),
        }
    }
}

impl<E: fmt::Display> fmt::Display for StreamWriteError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sink(error) => error.fmt(f),
            Self::Encode(error) => error.fmt(f),
        }
    }
}

impl<E: error::Error + 'static> error::Error for StreamWriteError<E> {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Sink(error) => error.source(),
            Self::Encode(error) => error.source(),
        }
    }
}
