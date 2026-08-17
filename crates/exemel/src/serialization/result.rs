use super::{Context, ElementState, Error, EventSource, FromXmlEvents, ToXmlEvents};
use super::{derive_support::events, enum_support, ordered};
use crate::{Interner, XmlEvent, XmlName};
use alloc::string::String;

impl<T: FromXmlEvents, E: FromXmlEvents> FromXmlEvents for Result<T, E> {
    fn element_state() -> impl ElementState<Self> {
        enum_support::state(variant())
    }
}

/// Selects the variant at the start tag of the `Result` payload, then maps the payload.
fn variant<T: FromXmlEvents, E: FromXmlEvents>() -> impl ElementState<Result<T, E>> {
    let mut selected = None;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        let state = match &mut selected {
            Some(state) => state,
            slot @ None => {
                let XmlEvent::StartElement { expanded, .. } = event else {
                    return Err(Error::mapping("expected Result variant"));
                };
                slot.insert(if events::matches_name(names, *expanded, "Ok", None) {
                    Ok(T::element_state())
                } else if events::matches_name(names, *expanded, "Err", None) {
                    Err(E::element_state())
                } else {
                    return Err(Error::UnknownVariant(String::from(
                        names.resolve(expanded.local),
                    )));
                })
            }
        };
        match state {
            Ok(state) => state
                .push(event, names, context)
                .map(|value| value.map(Ok))
                .map_err(|error| error.at_variant("Ok")),
            Err(state) => state
                .push(event, names, context)
                .map(|value| value.map(Err))
                .map_err(|error| error.at_variant("Err")),
        }
    }
}

impl<T: ToXmlEvents, E: ToXmlEvents> ToXmlEvents for Result<T, E> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let variant = match self {
            Ok(_) => "Ok",
            Err(_) => "Err",
        };
        let mut source = None;
        ordered::source(
            name,
            move |names: &mut Interner, text: &mut String, context: &mut Context| {
                if source.is_none() {
                    context
                        .limits()
                        .check(super::Limit::Depth, context.depth().saturating_add(1))
                        .map_err(|error| error.at_variant(variant))?;
                }
                source
                    .get_or_insert_with(|| match self {
                        Ok(value) => {
                            enum_support::Either::Left(value.element_source(XmlName::new("Ok")))
                        }
                        Err(value) => {
                            enum_support::Either::Right(value.element_source(XmlName::new("Err")))
                        }
                    })
                    .next(names, text, context)
                    .map_err(|error| error.at_variant(variant))
            },
        )
    }
}

#[cfg(feature = "dom")]
mod dom {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::FromXmlElement;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    impl<T: FromXmlElement, E: FromXmlElement> FromXmlElement for Result<T, E> {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            enum_support::read(elem, context, |child, context| {
                match (child.local_name(), child.namespace_uri()) {
                    ("Ok", None) => T::from_xml_element_with_context(child, context)
                        .map(Ok)
                        .map_err(|error| error.at_variant("Ok")),
                    ("Err", None) => E::from_xml_element_with_context(child, context)
                        .map(Err)
                        .map_err(|error| error.at_variant("Err")),
                    _ => Err(Error::UnknownVariant(String::from(child.local_name()))),
                }
            })
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<T: ToXmlElement, E: ToXmlElement> ToXmlElement for Result<T, E> {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            ordered::dom::append(parent, name, context, |elem, context| match self {
                Ok(value) => value
                    .append_xml_element_with_context(
                        &mut elem.as_node_mut(),
                        XmlName::new("Ok"),
                        context,
                    )
                    .map(|_| ())
                    .map_err(|error| error.at_variant("Ok")),
                Err(value) => value
                    .append_xml_element_with_context(
                        &mut elem.as_node_mut(),
                        XmlName::new("Err"),
                        context,
                    )
                    .map(|_| ())
                    .map_err(|error| error.at_variant("Err")),
            })
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            ordered::dom::write(name, out, context, |out, context| match self {
                Ok(value) => value
                    .write_xml_element_with_context(XmlName::new("Ok"), out, context)
                    .map_err(|error| error.at_variant("Ok")),
                Err(value) => value
                    .write_xml_element_with_context(XmlName::new("Err"), out, context)
                    .map_err(|error| error.at_variant("Err")),
            })
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use crate::serialization::element_state::NativeState as _;
    use crate::serialization::{Context, Error, Limits};
    use crate::{Interner, XmlEvent, XmlText};

    #[test]
    fn variant_selection_requires_a_start_tag() {
        let mut context = Context::new(Limits::default());
        let names = Interner::new();
        for event in [XmlEvent::Text(XmlText::from("x")), XmlEvent::EndDocument] {
            let result = super::variant::<u8, u8>().push(&event, &names, &mut context);
            assert!(
                result
                    .as_ref()
                    .is_err_and(|error: &Error| error.to_string() == "expected Result variant"),
                "{result:?}"
            );
        }
    }
}
