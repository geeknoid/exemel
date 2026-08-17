use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};
use core::{error, fmt};

use super::{Limit, PathSegment};
use core::iter;
use core::ptr;

/// An error that occurs when the library maps a Rust value to or from XML.
///
/// # Path and cause
///
/// When an error occurs inside a field, an enum variant, or a collection entry, the library wraps it in [`Self::Context`].
/// Each wrapper adds one [`PathSegment`].
/// [`Self::path`] returns the segments from the outermost field to the value that failed.
/// [`Self::cause`] returns the error without the path wrappers.
/// Match on the cause, not on the error itself, because most errors have a path.
///
/// # Display and source
///
/// The message never repeats the error that [`core::error::Error::source`] returns.
/// These rules apply to the variants:
///
/// - Transparent variants: [`Self::Parse`], [`Self::Format`], [`Self::Custom`], and the document-operation variant print the wrapped error and return the source of that error.
/// - Path: [`Self::Context`] prints the path, a colon, and the message of [`Self::cause`]. It returns the source of that cause.
/// - Value: [`Self::InvalidValue`] prints only the field name and returns the conversion error as its source.
/// - Variants: [`Self::NoMatchingVariant`] prints up to four failures, summarizes nested variant trees, and returns no source.
///
/// Because [`Self::Custom`] is transparent, `source()` does not return the error of your hook.
/// To get that error, match `Error::Custom` on [`Self::cause`] and downcast the boxed error.
///
/// # Category
///
/// [`Self::category`] returns an [`ErrorCategory`](crate::ErrorCategory) that does not depend on the message text.
/// Use it to decide what to do with an error.
/// For example, a limit error has the category `ResourceLimit`, and bad input has the category `InvalidInput`.
///
/// # Examples
///
/// Build an error with a path, then read the path and the cause:
///
/// ```
/// use exemel::serialization::{Error, PathSegment, ParseValueError};
///
/// let error = Error::invalid_value("port", ParseValueError::invalid_integer())
///     .at_field("port")
///     .at_index(1)
///     .at_field("servers");
/// let path: Vec<_> = error.path().cloned().collect();
/// assert_eq!(
///     path,
///     [
///         PathSegment::Field("servers".into()),
///         PathSegment::Index(1),
///         PathSegment::Field("port".into()),
///     ]
/// );
/// assert!(matches!(error.cause(), Error::InvalidValue { field, .. } if field == "port"));
/// assert_eq!(error.to_string(), "servers[1].port: bad value for 'port'");
///
/// assert!(matches!(Error::mapping("expected a point"), Error::Mapping(_)));
/// assert!(matches!(Error::custom(core::fmt::Error), Error::Custom(_)));
/// ```
///
/// Get the error of a custom conversion, and read the category of an error:
///
/// ```
/// use std::num::ParseIntError;
///
/// use exemel::ErrorCategory;
/// use exemel::serialization::{Error, Limit};
///
/// let parse_error = "x1".parse::<u8>().err().ok_or("expected an error")?;
/// let error = Error::custom(parse_error).at_field("code");
/// assert_eq!(error.to_string(), "code: invalid digit found in string");
///
/// let Error::Custom(source) = error.cause() else {
///     return Err("expected a custom error".into());
/// };
/// assert!(source.downcast_ref::<ParseIntError>().is_some());
/// assert_eq!(error.category(), ErrorCategory::InvalidInput);
///
/// let limit = Error::LimitExceeded { limit: Limit::Depth, maximum: 8 };
/// assert_eq!(limit.to_string(), "mapping depth limit exceeded (maximum 8)");
/// assert_eq!(limit.category(), ErrorCategory::ResourceLimit);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The XML reader or writer failed. Causes include bad XML, bad encoding, a bad event, and an I/O error of the reader or writer.
    Parse(crate::Error),
    /// A required field is missing.
    MissingField(String),
    /// A field that accepts one value occurs more than one time.
    DuplicateField(String),
    /// No field accepts this XML name, and the type rejects unknown content, for example with `deny_unknown`.
    UnknownField(String),
    /// The enum tag does not name a variant that the type can read.
    UnknownVariant(String),
    /// The text of a scalar value does not convert to the Rust type.
    InvalidValue {
        /// The name of the value, usually its XML local name.
        field: String,
        /// The conversion error, unchanged.
        source: crate::serialization::ParseValueError,
    },
    /// The XML does not match the expected structure, or the value cannot be written as XML.
    Mapping(String),
    /// Formatting a scalar value failed.
    Format(fmt::Error),
    /// A document operation failed, for example because the document is full.
    #[cfg(feature = "dom")]
    Node(crate::dom::NodeAccessError),
    /// The mapping used more of a resource than the [`Limits`](super::Limits) allow.
    LimitExceeded {
        /// The limit that was exceeded.
        limit: Limit,
        /// The maximum of that limit.
        maximum: usize,
    },
    /// A custom mapping or conversion failed, for example a `read_with` hook or a `try_from` conversion.
    Custom(Box<dyn error::Error + Send + Sync>),
    /// No variant of an untagged enum accepted the content.
    ///
    /// The list keeps at most four candidate errors in declaration order and replaces nested
    /// untagged enum failures with a single summary error.
    NoMatchingVariant(Vec<Self>),
    /// An error inside a field, an enum variant, or a collection entry.
    Context {
        /// The position of the value that failed.
        segment: PathSegment,
        /// The inner error.
        source: Box<Self>,
    },
}

