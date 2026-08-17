use alloc::{string::String, vec, vec::Vec};

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents};
use crate::serialization::FromXmlValue;
use crate::{Interner, XmlEvent, XmlName};

pub(crate) const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

pub(super) fn parse_nil(value: &str) -> Result<bool, Error> {
    bool::parse_xml_value(value).map_err(|source| Error::invalid_value("nil", source))
}

pub(crate) fn insignificant(event: &XmlEvent<'_>) -> bool {
    match event {
        XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } => true,
        XmlEvent::Text(text) | XmlEvent::CData(text) => text
            .as_str()
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r')),
        _ => false,
    }
}

fn nil_name(name: XmlName<'_>) -> XmlName<'static> {
    XmlName {
        local: "nil",
        namespace: Some(XSI),
        prefix: Some(nil_prefix(name)),
    }
}

fn nil_prefix(name: XmlName<'_>) -> &'static str {
    if name.prefix == Some("xsi") && name.namespace != Some(XSI) {
        "xsi1"
    } else {
        "xsi"
    }
}

#[cfg(test)]
mod campaign_prefixes {
    use super::*;

    #[test]
    fn campaign_nil_prefix_reuses_xsi_only_when_it_is_not_bound_elsewhere() {
        assert_eq!(
            nil_prefix(XmlName {
                local: "v",
                namespace: Some(XSI),
                prefix: Some("xsi")
            }),
            "xsi"
        );
        assert_eq!(
            nil_prefix(XmlName {
                local: "v",
                namespace: Some("urn:other"),
                prefix: Some("xsi")
            }),
            "xsi1"
        );
        assert_eq!(
            nil_prefix(XmlName {
                local: "v",
                namespace: Some(XSI),
                prefix: Some("p")
            }),
            "xsi"
        );
    }
}
impl<T: FromXmlEvents> FromXmlEvents for Option<T> {
    const IS_OPTION: bool = true;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;

    fn element_state() -> impl ElementState<Self> {
        let mut phase = 0;
        let mut inner = None;
        let mut value = None;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if phase == 0 {
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected option element"));
                }
                if events::nil(event, names)? {
                    phase = 1;
                    return Ok(None);
                }
                if T::IS_OPTION {
                    phase = 3;
                    return Ok(None);
                }
                phase = 2;
            }
            if phase == 1 {
                return match event {
                    XmlEvent::EndElement { .. } => {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                        phase = 6;
                        Ok(Some(None))
                    }
                    XmlEvent::Comment(_) | XmlEvent::ProcessingInstruction { .. } => Ok(None),
                    XmlEvent::Text(text) | XmlEvent::CData(text) if text.as_str().is_empty() => {
                        Ok(None)
                    }
                    _ => Err(Error::mapping("null element contains value content")),
                };
            }
            if phase == 3 {
                if insignificant(event) {
                    return Ok(None);
                }
                match event {
                    XmlEvent::StartElement { expanded, .. }
                        if events::matches_name(names, *expanded, "some", None) =>
                    {
                        phase = 4;
                    }
                    _ => return Err(Error::mapping("nested option requires one 'some' element")),
                }
            }
            if phase == 2 || phase == 4 {
                let state = inner.get_or_insert_with(T::element_state);
                if let Some(decoded) = state.push(event, names, context)? {
                    if phase == 2 {
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                        phase = 6;
                        return Ok(Some(Some(decoded)));
                    }
                    value = Some(decoded);
                    inner = None;
                    phase = 5;
                }
                return Ok(None);
            }
            if phase == 5 {
                if insignificant(event) {
                    return Ok(None);
                }
                if matches!(event, XmlEvent::EndElement { .. }) {
                    // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "All phases above five use the same completed-state error, so seven is equivalent to six.")]
                    phase = 6;
                    return Ok(value.take().map(Some));
                }
                return Err(Error::mapping(
                    "nested option requires exactly one 'some' element",
                ));
            }
            Err(Error::mapping("option mapping is already complete"))
        }
    }
}

impl<T: ToXmlEvents> ToXmlEvents for Option<T> {
    const IS_OPTION: bool = true;
    const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
    const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
    const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;

    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        source(self.as_ref(), name)
    }
}

pub(super) fn source<'a, T: ToXmlEvents + ?Sized>(
    value: Option<&'a T>,
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    let mut phase = 0;
    let mut inner = None;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if phase == 0 {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            phase = 1;
            if value.is_none() {
                let value = events::format(&"true", context)?;
                return events::start(name, vec![(nil_name(name), value)], names).map(Some);
            }
            if T::IS_OPTION {
                return events::start(name, Vec::new(), names).map(Some);
            }
        }
        if phase == 1 {
            if let Some(value) = value {
                if inner.is_none() {
                    context
                        .limits()
                        .check(Limit::Depth, context.depth().saturating_add(1))?;
                }
                let source = inner.get_or_insert_with(|| {
                    value.element_source(if T::IS_OPTION {
                        XmlName::new("some")
                    } else {
                        name
                    })
                });
                if let Some(event) = source.next(names, text, context)? {
                    return Ok(Some(event));
                }
            }
            phase =
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases two and three are both terminal; event generation is confined to phases zero and one.")]
                2;
            if value.is_none() || T::IS_OPTION {
                return events::end(name, names).map(Some);
            }
        }
        Ok(None)
    }
}

