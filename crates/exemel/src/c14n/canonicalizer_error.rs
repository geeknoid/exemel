//! Errors from event-stream canonicalization.

use alloc::format;
use alloc::string::FromUtf8Error;
use alloc::sync::Arc;
use core::error::Error as CoreError;
use core::fmt;
#[cfg(feature = "std")]
use std::backtrace::Backtrace;
#[cfg(feature = "std")]
use std::io;

/// The class of a canonicalization error.
///
/// [`CanonicalizerError::kind`] returns it. Each kind has its own cause accessor on the error.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::{CanonicalizationEngine, CanonicalizerErrorKind};
/// use exemel::stream::adapters::StringEventReader;
///
/// let engine = CanonicalizationEngine::builder().build();
/// let memory = GlobalPool::new();
/// let result = engine.canonicalize_reader(StringEventReader::from_str("<a>"), &memory);
/// let error = result.err().ok_or("an unclosed element must fail")?;
/// assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
/// assert!(error.read_error().is_some());
/// # Ok(())
/// # }
/// ```
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CanonicalizerErrorKind {
    /// XML processing failed. This includes reader errors and session-state errors.
    ///
    /// A session-state error is, for example, a cancelled session or input after the end.
    /// [`CanonicalizerError::read_error`] returns the cause.
    Read,
    /// The event sequence is incomplete, unexpected, or mismatched, or it contains an unexpanded entity.
    ///
    /// [`CanonicalizerError::invalid_event_message`] returns the reason.
    /// Session-state failures have the [`Read`](Self::Read) kind.
    /// Use [`CanonicalizerError::category`] to classify them.
    InvalidEvent,
    /// The canonical output contained invalid UTF-8. [`CanonicalizerError::utf8_error`] returns the cause.
    InvalidUtf8,
    /// The output writer failed. `CanonicalizerError::write_error` returns the cause.
    #[cfg(feature = "std")]
    Write,
}

#[derive(Debug)]
enum Cause {
    Read(crate::Error),
    InvalidEvent(&'static str),
    InvalidUtf8(FromUtf8Error),
    #[cfg(feature = "std")]
    Write(io::Error),
}

#[derive(Debug)]
struct Details {
    cause: Cause,
    #[cfg(feature = "std")]
    backtrace: Backtrace,
}

/// An error from reading, checking, or canonicalizing XML.
///
/// Use [`kind`](Self::kind) to classify the error.
/// Use the cause accessors to inspect the original reader, UTF-8, or writer error.
/// A reader or session error is transparent. `Display` prints it, and
/// [`core::error::Error::source`] returns its source.
/// An invalid event prints `invalid XML event stream:` and the reason.
/// A UTF-8 or writer error prints a label, and `source` returns the original error.
/// `Display` never includes the backtrace. With `std`, read it with `backtrace`.
/// Clones share one cause and one backtrace.
/// The `?` operator converts this error into an [`exemel::Error`](crate::Error).
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use bytesbuf::mem::GlobalPool;
/// use exemel::c14n::{CanonicalizationEngine, CanonicalizerErrorKind};
/// use exemel::model::{EventKind, XmlEvent, XmlName};
///
/// let engine = CanonicalizationEngine::builder().build();
/// let memory = GlobalPool::new();
/// let mut session = engine.canonicalize_events(&memory);
/// let end = XmlEvent::end_element(XmlName::new("order"));
/// let mut chunks = session.push(&end)?;
/// let error = chunks.find_map(Result::err).ok_or("an end tag first must fail")?;
/// assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
/// assert_eq!(error.invalid_event_message(), Some("unexpected XML event"));
///
/// let converted = exemel::Error::from(error);
/// assert_eq!(converted.category(), exemel::ErrorCategory::InvalidInput);
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct CanonicalizerError {
    details: Arc<Details>,
}

#[cfg(feature = "std")]
fn capture_backtrace(cause: &Cause, capture: impl FnOnce() -> Backtrace) -> Backtrace {
    if matches!(cause, Cause::Read(_)) {
        Backtrace::disabled()
    } else {
        capture()
    }
}

impl CanonicalizerError {
    fn new(cause: Cause) -> Self {
        #[cfg(feature = "std")]
        let backtrace = capture_backtrace(&cause, Backtrace::capture);
        Self {
            details: Arc::new(Details {
                cause,
                #[cfg(feature = "std")]
                backtrace,
            }),
        }
    }