impl Error {
    /// Creates a [`Self::Mapping`] error with a message.
    #[must_use]
    pub fn mapping(message: impl AsRef<str>) -> Self {
        Self::Mapping(String::from(message.as_ref()))
    }

    /// Creates a [`Self::InvalidValue`] error from a field name and a conversion error.
    #[must_use]
    pub fn invalid_value(
        field: impl AsRef<str>,
        source: crate::serialization::ParseValueError,
    ) -> Self {
        Self::InvalidValue {
            field: String::from(field.as_ref()),
            source,
        }
    }

    /// Creates a [`Self::Custom`] error that keeps your error.
    ///
    /// The new error prints the message of your error. To get your error back, see the second example on [`Error`].
    #[must_use]
    pub fn custom(source: impl error::Error + Send + Sync + 'static) -> Self {
        Self::Custom(Box::new(source))
    }

    /// Adds a Rust field to the start of the error path.
    #[must_use]
    pub fn at_field(self, name: impl AsRef<str>) -> Self {
        self.at(PathSegment::Field(String::from(name.as_ref())))
    }

    /// Adds an enum variant to the start of the error path.
    #[must_use]
    pub fn at_variant(self, name: impl AsRef<str>) -> Self {
        self.at(PathSegment::Variant(String::from(name.as_ref())))
    }

    /// Adds a collection index to the start of the error path.
    #[must_use]
    pub fn at_index(self, index: usize) -> Self {
        self.at(PathSegment::Index(index))
    }

    fn at(self, segment: PathSegment) -> Self {
        Self::Context {
            segment,
            source: Box::new(self),
        }
    }

    /// Returns the path segments, from the outermost field to the value that failed.
    ///
    /// The path is empty if the error is not a [`Self::Context`] error.
    pub fn path(&self) -> impl Iterator<Item = &PathSegment> {
        let mut current = self;
        iter::from_fn(move || {
            if let Self::Context { segment, source } = current {
                // #[gamma::skip(stmt.delete_assign, tag = "outofmem", reason = "The recorded mutant repeatedly yields the same path segment without advancing, exhausting memory in path collectors.")]
                current = source;
                Some(segment)
            } else {
                None
            }
        })
    }

    /// Returns the error without its path wrappers.
    ///
    /// If the error is not a [`Self::Context`] error, the method returns the error itself.
    #[must_use]
    pub fn cause(&self) -> &Self {
        let mut current = self;
        while let Self::Context { source, .. } = current {
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The recorded mutant never advances past a context wrapper.")]
            current = source;
        }
        current
    }

