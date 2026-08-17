use alloc::string::String;
use alloc::vec::Vec;

use super::{Context, ElementState, Error, EventSource, FromXmlEvents};
use crate::{Interner, XmlEvent, XmlName};

pub(super) trait TextValue: Sized {
    fn parse(text: &str, context: &Context) -> Result<Self, Error>;
    fn format(&self, context: &Context) -> Result<String, Error>;
}

pub(super) fn state<T: TextValue>() -> impl ElementState<T> {
    let mut inner = String::element_state();
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        inner
            .push(event, names, context)?
            .map(|text| T::parse(&text, context))
            .transpose()
    }
}

pub(super) fn source_with<'a>(
    name: XmlName<'a>,
    format: impl Fn(&Context) -> Result<String, Error> + 'a,
) -> impl EventSource + 'a {
    let mut phase = 0;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        use super::derive_support::events;
        let event = match phase {
            0 => {
                context
                    .limits()
                    .check(super::Limit::Depth, context.depth().saturating_add(1))?;
                events::start(name, Vec::new(), names)?
            }
            1 => events::text(&format(context)?, text, context)?,
            // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Phase zero validated the same immutable name with events::start; events::end only repeats that validation and interns infallibly.")]
            2 => events::end(name, names)?,
            _ => return Ok(None),
        };
        phase += 1;
        Ok(Some(event))
    }
}

macro_rules! text_input {
    ([$($generic:tt)*] $ty:ty) => {
        impl<$($generic)*> $crate::serialization::FromXmlEvents for $ty {
            fn element_state() -> impl $crate::serialization::ElementState<Self> {
                $crate::serialization::value_adapter::state()
            }
        }
        #[cfg(feature = "dom")]
        impl<$($generic)*> $crate::serialization::FromXmlElement for $ty {
            fn from_xml_element_with_context<S: $crate::dom::Navigator + ?Sized>(
                elem: $crate::dom::ElementRef<'_, S>,
                context: &mut $crate::serialization::Context,
            ) -> Result<Self, $crate::serialization::Error> {
                let text = <alloc::string::String as $crate::serialization::FromXmlElement>::from_xml_element_with_context(elem, context)?;
                <Self as $crate::serialization::value_adapter::TextValue>::parse(&text, context)
            }
        }
    };
}
pub(super) use text_input;

macro_rules! text_output {
    (@write $value:ident, $name:ident, $out:ident, $context:ident, $format:expr) => {
        $crate::serialization::ToXmlElement::write_xml_element_with_context(
            &($format)($value, $context)?, $name, $out, $context)
    };
    (@write $value:ident, $name:ident, $out:ident, $context:ident, $format:expr, $write:path) => {
        $write($value, $name, $out, $context)
    };
    ([$($generic:tt)*] $ty:ty, $format:expr $(, write = $write:path)?) => {
        impl<$($generic)*> $crate::serialization::ToXmlEvents for $ty {
            fn element_source<'a>(&'a self, name: $crate::XmlName<'a>) -> impl $crate::serialization::EventSource + 'a {
                $crate::serialization::value_adapter::source_with(name, move |context| ($format)(self, context))
            }
        }
        #[cfg(feature = "readwrite-dom")]
        impl<$($generic)*> $crate::serialization::ToXmlElement for $ty {
            fn append_xml_element_with_context<'a>(
                &self, parent: &'a mut $crate::dom::NodeMut<'_>, name: $crate::XmlName<'_>,
                context: &mut $crate::serialization::Context,
            ) -> Result<$crate::dom::ElementMut<'a>, $crate::serialization::Error> {
                context.limits().check(
                    $crate::serialization::Limit::Depth,
                    context.depth().saturating_add(1),
                )?;
                $crate::serialization::ToXmlElement::append_xml_element_with_context(
                    &($format)(self, context)?, parent, name, context)
            }
            fn write_xml_element_with_context(
                &self, name: $crate::XmlName<'_>, out: &mut alloc::string::String,
                context: &mut $crate::serialization::Context,
            ) -> Result<(), $crate::serialization::Error> {
                context.limits().check(
                    $crate::serialization::Limit::Depth,
                    context.depth().saturating_add(1),
                )?;
                $crate::serialization::value_adapter::text_output!(
                    @write self, name, out, context, $format $(, $write)?)
            }
        }
    };
}
pub(super) use text_output;

macro_rules! text_mapping {
    ([$($generic:tt)*] $ty:ty) => {
        $crate::serialization::value_adapter::text_input!([$($generic)*] $ty);
        $crate::serialization::value_adapter::text_output!([$($generic)*] $ty,
            <Self as $crate::serialization::value_adapter::TextValue>::format);
    };
}
pub(super) use text_mapping;

macro_rules! wrapper {
    ($name:ident) => {
        impl<T> $name<T> {
            /// Wraps a value, so that it uses the mapping of this wrapper.
            #[must_use]
            pub const fn new(value: T) -> Self {
                Self(value)
            }
            /// Returns a reference to the wrapped value.
            #[must_use]
            pub const fn value(&self) -> &T {
                &self.0
            }
            /// Returns the wrapped value and drops the wrapper.
            #[must_use]
            pub fn into_inner(self) -> T {
                self.0
            }
        }
    };
}
pub(super) use wrapper;

macro_rules! delegate_input {
    ($name:ident) => {
        impl<T: $crate::serialization::FromXmlEvents> $crate::serialization::FromXmlEvents
            for $name<T>
        {
            fn element_state() -> impl $crate::serialization::ElementState<Self> {
                let mut inner = T::element_state();
                move |event: &$crate::XmlEvent<'_>,
                      names: &$crate::Interner,
                      context: &mut $crate::serialization::Context| {
                    $crate::serialization::element_state::push_raw(
                        &mut inner, event, names, context,
                    )
                    .map(|value| value.map(Self))
                }
            }
        }
        #[cfg(feature = "dom")]
        impl<T: $crate::serialization::FromXmlElement> $crate::serialization::FromXmlElement
            for $name<T>
        {
            fn from_xml_element_with_context<S: $crate::dom::Navigator + ?Sized>(
                elem: $crate::dom::ElementRef<'_, S>,
                context: &mut $crate::serialization::Context,
            ) -> Result<Self, $crate::serialization::Error> {
                T::from_xml_element_with_context(elem, context).map(Self)
            }
        }
    };
}
use super::element_state::NativeState as _;
pub(super) use delegate_input;