#[cfg(feature = "dom")]
mod element {
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::FromXmlElement;
    use crate::serialization::derive_support::dom;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::{ElementMut, NodeMut},
        crate::serialization::ToXmlElement,
    };

    impl<T: FromXmlElement> FromXmlElement for Option<T> {
        const IS_OPTION: bool = true;
        const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
        const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;

        fn from_xml_element_with_context<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
        ) -> Result<Self, Error> {
            let is_nil = dom::nil_with_context(elem, context)?;
            if !is_nil && !T::IS_OPTION {
                return T::from_xml_element_with_context(elem, context).map(Some);
            }
            context.enter_element()?;
            let result = (|| {
                if is_nil {
                    return Ok(None);
                }
                let mut children = elem.as_node().child_elements();
                let child = children
                    .next()
                    .ok_or_else(|| Error::mapping("nested option requires one 'some' element"))?;
                if child.local_name() != "some"
                    || child.namespace_uri().is_some()
                    || children.next().is_some()
                {
                    return Err(Error::mapping(
                        "nested option requires exactly one 'some' element",
                    ));
                }
                for node in elem.as_node().children() {
                    if matches!(node.kind(), crate::NodeKind::Text | crate::NodeKind::CData) {
                        let text = node.string_value();
                        context.observe_text(&text)?;
                        if !text
                            .bytes()
                            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
                        {
                            return Err(Error::mapping("unexpected text in nested option"));
                        }
                    }
                }
                T::from_xml_element_with_context(child, context).map(Some)
            })();
            context.leave_element();
            result
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl<T: ToXmlElement> ToXmlElement for Option<T> {
        const IS_OPTION: bool = true;
        const ROOT_LOCAL: Option<&'static str> = T::ROOT_LOCAL;
        const ROOT_NAMESPACE: Option<&'static str> = T::ROOT_NAMESPACE;
        const ROOT_PREFIX: Option<&'static str> = T::ROOT_PREFIX;

        fn append_xml_element_with_context<'a>(
            &self,
            parent: &'a mut NodeMut<'_>,
            name: XmlName<'_>,
            context: &mut Context,
        ) -> Result<ElementMut<'a>, Error> {
            if let Some(value) = self
                && !T::IS_OPTION
            {
                return value.append_xml_element_with_context(parent, name, context);
            }
            events::validate_name(name)?;
            context.enter_element()?;
            let result = (|| {
                let parent = parent;
                let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
                if let Some(value) = self {
                    value.append_xml_element_with_context(
                        &mut elem.as_node_mut(),
                        XmlName::new("some"),
                        context,
                    )?;
                } else {
                    let value = events::format(&"true", context)?;
                    let attr = nil_name(name);
                    elem.set_attribute_ns(attr.namespace, attr.prefix, attr.local, value)?;
                }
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
            if let Some(value) = self
                && !T::IS_OPTION
            {
                return value.write_xml_element_with_context(name, out, context);
            }
            events::validate_name(name)?;
            context.enter_element()?;
            let previous_namespace = context.replace_element_namespace(name);
            let result = (|| {
                super::super::scalar::write_open(name, out, context)?;
                if let Some(value) = self {
                    value.write_xml_element_with_context(XmlName::new("some"), out, context)?;
                    super::super::scalar::write_close(name, out);
                } else {
                    context.limits().check(Limit::ScalarBytes, 4)?;
                    out.pop();
                    let prefix = nil_prefix(name);
                    if name.prefix != Some(prefix) {
                        out.push_str(" xmlns:");
                        out.push_str(prefix);
                        out.push_str("=\"");
                        out.push_str(XSI);
                        out.push('"');
                    }
                    out.push(' ');
                    out.push_str(prefix);
                    out.push_str(":nil=\"true\"/>");
                }
                Ok(())
            })();
            context.replace_default_namespace(previous_namespace);
            context.leave_element();
            result
        }
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;
    use crate::XmlText;
    use crate::serialization::borrowed::NativeBorrowedState as _;
    use crate::serialization::{FromXmlEventsBorrowed, Limits};
    #[cfg(feature = "std")]
    use core::cell::Cell;

    fn header(names: &mut Interner, nil: Option<&str>) -> XmlEvent<'static> {
        let attributes = nil
            .into_iter()
            .map(|value| {
                (
                    XmlName {
                        local: "nil",
                        namespace: Some(XSI),
                        prefix: Some("xsi"),
                    },
                    String::from(value),
                )
            })
            .collect();
        events::start(XmlName::new("v"), attributes, names).expect("header")
    }

    fn owned<T: FromXmlEvents>(
        input: &[XmlEvent<'static>],
        names: &Interner,
    ) -> Vec<Result<Option<T>, Error>> {
        let limits = Limits::default();
        let mut context = Context::new(limits);
        let mut state = T::element_state();
        input
            .iter()
            .map(|event| state.push(event, names, &mut context))
            .collect()
    }

    fn borrowed<T: FromXmlEventsBorrowed<'static>>(
        input: &[XmlEvent<'static>],
        names: &Interner,
    ) -> Vec<Result<Option<T>, Error>> {
        let limits = Limits::default();
        let mut context = Context::new(limits);
        let mut state = T::borrowed_element_state();
        input
            .iter()
            .map(|event| state.push_raw(event, names, &mut context))
            .collect()
    }

    #[test]
    fn null_option_states_accept_empty_text_but_report_value_content() {
        let mut names = Interner::new();
        let start = header(&mut names, Some("true"));
        let end = events::end(XmlName::new("v"), &mut names).expect("end");
        let valid = [
            start.clone(),
            XmlEvent::Text(XmlText::from("")),
            XmlEvent::CData(XmlText::from("")),
            end,
        ];
        for results in [
            owned::<Option<u32>>(&valid, &names),
            borrowed::<Option<u32>>(&valid, &names),
        ] {
            assert!(results[..3].iter().all(|value| matches!(value, Ok(None))));
            assert!(matches!(results.last(), Some(Ok(Some(None)))));
        }
        for event in [
            XmlEvent::Text(XmlText::from(" ")),
            XmlEvent::CData(XmlText::from("value")),
        ] {
            let input = [start.clone(), event];
            for results in [
                owned::<Option<u32>>(&input, &names),
                borrowed::<Option<u32>>(&input, &names),
            ] {
                assert_eq!(
                    results[1].as_ref().expect_err("null content").to_string(),
                    "null element contains value content"
                );
            }
        }
        let invalid = [header(&mut names, Some("invalid"))];
        let results = borrowed::<Option<u32>>(&invalid, &names);
        let _error = results[0].as_ref().expect_err("invalid xsi:nil");
    }

    #[test]
    fn option_states_reject_events_after_each_terminal_value() {
        let mut names = Interner::new();
        let some = header(&mut names, None);
        let none = header(&mut names, Some("true"));
        let end = events::end(XmlName::new("v"), &mut names).expect("end");
        for prefix in [
            vec![some, XmlEvent::Text(XmlText::from("7")), end.clone()],
            vec![none, end],
        ] {
            for after in [
                XmlEvent::Text(XmlText::from("")),
                events::start(XmlName::new("other"), Vec::new(), &mut names).expect("other"),
                events::end(XmlName::new("v"), &mut names).expect("extra end"),
            ] {
                let mut input = prefix.clone();
                input.push(after);
                for results in [
                    owned::<Option<u32>>(&input, &names),
                    borrowed::<Option<u32>>(&input, &names),
                ] {
                    assert!(matches!(results[results.len() - 2], Ok(Some(_))));
                    assert_eq!(
                        results
                            .last()
                            .expect("last")
                            .as_ref()
                            .expect_err("complete mapping")
                            .to_string(),
                        "option mapping is already complete"
                    );
                }
            }
        }
    }

    #[test]
    fn nested_option_states_report_missing_extra_and_invalid_some_values() {
        let mut names = Interner::new();
        let start = header(&mut names, None);
        let some = events::start(XmlName::new("some"), Vec::new(), &mut names).expect("some");
        let some_end = events::end(XmlName::new("some"), &mut names).expect("some end");
        let end = events::end(XmlName::new("v"), &mut names).expect("end");
        let extra = events::start(XmlName::new("extra"), Vec::new(), &mut names).expect("extra");
        for input in [
            vec![start.clone(), extra.clone()],
            vec![start.clone(), end.clone()],
        ] {
            for results in [
                owned::<Option<Option<u32>>>(&input, &names),
                borrowed::<Option<Option<u32>>>(&input, &names),
            ] {
                assert_eq!(
                    results
                        .last()
                        .expect("last")
                        .as_ref()
                        .expect_err("missing some")
                        .to_string(),
                    "nested option requires one 'some' element"
                );
            }
        }
        let prefix = vec![start, some, XmlEvent::Text(XmlText::from("7")), some_end];
        let mut invalid = prefix.clone();
        invalid.push(extra);
        for results in [
            owned::<Option<Option<u32>>>(&invalid, &names),
            borrowed::<Option<Option<u32>>>(&invalid, &names),
        ] {
            assert_eq!(
                results
                    .last()
                    .expect("last")
                    .as_ref()
                    .expect_err("extra some")
                    .to_string(),
                "nested option requires exactly one 'some' element"
            );
        }
        let mut complete = prefix.clone();
        complete.push(end.clone());
        complete.push(XmlEvent::Text(XmlText::from("")));
        complete.push(end);
        for results in [
            owned::<Option<Option<u32>>>(&complete, &names),
            borrowed::<Option<Option<u32>>>(&complete, &names),
        ] {
            assert!(matches!(results[prefix.len()], Ok(Some(Some(Some(7))))));
            for result in &results[prefix.len() + 1..] {
                assert_eq!(
                    result.as_ref().expect_err("complete mapping").to_string(),
                    "option mapping is already complete"
                );
            }
        }
        invalid = prefix;
        invalid[2] = XmlEvent::Text(XmlText::from("not a number"));
        for results in [
            owned::<Option<Option<u32>>>(&invalid, &names),
            borrowed::<Option<Option<u32>>>(&invalid, &names),
        ] {
            assert_eq!(
                results
                    .last()
                    .expect("last")
                    .as_ref()
                    .expect_err("scalar failure")
                    .category(),
                crate::ErrorCategory::InvalidInput
            );
        }
        let missing_header = [XmlEvent::Text(XmlText::from("value"))];
        assert_eq!(
            borrowed::<Option<u32>>(&missing_header, &names)[0]
                .as_ref()
                .expect_err("missing header")
                .to_string(),
            "expected option element"
        );
    }

    #[cfg(feature = "std")]
    std::thread_local! {
        static RELEASES: Cell<usize> = const { Cell::new(0) };
    }

    #[cfg(feature = "std")]
    struct DropProbe;

    #[cfg(feature = "std")]
    impl Drop for DropProbe {
        fn drop(&mut self) {
            RELEASES.with(|count| count.set(count.get() + 1));
        }
    }

    #[cfg(feature = "std")]
    #[derive(Debug)]
    struct Tracked;

    #[cfg(feature = "std")]
    fn tracked_state()
    -> impl FnMut(&crate::model::XmlEvent<'_, '_>, &mut Context) -> Result<Option<Tracked>, Error>
    {
        let probe = DropProbe;
        move |event, _| {
            let _probe = &probe;
            Ok(
                matches!(event.kind(), crate::model::EventKind::EndElement { .. })
                    .then_some(Tracked),
            )
        }
    }

    #[cfg(feature = "std")]
    impl FromXmlEvents for Tracked {
        fn element_state() -> impl crate::serialization::ElementState<Self> {
            crate::serialization::PublicState::new(tracked_state())
        }
    }

    #[cfg(feature = "std")]
    impl<'de> FromXmlEventsBorrowed<'de> for Tracked {
        fn borrowed_element_state<'state>()
        -> impl crate::serialization::BorrowedElementState<'de, Self> + 'state
        where
            Self: 'state,
            'de: 'state,
        {
            crate::serialization::PublicBorrowedState::new(tracked_state())
        }
    }

    #[cfg(feature = "std")]
    #[test]
    fn nested_options_release_completed_child_decoders_before_outer_end() {
        let mut names = Interner::new();
        let input = [
            header(&mut names, None),
            events::start(XmlName::new("some"), Vec::new(), &mut names).expect("some"),
            events::end(XmlName::new("some"), &mut names).expect("some end"),
        ];
        let end = events::end(XmlName::new("v"), &mut names).expect("end");
        for borrowed in [false, true] {
            RELEASES.with(|count| count.set(0));
            let limits = Limits::default();
            let mut context = Context::new(limits);
            if borrowed {
                let mut state = <Option<Option<Tracked>>>::borrowed_element_state();
                for event in &input {
                    assert!(
                        state
                            .push_raw(event, &names, &mut context)
                            .expect("child")
                            .is_none()
                    );
                }
                assert_eq!(RELEASES.with(Cell::get), 1);
                assert!(matches!(
                    state.push_raw(&end, &names, &mut context),
                    Ok(Some(Some(Some(Tracked))))
                ));
            } else {
                let mut state = <Option<Option<Tracked>>>::element_state();
                for event in &input {
                    assert!(
                        state
                            .push(event, &names, &mut context)
                            .expect("child")
                            .is_none()
                    );
                }
                assert_eq!(RELEASES.with(Cell::get), 1);
                assert!(matches!(
                    state.push(&end, &names, &mut context),
                    Ok(Some(Some(Some(Tracked))))
                ));
            }
            assert_eq!(RELEASES.with(Cell::get), 1);
        }
    }
}
