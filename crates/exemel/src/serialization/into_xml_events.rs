use super::derive_support::events;
use super::{Context, Error, EventSource, Limit, Scalar, ToXmlEvents};
use crate::serialization::ToXmlValue;
use crate::{Interner, XmlEvent, XmlName};
use alloc::{string::String, vec::Vec};

/// A Rust value that the library can convert to XML events by taking ownership of it.
///
/// [`ToXmlEvents::element_source`] borrows `self`, so it cannot return a source that borrows a temporary value.
/// This trait takes the value itself, so the source can own it.
/// Use it when your [`ToXmlEvents`] implementation converts to another type first.
/// The library implements the trait for `&T` where `T` implements [`ToXmlEvents`].
///
/// # Examples
///
/// `Fahrenheit` converts to a temporary `Celsius` value, and the source takes ownership of it:
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{EventSource, IntoXmlEvents, ToXmlEvents};
///
/// struct Celsius(f64);
///
/// impl IntoXmlEvents for Celsius {
///     fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
///     where
///         Self: 'a,
///     {
///         self.0.into_element_source(name)
///     }
/// }
///
/// struct Fahrenheit(f64);
///
/// impl ToXmlEvents for Fahrenheit {
///     fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
///         // The converted value is a temporary, so the source must own it.
///         Celsius((self.0 - 32.0) * 5.0 / 9.0).into_element_source(name)
///     }
/// }
///
/// let xml = Fahrenheit(212.0).to_xml_string(XmlName::new("temperature"))?;
/// assert!(xml.contains("<temperature>100</temperature>"));
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
pub trait IntoXmlEvents: Sized {
    #[doc(hidden)]
    const IS_OPTION: bool = false;

    /// Takes the value and creates a source that produces its events for one element called `name`.
    fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
    where
        Self: 'a;
}

impl<T: ToXmlEvents + ?Sized> IntoXmlEvents for &T {
    const IS_OPTION: bool = T::IS_OPTION;

    fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
    where
        Self: 'a,
    {
        self.element_source(name)
    }
}

fn scalar_source<'a>(value: impl ToXmlValue + 'a, name: XmlName<'a>) -> impl EventSource + 'a {
    let mut phase = 0;
    move |names: &mut Interner,
          text: &mut String,
          context: &mut Context|
          -> Result<Option<XmlEvent<'static>>, Error> {
        let event = match phase {
            0 => {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))?;
                events::start(name, Vec::new(), names)?
            }
            1 => events::text(&value.xml_value(), text, context)?,
            2 => {
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "The same immutable name already passed start validation and interning. End reuses those atoms, so neither name nor capacity validation can fail here.")]
                events::end(name, names)?
            }
            _ => return Ok(None),
        };
        phase += 1;
        Ok(Some(event))
    }
}

impl<T: ToXmlValue> IntoXmlEvents for Scalar<T> {
    fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a
    where
        Self: 'a,
    {
        scalar_source(self.into_inner(), name)
    }
}

macro_rules! scalar {
    ($($ty:ty),* $(,)?) => {$(
        impl IntoXmlEvents for $ty {
            fn into_element_source<'a>(self, name: XmlName<'a>) -> impl EventSource + 'a where Self: 'a {
                scalar_source(self, name)
            }
        }
    )*};
}
scalar!(
    String, bool, char, u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64
);