    /// Returns the category of the error, which does not depend on the message text.
    ///
    /// The method looks through path wrappers, transparent variants, and custom error sources.
    /// So a known XML or mapping error inside a custom error keeps its category.
    /// A limit error has the category `ResourceLimit`.
    /// Most other mapping errors have the category `InvalidInput`.
    #[must_use]
    pub fn category(&self) -> crate::ErrorCategory {
        let mut current: &(dyn error::Error + 'static) = self;
        let mut checkpoint = current;
        let mut distance =
            // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "Starting above zero prevents the error-source cycle checkpoint from advancing at the first interval.")]
            0usize;
        let mut interval =
            // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The recorded zero interval prevents cycle-detection checkpoints from advancing.")]
            1usize;
        loop {
            if let Some(source) = current.downcast_ref::<crate::Error>() {
                return source.category();
            }
            #[cfg(feature = "dom")]
            if let Some(crate::dom::NodeAccessError::CapacityExceeded { .. }) =
                current.downcast_ref::<crate::dom::NodeAccessError>()
            {
                return crate::ErrorCategory::ResourceLimit;
            }
            // Transparent wrappers skip the wrapped error in `source()`, so step into it here.
            let next: Option<&(dyn error::Error + 'static)> =
                if let Some(error) = current.downcast_ref::<Self>() {
                    match error.cause() {
                        Self::LimitExceeded { .. } => return crate::ErrorCategory::ResourceLimit,
                        Self::Parse(source) => Some(source),
                        #[cfg(feature = "dom")]
                        Self::Node(source) => Some(source),
                        Self::Custom(source) => Some(source.as_ref()),
                        _ => return crate::ErrorCategory::InvalidInput,
                    }
                } else if let Some(shared) = current.downcast_ref::<SharedFailure>() {
                    Some(shared.0.as_ref())
                } else {
                    current.source()
                };
            let Some(next) = next else {
                return crate::ErrorCategory::InvalidInput;
            };
            current = next;
            // Detect cycles in user-defined sources without allocating a visited set.
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "The recorded mutant disables termination on cyclic custom error sources.")]
            if ptr::eq(current, checkpoint) {
                return crate::ErrorCategory::InvalidInput;
            }
            // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The recorded mutant prevents cycle-detection distance from advancing.")]
            distance +=
                // #[gamma::skip(literal.int_increment, tag = "timeout", reason = "The recorded double increment misses the first cycle-detection interval.")]
                // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The recorded zero increment prevents checkpoint advancement.")]
                1;
            // #[gamma::skip(cond.negate, tag = "timeout", reason = "The recorded mutant breaks error-source cycle checkpoint scheduling.")]
            // #[gamma::skip(cond.always_false, tag = "timeout", reason = "The recorded mutant prevents error-source cycle checkpoint advancement.")]
            // #[gamma::skip(cond.always_true, tag = "timeout", reason = "The recorded mutant advances checkpoints every step and misses source cycles.")]
            // #[gamma::skip(relational.eq_to_ne, tag = "timeout", reason = "The recorded mutant breaks error-source cycle checkpoint scheduling.")]
            if distance == interval {
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The recorded mutant keeps the original checkpoint and misses later source cycles.")]
                checkpoint = current;
                distance = 0;
                // #[gamma::skip(stmt.delete_assign, tag = "timeout", reason = "The recorded mutant fixes the interval at one and misses multi-node source cycles.")]
                interval = interval.saturating_mul(
                    // #[gamma::skip(literal.int_to_zero, tag = "timeout", reason = "The recorded zero multiplier prevents future checkpoint advancement.")]
                    // #[gamma::skip(literal.int_decrement, tag = "timeout", reason = "The recorded unit multiplier fixes the interval and misses multi-node source cycles.")]
                    2,
                );
            }
        }
    }

    /// Wrap a failure that a session keeps, so that later calls can report it again.
    pub(super) fn shared(error: &Arc<Self>) -> Self {
        Self::custom(SharedFailure(Arc::clone(error)))
    }
}

/// A transparent copy of a failure that a session keeps and reports again.
#[derive(Debug)]
struct SharedFailure(Arc<Error>);

impl fmt::Display for SharedFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl error::Error for SharedFailure {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        self.0.source()
    }
}

/// Writes text that can come from the input escaped with `escape_debug` and truncated to 1 KiB,
/// as the core [`crate::Error`] writes its context, so input cannot forge log lines or terminal
/// control sequences.
struct Echo<'a, 'f> {
    out: &'a mut fmt::Formatter<'f>,
    written: usize,
}

impl Echo<'_, '_> {
    /// Matches the 1 KiB context limit of `crate::Error`, so both errors echo the same amount of input.
    const MAX_BYTES: usize = 1024;
}

impl fmt::Write for Echo<'_, '_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for ch in s.chars() {
            if self.written > Self::MAX_BYTES {
                return Ok(());
            }
            self.written += ch.len_utf8();
            if self.written > Self::MAX_BYTES {
                return self.out.write_str("...");
            }
            match ch {
                '\'' | '"' | '\\' => fmt::Write::write_char(self.out, ch)?,
                _ => write!(self.out, "{}", ch.escape_debug())?,
            }
        }
        Ok(())
    }
}

