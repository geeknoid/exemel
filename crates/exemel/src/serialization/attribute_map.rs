use alloc::{string::String, vec};

use super::derive_support::events;
use super::{
    Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents, map, sequence,
};
use crate::serialization::{FromXmlValue, ToXmlValue};
use crate::{Interner, XmlEvent, XmlName};

/// A map wrapper that stores each key in a `key` attribute instead of a `key` child element.
///
/// The key must be a scalar. The `key` attribute has no namespace.
/// Each value goes in a `value` child, with the normal mapping of its type.
/// For example: `<map><entry key="name"><value>content</value></entry></map>`.
/// Input rejects duplicate keys. Output keeps the iteration order of the map.
///
/// # Examples
///
/// ```
/// use std::collections::BTreeMap;
///
/// use exemel::model::XmlName;
/// use exemel::serialization::{AttributeMap, FromXmlEvents, ToXmlEvents};
///
/// let greetings = AttributeMap::new(BTreeMap::from([(String::from("en"), String::from("Hello"))]));
/// let xml = greetings.to_xml_string(XmlName::new("greetings"))?;
/// assert!(xml.contains(r#"<greetings><entry key="en"><value>Hello</value></entry></greetings>"#));
///
/// let decoded = AttributeMap::<BTreeMap<String, String>>::from_xml_str(xml)?;
/// assert_eq!(decoded.value()["en"], "Hello");
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AttributeMap<M> {
    value: M,
}

wrapper_conversions!(AttributeMap<M>, value);
wrapper_collection!([M,] AttributeMap<M>, M, value);

impl<M> AttributeMap<M> {
    /// Wraps a map, so that the keys use the `key` attribute.
    #[must_use]
    pub const fn new(value: M) -> Self {
        Self { value }
    }

    /// Returns a reference to the map.
    #[must_use]
    pub const fn value(&self) -> &M {
        &self.value
    }

    /// Returns the map and drops the wrapper.
    #[must_use]
    pub fn into_inner(self) -> M {
        self.value
    }
}

struct Entry<K, V> {
    key: K,
    value: V,
}

impl<K, V> map::EntryValue for Entry<K, V> {
    type Key = K;
    type Value = V;
    fn into_pair(self) -> (K, V) {
        (self.key, self.value)
    }
}

impl<K: FromXmlValue, V: FromXmlEvents> FromXmlEvents for Entry<K, V> {
    fn element_state() -> impl ElementState<Self> {
        let mut started = false;
        let mut key = None;
        let mut value = None;
        let mut active = None;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if !started {
                events::reject_nil(event, names)?;
                let XmlEvent::StartElement { attributes, .. } = event else {
                    return Err(Error::mapping("expected map entry"));
                };
                let lexical = events::attribute(attributes, names, "key", None)
                    .ok_or_else(|| map::missing("key"))?;
                key = Some(
                    K::parse_xml_value(lexical)
                        .map_err(|source| Error::invalid_value("key", source).at_field("key"))?,
                );
                started = true;
                return Ok(None);
            }
            if active.is_none() {
                if super::option::insignificant(event) {
                    return Ok(None);
                }
                match event {
                    XmlEvent::StartElement { expanded, .. }
                        if events::matches_name(names, *expanded, "value", None) =>
                    {
                        if value.is_some() {
                            return Err(
                                Error::DuplicateField(String::from("value")).at_field("value")
                            );
                        }
                        active = Some(V::element_state());
                    }
                    XmlEvent::EndElement { .. } => {
                        return Ok(Some(Self {
                            key: key.take().ok_or_else(|| map::missing("key"))?,
                            value: value.take().ok_or_else(|| map::missing("value"))?,
                        }));
                    }
                    _ => return Err(Error::mapping("attribute map entry requires a value child")),
                }
            }
            if let Some(state) = &mut active
                && let Some(decoded) = state
                    .push(event, names, context)
                    .map_err(|error| error.at_field("value"))?
            {
                value = Some(decoded);
                active = None;
            }
            Ok(None)
        }
    }
}

impl<M: map::Input> FromXmlEvents for AttributeMap<M>
where
    M::Key: FromXmlValue,
    M::Value: FromXmlEvents,
{
    fn element_state() -> impl ElementState<Self> {
        let mut state = map::state::<M, Entry<M::Key, M::Value>>();
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            state
                .push(event, names, context)
                .map(|value| value.map(Self::new))
        }
    }
}

