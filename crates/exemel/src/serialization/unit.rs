use alloc::{string::String, vec::Vec};

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents};
use crate::{Interner, XmlEvent, XmlName};

#[cfg(test)]
#[path = "dec06_unit_regressions.rs"]
mod mutation_regressions;

impl FromXmlEvents for () {
    fn element_state() -> impl ElementState<Self> {
        let mut started = false;
        move |event: &XmlEvent<'_>, names: &Interner, _context: &mut Context| match event {
            XmlEvent::StartElement { attributes, .. } if !started => {
                events::reject_nil(event, names)?;
                if attributes.iter().any(|attr| {
                    !events::matches_name(names, attr.expanded, "nil", Some(super::option::XSI))
                }) {
                    return Err(Error::mapping("unit requires an empty element"));
                }

                started = true;
                Ok(None)
            }
            XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } if started => Ok(None),
            XmlEvent::Text(text) | XmlEvent::CData(text) if started && text.as_str().is_empty() => {
                Ok(None)
            }
            XmlEvent::EndElement { .. } if started => Ok(Some(())),
            _ => Err(Error::mapping("unit requires an empty element")),
        }
    }
}

impl ToXmlEvents for () {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        unit_source_with_phase(name, 0)
    }
}

fn unit_source_with_phase(name: XmlName<'_>, mut phase: i32) -> impl EventSource + '_ {
    move |names: &mut Interner, _text: &mut String, context: &mut Context| {
        let event = match phase {
            0 => {
                context
                    .limits()
                    .check(super::Limit::Depth, context.depth().saturating_add(1))?;
                Some(events::start(name, Vec::new(), names)?)
            }
            1 => Some(
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Start already validated this immutable name and interned its atoms; end only revalidates it and reuses existing atoms, so it cannot fail here.")]
                events::end(name, names)?,
            ),
            _ => None,
        };
        if
        // #[gamma::skip(relational.lt_to_le, tag = "equivalent", reason = "The extra increment moves terminal phase two to terminal phase three; both return None forever and the counter then stops.")]
        phase <
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Allowing one extra increment only moves terminal phase two to three; the counter then stops without re-entering an output phase.")]
                2
        {
            phase += 1;
        }
        Ok(event)
    }
}

#[cfg(feature = "dom")]
impl super::FromXmlElement for () {
    fn from_xml_element_with_context<S: crate::dom::Navigator + ?Sized>(
        elem: crate::dom::ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        super::derive_support::dom::reject_nil_with_context(elem, context)?;
        context.enter_element()?;
        let result = if elem.attributes().any(|attr| {
            attr.local_name() != "nil" || attr.namespace_uri() != Some(super::option::XSI)
        }) || elem.as_node().child_elements().next().is_some()
            || elem.as_node().children().any(|node| {
                matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData)
                    && !node.string_value().is_empty()
            }) {
            Err(Error::mapping("unit requires an empty element"))
        } else {
            Ok(())
        };
        context.leave_element();
        result
    }
}

#[cfg(feature = "readwrite-dom")]
impl super::ToXmlElement for () {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut crate::dom::NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<crate::dom::ElementMut<'a>, Error> {
        events::validate_name(name)?;
        context.enter_element()?;
        let result = parent
            .append_element_ns(name.namespace, name.prefix, name.local)
            .map_err(Error::from);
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
        let result = super::scalar::write_open(name, out, context).map(|()| {
            out.pop();
            out.push_str("/>");
        });
        context.leave_element();
        result
    }
}
