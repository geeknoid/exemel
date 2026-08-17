//! The `FromXmlValue` trait and its standard-type implementations.

use core::num::{ParseFloatError, ParseIntError};
use core::str::FromStr;

use alloc::string::{String, ToString};

use super::ParseValueError;

/// A scalar type that the library can read from XML text or from an attribute value.
///
/// A scalar holds one value, not nested elements.
/// The typed accessors of the document, the scalar fields of the derives, and the scalar mappings use this trait.
/// The library implements it for `bool`, `char`, `String`, and the integer and floating-point types.
/// Implement this trait and [`ToXmlValue`](crate::serialization::ToXmlValue) to read and write a custom scalar field.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), exemel::serialization::ParseValueError> {
/// use exemel::serialization::FromXmlValue;
/// assert!(bool::parse_xml_value(" 1 ")?);
/// assert!(u32::parse_xml_value("not a number").is_err());
/// # Ok(())
/// # }
/// ```
pub trait FromXmlValue: Sized {
    /// Converts `input` to a value.
    ///
    /// Numbers and Boolean values ignore the whitespace around them.
    /// Strings and characters keep their whitespace.
    ///
    /// # Errors
    ///
    /// Returns [`ParseValueError`] if `input` is not valid for the type.
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError>;
}

impl FromXmlValue for String {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        Ok(input.to_string())
    }
}

impl FromXmlValue for char {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        input
            .parse()
            .map_err(|_error| ParseValueError::invalid_character())
    }
}

impl FromXmlValue for bool {
    fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
        match input.trim() {
            "true" | "1" => Ok(true),
            "false" | "0" => Ok(false),
            _ => Err(ParseValueError::invalid_bool()),
        }
    }
}

macro_rules! impl_int {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl FromXmlValue for $ty {
                fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
                    <$ty>::from_str(input.trim()).map_err(|_err: ParseIntError| ParseValueError::invalid_integer())
                }
            }
        )+
    };
}

macro_rules! impl_float {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl FromXmlValue for $ty {
                fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
                    match input.trim() {
                        "INF" => Ok(<$ty>::INFINITY),
                        "-INF" => Ok(<$ty>::NEG_INFINITY),
                        "NaN" => Ok(<$ty>::NAN),
                        value if value.bytes().any(|byte| byte.is_ascii_alphabetic() && byte != b'e' && byte != b'E') => {
                            Err(ParseValueError::invalid_float())
                        }
                        value => <$ty>::from_str(value).map_err(|_err: ParseFloatError| ParseValueError::invalid_float()),
                    }
                }
            }
        )+
    };
}

impl_int!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);
impl_float!(f32, f64);