fn entry_source<'a, K: ToXmlValue, V: ToXmlEvents>(
    key: &'a K,
    value: &'a V,
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    let mut phase = 0;
    let mut active = None;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if phase == 0 {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            let key =
                events::format(&key.xml_value(), context).map_err(|error| error.at_field("key"))?;
            phase = 1;
            return events::start(name, vec![(XmlName::new("key"), key)], names).map(Some);
        }
        if phase == 1 {
            if active.is_none() {
                context
                    .limits()
                    .check(Limit::Depth, context.depth().saturating_add(1))
                    .map_err(|error| error.at_field("value"))?;
                active = Some(value.element_source(XmlName::new("value")));
            }
            if let Some(source) = &mut active
                && let Some(event) = source
                    .next(names, text, context)
                    .map_err(|error| error.at_field("value"))?
            {
                return Ok(Some(event));
            }
            phase = 2;
        }
        if phase == 2 {
            phase =
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases three and four are both terminal: all event-producing branches test only zero, one or two.")]
                3;
            return events::end(name, names).map(Some);
        }
        Ok(None)
    }
}

impl<M: map::Output> ToXmlEvents for AttributeMap<M>
where
    M::Key: ToXmlValue,
    M::Value: ToXmlEvents,
{
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        sequence::source_with(
            self.value.entries(),
            name,
            XmlName::new("entry"),
            |(key, value), name| entry_source(key, value, name),
        )
    }
}

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::{FromXmlElement, derive_support::dom};
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::{ToXmlElement, scalar},
    };

    impl<K: FromXmlValue, V: FromXmlElement> FromXmlElement for Entry<K, V> {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            dom::reject_nil_with_context(elem, context)?;
            context.enter_element()?;
            let result = (|| {
                let lexical = elem
                    .attribute_ns(None, "key")
                    .ok_or_else(|| map::missing("key"))?;
                context
                    .limits()
                    .check(Limit::ScalarBytes, lexical.len())
                    .map_err(|error| error.at_field("key"))?;
                let key = K::parse_xml_value(&lexical)
                    .map_err(|source| Error::invalid_value("key", source).at_field("key"))?;
                let [key_child, value] = map::element::children(elem, context)?;
                if key_child.is_some() {
                    return Err(Error::mapping("attribute map entry requires a value child"));
                }
                let value = V::from_xml_element_with_context(
                    value.ok_or_else(|| map::missing("value"))?,
                    context,
                )
                .map_err(|error| error.at_field("value"))?;
                Ok(Self { key, value })
            })();
            context.leave_element();
            result
        }
    }

    impl<M: map::Input> FromXmlElement for AttributeMap<M>
    where
        M::Key: FromXmlValue,
        M::Value: FromXmlElement,
    {
        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            map::element::read::<M, Entry<M::Key, M::Value>, S>(elem, context).map(Self::new)
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<M: map::Output> ToXmlElement for AttributeMap<M>
    where
        M::Key: ToXmlValue,
        M::Value: ToXmlElement,
    {
        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            sequence::element::append_with(
                self.value.entries(),
                parent,
                name,
                XmlName::new("entry"),
                context,
                |(key, value), parent, name, context| {
                    context.enter_element()?;
                    let result = (|| {
                        let lexical = events::format(&key.xml_value(), context)
                            .map_err(|error| error.at_field("key"))?;
                        let mut elem =
                            parent.append_element_ns(name.namespace, name.prefix, name.local)?;
                        elem.set_attribute("key", lexical)?;
                        value
                            .append_xml_element_with_context(
                                &mut elem.as_node_mut(),
                                XmlName::new("value"),
                                context,
                            )
                            .map_err(|error| error.at_field("value"))?;
                        Ok(())
                    })();
                    context.leave_element();
                    result
                },
            )
        }
        fn write_xml_element_with_context(
            &self,
            name: XmlName<'_>,
            out: &mut String,
            context: &mut Context,
        ) -> Result<(), Error> {
            sequence::element::write_with(
                self.value.entries(),
                name,
                XmlName::new("entry"),
                out,
                context,
                |(key, value), name, out, context| {
                    context.enter_element()?;
                    context.replace_element_namespace(name);
                    let result = (|| {
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 67c44e7f46a0: The enclosing sequence supplies the fixed unqualified entry name; write_open_start has no fallible namespace attribute to emit.")]
                        scalar::write_open_start(name, out, context)?;
                        out.push_str(" key=\"");
                        context
                            .write_attribute(&key.xml_value(), out)
                            .map_err(|error| error.at_field("key"))?;
                        out.push_str("\">");
                        value
                            .write_xml_element_with_context(XmlName::new("value"), out, context)
                            .map_err(|error| error.at_field("value"))?;
                        scalar::write_close(name, out);
                        Ok(())
                    })();
                    context.leave_element();
                    result
                },
            )
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(all(test, feature = "readonly-dom"))]
#[path = "dec06_dom_regressions.rs"]
mod dec06_dom_regressions;

#[cfg(test)]
#[path = "dec06_event_regressions.rs"]
mod dec06_event_regressions;

#[cfg(test)]
#[path = "dec10_regressions.rs"]
mod dec10_regressions;

#[cfg(test)]
mod tests {
    use alloc::string::{String, ToString};

    use super::Entry;
    use crate::serialization::element_state::NativeState as _;
    use crate::serialization::{Context, FromXmlEvents, Limits};
    use crate::{Interner, XmlEvent};
    use alloc::vec;

    #[test]
    fn a_completed_entry_reports_the_missing_taken_key_on_reuse() {
        let mut names = Interner::new();
        let mut context = Context::new(Limits::default());
        let mut state = Entry::<String, String>::element_state();
        let root = super::events::start(
            crate::XmlName::new("entry"),
            vec![(crate::XmlName::new("key"), String::from("k"))],
            &mut names,
        )
        .expect("entry");
        let child =
            super::events::start(crate::XmlName::new("value"), vec![], &mut names).expect("value");
        let child_end =
            super::events::end(crate::XmlName::new("value"), &mut names).expect("value end");
        let root_end =
            super::events::end(crate::XmlName::new("entry"), &mut names).expect("entry end");
        for event in [root, child, XmlEvent::Text("v".into()), child_end] {
            assert!(
                state
                    .push(&event, &names, &mut context)
                    .expect("content")
                    .is_none()
            );
        }
        assert!(
            state
                .push(&root_end, &names, &mut context)
                .expect("complete")
                .is_some()
        );
        assert_eq!(
            state
                .push(&root_end, &names, &mut context)
                .err()
                .expect("taken key")
                .to_string(),
            "key: missing field 'key'"
        );
    }

    #[test]
    fn entry_output_depth_checks_precede_custom_value_sources() {
        use crate::serialization::event_source::NativeSource as _;
        use crate::serialization::{EventSource, Limit, ToXmlEvents};
        struct Bare;
        impl ToXmlEvents for Bare {
            fn element_source<'a>(&'a self, _: crate::XmlName<'a>) -> impl EventSource + 'a {
                |_: &mut Interner, _: &mut String, _: &mut Context| Ok(None)
            }
        }
        let mut names = Interner::new();
        let mut text = String::new();
        for maximum in [0, 1] {
            let mut source = super::entry_source(&"k", &Bare, crate::XmlName::new("entry"));
            let mut context = Context::new(Limits::default().with_depth(maximum));
            let result = source.next(&mut names, &mut text, &mut context);
            if maximum == 0 {
                assert!(matches!(
                    result,
                    Err(crate::serialization::Error::LimitExceeded {
                        limit: Limit::Depth,
                        maximum: 0
                    })
                ));
            } else {
                assert!(result.expect("one level is sufficient").is_some());
                let mut context = Context::new(Limits::default().with_depth(0));
                assert!(matches!(source.next(&mut names, &mut text, &mut context),
                    Err(error) if matches!(error.cause(), crate::serialization::Error::LimitExceeded { limit: Limit::Depth, maximum: 0 })));
            }
        }
        let mut source = super::entry_source(&"k", &Bare, crate::XmlName::new("entry"));
        let mut context = Context::new(Limits::default().with_depth(1));
        assert!(
            source
                .next(&mut names, &mut text, &mut context)
                .expect("root")
                .is_some()
        );
        assert!(
            source
                .next(&mut names, &mut text, &mut context)
                .expect("custom child needs one level")
                .is_some()
        );
    }

    #[test]
    fn entries_must_start_with_an_element() {
        let mut context = Context::new(Limits::default());
        let names = Interner::new();
        let error = <Entry<String, String> as FromXmlEvents>::element_state()
            .push(&XmlEvent::EndDocument, &names, &mut context)
            .err();
        assert_eq!(
            error.map(|error| error.to_string()).as_deref(),
            Some("expected map entry")
        );
    }
}
