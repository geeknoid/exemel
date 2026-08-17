#[cfg(feature = "readwrite-dom")]
use alloc::string::String;
use core::mem;

use alloc::vec::Vec;

#[cfg(feature = "dom")]
use super::Error;
use super::{Context, ElementState, EventSource, FromXmlEvents, ToXmlEvents, ordered};
use crate::{Interner, XmlEvent, XmlName};

/// Convert the items that the ordered mapping counted into an array.
fn into_array<T, const N: usize>(values: Vec<T>) -> [T; N] {
    values
        .try_into()
        .ok()
        .expect("the ordered mapping admits exactly N items")
}

impl<T: FromXmlEvents, const N: usize> FromXmlEvents for [T; N] {
    fn element_state() -> impl ElementState<Self> {
        let mut values = Vec::new();
        let mut active = None;
        ordered::state(
            N,
            move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
                let index = values.len();
                if index == N {
                    return Ok(Some(into_array(mem::take(&mut values))));
                }
                let state = active.get_or_insert_with(T::element_state);
                if let Some(value) = state
                    .push(event, names, context)
                    .map_err(|error| error.at_index(index))?
                {
                    values.push(value);
                    active = None;
                }
                Ok(None)
            },
        )
    }
}

impl<T: ToXmlEvents, const N: usize> ToXmlEvents for [T; N] {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.as_slice().element_source(name)
    }
}

#[cfg(feature = "dom")]
impl<T: super::FromXmlElement, const N: usize> super::FromXmlElement for [T; N] {
    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        ordered::dom::read(elem, N, context, |elem, context| {
            let mut values = Vec::new();
            for (index, child) in elem
                .as_node()
                .children()
                .filter_map(crate::dom::NodeRef::as_element)
                .enumerate()
            {
                ordered::check_item(index, context)?;
                values.push(
                    T::from_xml_element_with_context(child, context)
                        .map_err(|error| error.at_index(index))?,
                );
            }
            Ok(into_array(values))
        })
    }
}

#[cfg(feature = "readwrite-dom")]
impl<T: super::ToXmlElement, const N: usize> super::ToXmlElement for [T; N] {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        self.as_slice()
            .append_xml_element_with_context(parent, name, context)
    }

    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        self.as_slice()
            .write_xml_element_with_context(name, out, context)
    }
}
use super::element_state::NativeState as _;
