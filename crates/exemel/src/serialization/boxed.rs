use alloc::boxed::Box;
#[cfg(feature = "readwrite-dom")]
use alloc::string::String;

use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents};
use crate::XmlName;

struct BoxState<T> {
    inner: Option<Box<dyn ElementState<T>>>,
}

impl<T: FromXmlEvents + 'static> ElementState<Box<T>> for BoxState<T> {
    fn push_event(
        &mut self,
        event: &crate::model::XmlEvent<'_, '_>,
        context: &mut Context,
    ) -> Result<Option<Box<T>>, Error> {
        let inner = self
            .inner
            .get_or_insert_with(|| Box::new(T::element_state()));
        inner
            .push_event(event, context)
            .map(|value| value.map(Box::new))
    }
}

impl<T: FromXmlEvents + 'static> FromXmlEvents for Box<T> {
    const IS_OPTION: bool = T::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;

    fn element_state() -> impl ElementState<Self> {
        BoxState::<T> { inner: None }
    }
}

struct BoxSource<'a, T: ?Sized> {
    value: &'a T,
    name: XmlName<'a>,
    inner: Option<Box<dyn EventSource + 'a>>,
}

impl<T: ToXmlEvents + ?Sized> EventSource for BoxSource<'_, T> {
    fn next_event(
        &mut self,
        context: &mut super::EventContext<'_>,
    ) -> Result<Option<super::GeneratedEvent>, Error> {
        let inner = self
            .inner
            .get_or_insert_with(|| Box::new(self.value.element_source(self.name)));
        inner.next_event(context)
    }
}

impl<T: ToXmlEvents + ?Sized> ToXmlEvents for Box<T> {
    const IS_OPTION: bool = T::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;

    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        BoxSource {
            value: self.as_ref(),
            name,
            inner: None,
        }
    }
}

#[cfg(feature = "dom")]
impl<T: super::FromXmlElement> super::FromXmlElement for Box<T> {
    const IS_OPTION: bool = T::IS_OPTION;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;

    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        T::from_xml_element_with_context(elem, context).map(Self::new)
    }
}

#[cfg(feature = "readwrite-dom")]
impl<T: super::ToXmlElement + ?Sized> super::ToXmlElement for Box<T> {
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
