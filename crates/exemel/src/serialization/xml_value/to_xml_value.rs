//! Format single values as XML text.

use alloc::string::String;
use core::fmt::{self, Display};

/// A scalar value that the library can write as XML text or as an attribute value.
///
/// The trait formats the value without XML escapes.
/// The XML writer adds the escapes for element text or for an attribute.
/// Implement this trait and [`FromXmlValue`](crate::serialization::FromXmlValue) for a custom scalar field that holds one value.
/// For a field with child elements, use an element mapping or an event mapping.
///
/// # Examples
///
/// ```
/// use exemel::serialization::ToXmlValue;
/// assert_eq!(true.xml_value().to_string(), "true");
/// assert_eq!(f64::INFINITY.xml_value().to_string(), "INF");
/// ```
///
/// Implement the trait for a custom type, and write it with the [`Scalar`](crate::serialization::Scalar) wrapper:
///
/// ```
/// use std::fmt::Display;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{Scalar, ToXmlEvents, ToXmlValue};
///
/// struct Percent(u8);
///
/// impl ToXmlValue for Percent {
///     fn xml_value(&self) -> impl Display + '_ {
///         format!("{}%", self.0)
///     }
/// }
///
/// assert_eq!(Percent(42).xml_value().to_string(), "42%");
/// let xml = Scalar::new(Percent(42)).to_xml_string(XmlName::new("discount"))?;
/// assert!(xml.ends_with("<discount>42%</discount>"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait ToXmlValue {
    /// Returns the value as unescaped XML text, in a type that implements `Display`.
    ///
    /// The built-in types return a value that formats without a `String` allocation.
    fn xml_value(&self) -> impl Display + '_;
}

impl<T: ToXmlValue + ?Sized> ToXmlValue for &T {
    fn xml_value(&self) -> impl Display + '_ {
        (*self).xml_value()
    }
}

impl ToXmlValue for str {
    fn xml_value(&self) -> impl Display + '_ {
        self
    }
}

impl ToXmlValue for String {
    fn xml_value(&self) -> impl Display + '_ {
        self.as_str()
    }
}

impl ToXmlValue for char {
    fn xml_value(&self) -> impl Display + '_ {
        self
    }
}

impl ToXmlValue for bool {
    fn xml_value(&self) -> impl Display + '_ {
        if *self { "true" } else { "false" }
    }
}

macro_rules! impl_int {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl ToXmlValue for $ty {
                fn xml_value(&self) -> impl Display + '_ {
                    self
                }
            }
        )+
    };
}

impl_int!(
    i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize
);

struct XmlFloat<'a, T>(&'a T, Option<&'static str>);

impl<T: Display> Display for XmlFloat<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.1 {
            Some(special) => f.write_str(special),
            None => Display::fmt(self.0, f),
        }
    }
}

macro_rules! impl_float {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl ToXmlValue for $ty {
                fn xml_value(&self) -> impl Display + '_ {
                    let special = if self.is_nan() {
                        Some("NaN")
                    } else if *self == <$ty>::INFINITY {
                        Some("INF")
                    } else if *self == <$ty>::NEG_INFINITY {
                        Some("-INF")
                    } else {
                        None
                    };
                    XmlFloat(self, special)
                }
            }
        )+
    };
}

impl_float!(f32, f64);
