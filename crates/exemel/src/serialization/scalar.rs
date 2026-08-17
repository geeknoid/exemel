use alloc::{string::String, vec::Vec};

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents};
use crate::serialization::{FromXmlValue, ToXmlValue};
use crate::{Interner, XmlEvent, XmlName};

/// A wrapper that maps a custom scalar type as an element that contains text.
///
/// Implement [`FromXmlValue`] and [`ToXmlValue`] on your type.
/// Then wrap it in `Scalar` to use the document methods or to put it inside other mappings.
/// In a derived field, `#[xml(scalar)]` uses the scalar conversion without this wrapper.
///
/// # Examples
///
/// ```
/// use exemel::model::XmlName;
/// use exemel::serialization::{self, FromXmlValue, Scalar, ToXmlEvents, ToXmlValue, ParseValueError};
///
/// #[derive(Debug, PartialEq)]
/// struct Percent(u8);
///
/// impl FromXmlValue for Percent {
///     fn parse_xml_value(input: &str) -> Result<Self, ParseValueError> {
///         let value = u8::parse_xml_value(input)?;
///         if value > 100 {
///             return Err(ParseValueError::custom("percentage must not exceed 100"));
///         }
///         Ok(Self(value))
///     }
/// }
///
/// impl ToXmlValue for Percent {
///     fn xml_value(&self) -> impl core::fmt::Display {
///         self.0
///     }
/// }
///
/// let value = Scalar::new(Percent(75));
/// let xml = value.to_xml_string(XmlName::new("percent"))?;
/// let decoded: Scalar<Percent> = serialization::FromXmlEvents::from_xml_str(&xml)?;
/// assert_eq!(decoded.into_inner(), Percent(75));
///
/// let error = <Scalar<Percent> as serialization::FromXmlEvents>::from_xml_str("<percent>101</percent>")
///     .err()
///     .ok_or("expected an error")?;
/// let serialization::Error::InvalidValue { source, .. } = error.cause() else {
///     return Err("expected an invalid value".into());
/// };
/// assert_eq!(source.to_string(), "percentage must not exceed 100");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Scalar<T> {
    value: T,
}

wrapper_conversions!(Scalar<T>, value);

impl<T> Scalar<T> {
    /// Wraps a value, so that it uses the scalar mapping.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self { value }
    }

    /// Returns a reference to the wrapped value.
    #[must_use]
    pub const fn value(&self) -> &T {
        &self.value
    }

    /// Returns the wrapped value and drops the wrapper.
    #[must_use]
    pub fn into_inner(self) -> T {
        self.value
    }
}

pub(super) fn scalar_source<'a, T: ToXmlValue + ?Sized>(
    value: &'a T,
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    scalar_source_with_phase(value, name, 0)
}

fn scalar_source_with_phase<'a, T: ToXmlValue + ?Sized>(
    value: &'a T,
    name: XmlName<'a>,
    mut phase: i32,
) -> impl EventSource + 'a {
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        let next = match phase {
            0 => {
                context
                    .limits()
                    .check(super::Limit::Depth, context.depth().saturating_add(1))?;
                Some(events::start(name, Vec::new(), names)?)
            }
            1 => Some(events::text(&value.xml_value(), text, context)?),
            2 => Some(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Start already validated this immutable name and interned its atoms; end only revalidates it and reuses those existing atoms, so it cannot fail here.")]
                events::end(name, names)?,
            ),
            _ => None,
        };
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "The extra increment moves terminal phase three to terminal phase four; both return None forever without re-entering an output phase.")]
        phase <
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Allowing one extra increment only moves terminal phase three to four, after which the counter stops and output remains None.")]
                3
        {
            phase += 1;
        }
        Ok(next)
    }
}

#[cfg(test)]
mod terminal_state_regressions {
    use super::*;
    use crate::serialization::{Limits, event_source::NativeSource as _};

    #[test]
    fn campaign_scalar_terminal_phase_remains_exhausted_at_integer_boundary() {
        let value = 7_u8;
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default());
        for phase in [i32::MAX - 1, i32::MAX] {
            let mut source = scalar_source_with_phase(&value, XmlName::new("v"), phase);
            for _ in 0..3 {
                assert!(
                    source
                        .next(&mut names, &mut text, &mut context)
                        .expect("an exhausted source cannot fail")
                        .is_none()
                );
            }
        }
    }
}

impl<T: ToXmlValue> ToXmlEvents for Scalar<T> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        scalar_source(&self.value, name)
    }
}

fn scalar_state<T: FromXmlValue>() -> impl ElementState<T> {
    let mut started = false;
    let mut finished = false;
    let mut text = String::new();
    move |event: &XmlEvent<'_>, names: &Interner, _context: &mut Context| {
        if finished {
            return Err(Error::mapping("scalar mapping is already complete"));
        }
        match event {
            XmlEvent::StartElement { .. } if !started => {
                events::reject_nil(event, names)?;
                started = true;
                Ok(None)
            }
            XmlEvent::Text(value) | XmlEvent::CData(value) if started => {
                text.push_str(value.as_str());
                Ok(None)
            }
            XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } if started => Ok(None),
            XmlEvent::EndElement { expanded, .. } if started => {
                finished = true;
                T::parse_xml_value(&text)
                    .map(Some)
                    .map_err(|source| Error::invalid_value(names.resolve(expanded.local), source))
            }
            _ => Err(Error::mapping("expected scalar element content")),
        }
    }
}

