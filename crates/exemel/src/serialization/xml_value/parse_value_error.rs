//! Error from parsing a typed XML value.

use alloc::string::String;
use core::hash;
use core::{error, fmt};
#[cfg(feature = "std")]
use std::{backtrace::Backtrace, sync::Arc};

/// An error from converting XML text to a Rust value.
///
/// See [`FromXmlValue`](crate::serialization::FromXmlValue) for an example of a failed conversion.
///
/// ```
/// use exemel::serialization::{FromXmlValue, ParseValueError};
///
/// struct Percent(u8);
///
/// impl FromXmlValue for Percent {
///     fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
///         let value = u8::parse_xml_value(input.trim().trim_end_matches('%'))?;
///         if value > 100 {
///             return Err(ParseValueError::custom("percentage exceeds 100"));
///         }
///         Ok(Self(value))
///     }
/// }
///
/// assert_eq!(Percent::parse_xml_value(" 42% ")?.0, 42);
/// assert!(Percent::parse_xml_value("x%").is_err_and(|error| error.is_invalid_integer()));
/// assert!(Percent::parse_xml_value("150").is_err_and(|error| error.to_string() == "percentage exceeds 100"));
/// # Ok::<(), ParseValueError>(())
/// ```
#[derive(Clone, Debug)]
pub struct ParseValueError {
    kind: ParseValueErrorKind,
    #[cfg(feature = "std")]
    backtrace: Arc<Backtrace>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ParseValueErrorKind {
    Bool,
    Integer,
    Float,
    Character,
    Custom(String),
}

impl ParseValueError {
    /// Creates an error for text that is not valid for your scalar type.
    ///
    /// Use it when the standard Boolean, number, and character errors do not fit.
    /// Two errors with the same custom message are equal. This error has no source.
    /// With `std`, a copy keeps the original backtrace.
    ///
    /// # Examples
    ///
    /// ```
    /// use exemel::serialization::ParseValueError;
    ///
    /// let error = ParseValueError::custom("expected a three-letter currency code");
    /// assert_eq!(error.to_string(), "expected a three-letter currency code");
    /// assert!(!error.is_invalid_integer());
    /// ```
    #[must_use]
    pub fn custom(message: impl Into<String>) -> Self {
        Self::new(ParseValueErrorKind::Custom(message.into()))
    }

    /// Creates an error for a Boolean value that is not one of `true`, `false`, `1`, or `0`.
    #[must_use]
    pub fn invalid_bool() -> Self {
        Self::new(ParseValueErrorKind::Bool)
    }

    /// Creates an error for a value that is not a valid integer for the requested type.
    #[must_use]
    pub fn invalid_integer() -> Self {
        Self::new(ParseValueErrorKind::Integer)
    }

    /// Creates an error for a value that is not a valid floating-point number for the requested type.
    #[must_use]
    pub fn invalid_float() -> Self {
        Self::new(ParseValueErrorKind::Float)
    }

    /// Creates an error for a value that is not exactly one Unicode scalar value.
    #[must_use]
    pub fn invalid_character() -> Self {
        Self::new(ParseValueErrorKind::Character)
    }

    fn new(kind: ParseValueErrorKind) -> Self {
        Self {
            kind,
            #[cfg(feature = "std")]
            backtrace: Arc::new(Backtrace::capture()),
        }
    }

    /// Returns `true` if the value was not a valid XML Boolean value.
    #[must_use]
    pub const fn is_invalid_bool(&self) -> bool {
        matches!(self.kind, ParseValueErrorKind::Bool)
    }

    /// Returns `true` if the value was not a valid integer.
    #[must_use]
    pub const fn is_invalid_integer(&self) -> bool {
        matches!(self.kind, ParseValueErrorKind::Integer)
    }

    /// Returns `true` if the value was not a valid floating-point number.
    #[must_use]
    pub const fn is_invalid_float(&self) -> bool {
        matches!(self.kind, ParseValueErrorKind::Float)
    }

    /// Returns `true` if the value was not exactly one Unicode scalar value.
    #[must_use]
    pub const fn is_invalid_character(&self) -> bool {
        matches!(self.kind, ParseValueErrorKind::Character)
    }

    /// Returns the backtrace that the library captured when it created this error.
    #[cfg(feature = "std")]
    #[must_use]
    pub fn backtrace(&self) -> &Backtrace {
        &self.backtrace
    }
}

impl PartialEq for ParseValueError {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
    }
}

impl Eq for ParseValueError {}

impl hash::Hash for ParseValueError {
    fn hash<H: hash::Hasher>(&self, state: &mut H) {
        self.kind.hash(state);
    }
}

impl fmt::Display for ParseValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match &self.kind {
            ParseValueErrorKind::Bool => "value is not a valid boolean",
            ParseValueErrorKind::Integer => "value is not a valid integer",
            ParseValueErrorKind::Float => "value is not a valid float",
            ParseValueErrorKind::Character => "value is not a single character",
            ParseValueErrorKind::Custom(message) => message,
        };
        f.write_str(message)
    }
}

impl error::Error for ParseValueError {}

#[cfg(test)]
mod tests {
    use super::ParseValueError;
    use core::hash::{Hash as _, Hasher};

    struct FnvHasher(u64);

    impl Hasher for FnvHasher {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for &byte in bytes {
                self.0 ^= u64::from(byte);
                self.0 = self.0.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }

    fn hash_of(error: &ParseValueError) -> u64 {
        let mut hasher = FnvHasher(0xcbf2_9ce4_8422_2325);
        error.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn hash_distinguishes_different_error_kinds() {
        assert_ne!(
            hash_of(&ParseValueError::invalid_bool()),
            hash_of(&ParseValueError::invalid_integer())
        );
        assert_ne!(
            hash_of(&ParseValueError::custom("a")),
            hash_of(&ParseValueError::custom("b"))
        );
    }
}