    /// Returns the backtrace from the original failure.
    ///
    /// `RUST_LIB_BACKTRACE` controls the capture. When it is not set, `RUST_BACKTRACE` controls it.
    /// Clones share the original backtrace.
    /// A reader failure returns the backtrace of the reader error.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn backtrace(&self) -> &Backtrace {
        match &self.details.cause {
            Cause::Read(error) => error.backtrace(),
            _ => &self.details.backtrace,
        }
    }

    /// Returns the processing category that the other XML consumers also use.
    ///
    /// A reader or session error keeps its own category.
    /// An invalid event or invalid UTF-8 gives `InvalidInput`, and a writer error gives `Io`.
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        match &self.details.cause {
            Cause::Read(error) => error.category(),
            Cause::InvalidEvent(_) | Cause::InvalidUtf8(_) => crate::ErrorCategory::InvalidInput,
            #[cfg(feature = "std")]
            Cause::Write(_) => crate::ErrorCategory::Io,
        }
    }

    pub(super) fn invalid_event(message: &'static str) -> Self {
        Self::new(Cause::InvalidEvent(message))
    }

    /// Returns the class of this error.
    #[must_use]
    pub fn kind(&self) -> CanonicalizerErrorKind {
        match &self.details.cause {
            Cause::Read(_) => CanonicalizerErrorKind::Read,
            Cause::InvalidEvent(_) => CanonicalizerErrorKind::InvalidEvent,
            Cause::InvalidUtf8(_) => CanonicalizerErrorKind::InvalidUtf8,
            #[cfg(feature = "std")]
            Cause::Write(_) => CanonicalizerErrorKind::Write,
        }
    }

    /// Returns the original XML-processing error, with its category and position.
    ///
    /// This is `Some` only for the [`Read`](CanonicalizerErrorKind::Read) kind.
    #[must_use]
    pub fn read_error(&self) -> Option<&crate::Error> {
        match &self.details.cause {
            Cause::Read(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the reason that the event sequence was invalid.
    ///
    /// This is `Some` only for the [`InvalidEvent`](CanonicalizerErrorKind::InvalidEvent) kind.
    #[must_use]
    pub fn invalid_event_message(&self) -> Option<&'static str> {
        match &self.details.cause {
            Cause::InvalidEvent(message) => Some(message),
            _ => None,
        }
    }

    /// Returns the original UTF-8 conversion error.
    ///
    /// This is `Some` only for the [`InvalidUtf8`](CanonicalizerErrorKind::InvalidUtf8) kind.
    #[must_use]
    pub fn utf8_error(&self) -> Option<&FromUtf8Error> {
        match &self.details.cause {
            Cause::InvalidUtf8(error) => Some(error),
            _ => None,
        }
    }

    /// Returns the original writer error.
    ///
    /// This is `Some` only for the [`Write`](CanonicalizerErrorKind::Write) kind.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn write_error(&self) -> Option<&io::Error> {
        match &self.details.cause {
            Cause::Write(error) => Some(error),
            _ => None,
        }
    }
}

impl From<CanonicalizerError> for crate::Error {
    /// A reader or session error keeps its own kind, position, and context. Other errors get a
    /// context that names the failure and its cause. The source is the original error.
    fn from(error: CanonicalizerError) -> Self {
        let converted = if let Some(read) = error.read_error() {
            read.clone()
        } else {
            let context = match CoreError::source(&error) {
                Some(cause) => format!("{error}: {cause}"),
                None => format!("{error}"),
            };
            Self::from_category(error.category(), crate::Position::START).with_context(context)
        };
        converted.with_source(error)
    }
}