impl<T: FromXmlValue> FromXmlEvents for Scalar<T> {
    fn element_state() -> impl ElementState<Self> {
        let mut state = scalar_state::<T>();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            state
                .push(event, names, context)
                .map(|value| value.map(Self::new))
        }
    }
}

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::FromXmlElement;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    impl<T: FromXmlValue> FromXmlElement for Scalar<T> {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            context.enter_element()?;
            let result = (|| {
                if elem.as_node().child_elements().next().is_some() {
                    return Err(Error::mapping("scalar element contains child elements"));
                }
                crate::serialization::derive_support::dom::reject_nil_with_context(elem, context)?;
                let text =
                    crate::serialization::derive_support::dom::direct_text_cow(elem, context)?;
                T::parse_xml_value(&text)
                    .map(Self::new)
                    .map_err(|source| Error::invalid_value(elem.local_name(), source))
            })();
            context.leave_element();
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<T: ToXmlValue> ToXmlElement for Scalar<T> {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let result = (|| {
                let parent = parent;
                let mut text = String::new();
                context.format(&self.value.xml_value(), &mut text)?;
                let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
                elem.set_text(text)?;
                Ok(elem)
            })();
            context.leave_element();
            result
        }

        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            events::validate_name(name)?;
            context.enter_element()?;
            let result = (|| {
                write_open(name, out, context)?;
                context.write_text(&self.value.xml_value(), out)?;
                // #[gamma::skip(call_result.default, tag = "equivalent", reason = "Dec13 220f18936cca: The call and its output side effects remain; its original result and the default result are both unit.")]
                write_close(name, out);
                Ok(())
            })();
            context.leave_element();
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    pub(crate) fn write_open(
        name: XmlName<'_>,
        out: &mut String,
        context: &Context,
    ) -> Result<(), Error> {
        write_open_start(name, out, context)?;
        out.push('>');
        Ok(())
    }

    #[cfg(feature = "readwrite-dom")]
    pub(in crate::serialization) fn write_open_start(
        name: XmlName<'_>,
        out: &mut String,
        context: &Context,
    ) -> Result<(), Error> {
        let write_name = crate::dom::derive_support::write_name;
        out.push('<');
        write_name(name.local, name.prefix, out);
        if let Some(namespace) = name.namespace {
            out.push_str(" xmlns");
            if let Some(prefix) = name.prefix {
                out.push(':');
                out.push_str(prefix);
            }
            out.push_str("=\"");
            context.write_attribute(&namespace, out)?;
            out.push('"');
        } else if context.depth() > 1 || context.has_default_namespace() {
            out.push_str(" xmlns=\"\"");
        }
        Ok(())
    }

    #[cfg(feature = "readwrite-dom")]
    pub(crate) fn write_close(name: XmlName<'_>, out: &mut String) {
        out.push_str("</");
        crate::dom::derive_support::write_name(name.local, name.prefix, out);
        out.push('>');
    }
}

#[cfg(feature = "readwrite-dom")]
pub(super) use element::write_open_start;
#[cfg(feature = "readwrite-dom")]
pub(crate) use element::{write_close, write_open};

macro_rules! scalars {
    ($($ty:ty),+ $(,)?) => {$(
        impl FromXmlEvents for $ty {
            fn element_state() -> impl ElementState<Self> {
                scalar_state::<Self>()
            }
        }
        impl ToXmlEvents for $ty {
            fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
                scalar_source(self, name)
            }
        }
        #[cfg(feature = "dom")]
        impl super::FromXmlElement for $ty {
            fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
                elem: crate::dom::ElementRef<'_, S>, context: &mut Context,
            ) -> Result<Self, Error> {
                <Scalar<Self> as super::FromXmlElement>::from_xml_element_with_context(elem, context)
                    .map(Scalar::into_inner)
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl super::ToXmlElement for $ty {
            fn append_xml_element_with_context<'a>(
                &self, parent: &'a mut crate::dom::NodeMut<'_>, name: XmlName<'_>, context: &mut Context,
            ) -> Result<crate::dom::ElementMut<'a>, Error> {
                super::ToXmlElement::append_xml_element_with_context(&Scalar::new(self), parent, name, context)
            }
            fn write_xml_element_with_context(
                &self, name: XmlName<'_>, out: &mut String, context: &mut Context,
            ) -> Result<(), Error> {
                super::ToXmlElement::write_xml_element_with_context(&Scalar::new(self), name, out, context)
            }
        }
    )+};
}

scalars!(
    bool, char, String, i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize, f32, f64
);

impl ToXmlEvents for str {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        scalar_source(self, name)
    }
}

#[cfg(feature = "readwrite-dom")]
impl super::ToXmlElement for str {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        super::ToXmlElement::append_xml_element_with_context(
            &Scalar::new(self),
            parent,
            name,
            context,
        )
    }
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        super::ToXmlElement::write_xml_element_with_context(&Scalar::new(self), name, out, context)
    }
}

impl<T: ToXmlEvents + ?Sized> ToXmlEvents for &T {
    const IS_OPTION: bool = T::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        T::element_source(self, name)
    }
}

#[cfg(feature = "readwrite-dom")]
impl<T: super::ToXmlElement + ?Sized> super::ToXmlElement for &T {
    const IS_OPTION: bool = T::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        T::append_xml_element_with_context(self, parent, name, context)
    }
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        T::write_xml_element_with_context(self, name, out, context)
    }
}
use super::element_state::NativeState as _;