fn echo(f: &mut fmt::Formatter<'_>, value: &dyn fmt::Display) -> fmt::Result {
    fmt::write(&mut Echo { out: f, written: 0 }, format_args!("{value}"))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let quoted = |f: &mut fmt::Formatter<'_>, message: &str, name: &str| {
            f.write_str(message)?;
            f.write_str(" '")?;
            echo(f, &name)?;
            f.write_str("'")
        };
        match self {
            Self::Parse(source) => source.fmt(f),
            Self::MissingField(name) => quoted(f, "missing field", name),
            Self::DuplicateField(name) => quoted(f, "duplicate field", name),
            Self::UnknownField(name) => quoted(f, "unknown field", name),
            Self::UnknownVariant(name) => quoted(f, "unknown enum variant", name),
            Self::InvalidValue { field, .. } => quoted(f, "bad value for", field),
            Self::Mapping(message) => echo(f, message),
            Self::Format(source) => source.fmt(f),
            #[cfg(feature = "dom")]
            Self::Node(source) => source.fmt(f),
            Self::LimitExceeded { limit, maximum } => {
                write!(f, "{limit} limit exceeded (maximum {maximum})")
            }
            Self::Custom(source) => echo(f, source),
            Self::NoMatchingVariant(failures) => {
                f.write_str("no matching enum variant")?;
                for error in failures.iter().take(4) {
                    if matches!(error.cause(), Self::NoMatchingVariant(_)) {
                        f.write_str("; nested enum variants did not match")?;
                    } else {
                        write!(f, "; {error}")?;
                    }
                }
                if failures.len() > 4 {
                    f.write_str("; ...")?;
                }
                Ok(())
            }
            Self::Context { .. } => {
                let mut first = true;
                for segment in self.path() {
                    match segment {
                        PathSegment::Field(name) | PathSegment::Variant(name) => {
                            if !first {
                                f.write_str(".")?;
                            }
                            echo(f, name)?;
                        }
                        PathSegment::Index(index) => write!(f, "[{index}]")?,
                    }
                    first =
                        // #[gamma::skip(assign_value.default, tag = "equivalent", reason = "The default bool is false, exactly the value already assigned after every path segment.")]
                        false;
                }
                f.write_str(": ")?;
                self.cause().fmt(f)
            }
        }
    }
}

impl error::Error for Error {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            Self::Parse(source) => source.source(),
            Self::InvalidValue { source, .. } => Some(source),
            Self::Custom(source) => source.source(),
            Self::Context { .. } => self.cause().source(),
            _ => None,
        }
    }
}

impl From<crate::Error> for Error {
    fn from(source: crate::Error) -> Self {
        Self::Parse(source)
    }
}

impl From<fmt::Error> for Error {
    // #[gamma::skip(parameter.default_shadow, tag = "equivalent", reason = "fmt::Error is a unit struct with exactly one value; replacing it with its default preserves the wrapped error.")]
    fn from(source: fmt::Error) -> Self {
        Self::Format(source)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self::Mapping(message)
    }
}

#[cfg(feature = "dom")]
impl From<crate::dom::NodeAccessError> for Error {
    fn from(source: crate::dom::NodeAccessError) -> Self {
        Self::Node(source)
    }
}

#[cfg(test)]
mod tests {
    use super::Error;
    use alloc::string::ToString;
    use alloc::vec;
    use core::fmt::{self, Write as _};

    struct FailAtWrite {
        remaining: usize,
        writes: usize,
    }

    impl fmt::Write for FailAtWrite {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            self.writes += 1;
            if self.remaining == 0 {
                return Err(fmt::Error);
            }
            self.remaining -= 1;
            Ok(())
        }
    }

    #[test]
    fn no_matching_variant_display_summarizes_nested_trees_and_truncates_after_four() {
        let nested = Error::NoMatchingVariant(vec![Error::NoMatchingVariant(vec![])]);
        assert_eq!(
            nested.to_string(),
            "no matching enum variant; nested enum variants did not match"
        );
        let mut count_nested = FailAtWrite {
            remaining: usize::MAX,
            writes: 0,
        };
        write!(&mut count_nested, "{nested}").expect("unbounded write succeeds");
        for fail_at in 0..count_nested.writes {
            let mut failing = FailAtWrite {
                remaining: fail_at,
                writes: 0,
            };
            assert!(write!(&mut failing, "{nested}").is_err());
        }

        let four = Error::NoMatchingVariant(vec![
            Error::mapping("a"),
            Error::mapping("b"),
            Error::mapping("c"),
            Error::mapping("d"),
        ]);
        assert_eq!(four.to_string(), "no matching enum variant; a; b; c; d");

        let five = Error::NoMatchingVariant(vec![
            Error::mapping("a"),
            Error::mapping("b"),
            Error::mapping("c"),
            Error::mapping("d"),
            Error::mapping("e"),
        ]);
        assert_eq!(
            five.to_string(),
            "no matching enum variant; a; b; c; d; ..."
        );
        let mut count_five = FailAtWrite {
            remaining: usize::MAX,
            writes: 0,
        };
        write!(&mut count_five, "{five}").expect("unbounded write succeeds");
        for fail_at in 0..count_five.writes {
            let mut failing = FailAtWrite {
                remaining: fail_at,
                writes: 0,
            };
            assert!(write!(&mut failing, "{five}").is_err());
        }
    }
}