impl From<crate::Error> for CanonicalizerError {
    fn from(error: crate::Error) -> Self {
        Self::new(Cause::Read(error))
    }
}

impl From<FromUtf8Error> for CanonicalizerError {
    fn from(error: FromUtf8Error) -> Self {
        Self::new(Cause::InvalidUtf8(error))
    }
}

#[cfg(feature = "std")]
impl From<io::Error> for CanonicalizerError {
    fn from(error: io::Error) -> Self {
        Self::new(Cause::Write(error))
    }
}

impl fmt::Display for CanonicalizerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.details.cause {
            Cause::Read(error) => error.fmt(f),
            Cause::InvalidEvent(message) => write!(f, "invalid XML event stream: {message}"),
            Cause::InvalidUtf8(_) => f.write_str("invalid canonical UTF-8"),
            #[cfg(feature = "std")]
            Cause::Write(_) => f.write_str("canonical output failed"),
        }
    }
}

impl CoreError for CanonicalizerError {
    fn source(&self) -> Option<&(dyn CoreError + 'static)> {
        match &self.details.cause {
            Cause::Read(error) => error.source(),
            Cause::InvalidUtf8(error) => Some(error),
            #[cfg(feature = "std")]
            Cause::Write(error) => Some(error),
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    #![expect(clippy::panic, reason = "test assertions")]

    use super::*;
    use alloc::format;
    use alloc::string::String;
    use alloc::string::ToString;
    use alloc::vec;
    use core::ptr;
    use std::backtrace::BacktraceStatus;

    #[test]
    fn reader_causes_never_capture_a_second_backtrace() {
        let reader = Cause::Read(crate::Error::malformed_tag(crate::Position::START));
        let trace = capture_backtrace(&reader, || panic!("reader already owns its backtrace"));
        assert_eq!(trace.status(), BacktraceStatus::Disabled);
        let trace = capture_backtrace(
            &Cause::Write(io::Error::other("write")),
            Backtrace::force_capture,
        );
        assert_eq!(trace.status(), BacktraceStatus::Captured);
    }

    #[test]
    fn captured_writer_backtraces_survive_cloning_and_stay_out_of_display() {
        let error = CanonicalizerError {
            details: Arc::new(Details {
                cause: Cause::Write(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "closed destination",
                )),
                backtrace: Backtrace::force_capture(),
            }),
        };
        assert_eq!(error.backtrace().status(), BacktraceStatus::Captured);
        let cloned = error.clone();
        assert!(ptr::eq(error.backtrace(), cloned.backtrace()));
        assert_eq!(cloned.category(), crate::ErrorCategory::Io);
        assert_eq!(format!("{cloned}"), "canonical output failed");
        assert_eq!(
            error.source().expect("native writer cause").to_string(),
            "closed destination"
        );
    }

    #[test]
    fn canonicalizer_backtraces_retain_the_original_error_across_clones() {
        let reader = CanonicalizerError::from(crate::Error::malformed_tag(crate::Position::START));
        let invalid = CanonicalizerError::invalid_event("missing end element");
        let writer = CanonicalizerError::from(io::Error::other("writer failed"));
        let utf8 = match String::from_utf8(vec![0xff]) {
            Ok(_) => panic!("the fixture must contain invalid UTF-8"),
            Err(error) => CanonicalizerError::from(error),
        };
        let expected = Backtrace::capture().status();
        for error in [reader, invalid, writer, utf8] {
            let clone = error.clone();
            assert!(ptr::eq(error.backtrace(), clone.backtrace()));
            assert_eq!(error.backtrace().status(), expected);
            assert_eq!(format!("{error}"), format!("{clone}"));
            if let Some(reader) = error.read_error() {
                assert!(ptr::eq(error.backtrace(), reader.backtrace()));
            }
        }
    }
}
