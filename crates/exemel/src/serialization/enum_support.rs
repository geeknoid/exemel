//! Incremental framing shared by enum mappings.

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource};
use crate::{Interner, XmlEvent};
use alloc::string::String;

#[derive(Debug)]
pub enum Either<A, B> {
    Left(A),
    Right(B),
}

impl<A: EventSource, B: EventSource> EventSource for Either<A, B> {
    fn next_event(
        &mut self,
        context: &mut super::EventContext<'_>,
    ) -> Result<Option<super::GeneratedEvent>, Error> {
        match self {
            Self::Left(source) => source.next_event(context),
            Self::Right(source) => source.next_event(context),
        }
    }
}

pub(crate) fn state<T>(payload: impl ElementState<T>) -> impl ElementState<T> {
    state_with_policy(payload, false)
}

pub fn state_with_policy<T>(
    mut payload: impl ElementState<T>,
    deny_unknown: bool,
) -> impl ElementState<T> {
    let mut started = false;
    let mut depth = 0usize;
    let mut value = None;
    let mut finished = false;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if finished {
            return Err(Error::mapping("enum mapping is already complete"));
        }
        if !started {
            events::reject_nil(event, names)?;
            let XmlEvent::StartElement { attributes, .. } = event else {
                return Err(Error::mapping("expected enum wrapper"));
            };
            if deny_unknown {
                for attr in attributes {
                    if !events::matches_name(
                        names,
                        attr.expanded,
                        "nil",
                        Some("http://www.w3.org/2001/XMLSchema-instance"),
                    ) {
                        return Err(Error::UnknownField(String::from(
                            names.resolve(attr.expanded.local),
                        )));
                    }
                }
            }
            started = true;
            return Ok(None);
        }
        if depth == 0 {
            if super::option::insignificant(event) {
                return Ok(None);
            }
            match event {
                XmlEvent::StartElement { .. } if value.is_none() => {}
                XmlEvent::EndElement { .. } => {
                    finished = true;
                    return value
                        .take()
                        .map(Some)
                        .ok_or_else(|| Error::mapping("missing enum variant"));
                }
                _ => return Err(Error::mapping("expected exactly one enum variant child")),
            }
        }
        match event {
            XmlEvent::StartElement { .. } => depth += 1,
            XmlEvent::EndElement { .. } => depth -= 1,
            _ => {}
        }
        if let Some(decoded) = payload.push(event, names, context)? {
            if depth != 0 {
                return Err(Error::mapping(
                    "enum payload completed before its closing element",
                ));
            }
            value = Some(decoded);
        } else if depth == 0 {
            return Err(Error::mapping("incomplete enum payload"));
        }
        Ok(None)
    }
}

pub fn discard<T>(mut value: Option<T>) -> impl ElementState<T> {
    let mut depth = 0usize;
    move |event: &XmlEvent<'_>, _: &Interner, _: &mut Context| {
        match event {
            XmlEvent::StartElement { .. } => depth += 1,
            XmlEvent::EndElement { .. } => {
                depth = depth
                    .checked_sub(1)
                    .ok_or_else(|| Error::mapping("unexpected enum end"))?;
                if depth == 0 {
                    return Ok(value.take());
                }
            }
            _ => {}
        }
        Ok(None)
    }
}

#[cfg(feature = "dom")]
pub(crate) fn read<T, S: crate::dom::Navigator + ?Sized>(
    elem: crate::dom::ElementRef<'_, S>,
    context: &mut Context,
    decode: impl FnOnce(crate::dom::ElementRef<'_, S>, &mut Context) -> Result<T, Error>,
) -> Result<T, Error> {
    read_with_policy(elem, context, false, decode)
}

#[cfg(feature = "dom")]
pub fn read_with_policy<T, S: crate::dom::Navigator + ?Sized>(
    elem: crate::dom::ElementRef<'_, S>,
    context: &mut Context,
    deny_unknown: bool,
    decode: impl FnOnce(crate::dom::ElementRef<'_, S>, &mut Context) -> Result<T, Error>,
) -> Result<T, Error> {
    super::derive_support::dom::reject_nil_with_context(elem, context)?;
    context.enter_element()?;
    let result = (|| {
        if deny_unknown {
            for attr in elem.attributes() {
                if attr.local_name() != "nil"
                    || attr.namespace_uri() != Some("http://www.w3.org/2001/XMLSchema-instance")
                {
                    return Err(Error::UnknownField(String::from(attr.local_name())));
                }
            }
        }
        let text = super::derive_support::dom::direct_text_cow(elem, context)?;
        if !text
            .bytes()
            .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            return Err(Error::mapping("unexpected enum text"));
        }
        let mut children = elem.as_node().child_elements();
        let child = children
            .next()
            .ok_or_else(|| Error::mapping("missing enum variant"))?;
        if children.next().is_some() {
            return Err(Error::mapping("expected exactly one enum variant child"));
        }
        decode(child, context)
    })();
    context.leave_element();
    result
}
use super::element_state::NativeState as _;

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use super::*;
    use crate::XmlName;
    use crate::serialization::{FromXmlEvents, Limits};

    #[test]
    fn enum_wrapper_policy_controls_extra_attributes_and_reports_invalid_nil() {
        let mut names = Interner::new();
        let header = events::start(
            XmlName::new("wrapper"),
            vec![(XmlName::new("extra"), String::from("value"))],
            &mut names,
        )
        .expect("header");
        for deny in [false, true] {
            let mut state = state_with_policy(u32::element_state(), deny);
            let result = state.push(&header, &names, &mut Context::new(Limits::default()));
            if deny {
                assert!(
                    matches!(result.expect_err("unknown attribute"), Error::UnknownField(name) if name == "extra")
                );
            } else {
                assert!(matches!(result, Ok(None)));
            }
        }
        let nil = events::start(
            XmlName::new("wrapper"),
            vec![(
                XmlName {
                    local: "nil",
                    namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
                    prefix: Some("xsi"),
                },
                String::from("invalid"),
            )],
            &mut names,
        )
        .expect("nil header");
        let mut state = state_with_policy(u32::element_state(), false);
        assert_eq!(
            state
                .push(&nil, &names, &mut Context::new(Limits::default()))
                .expect_err("invalid nil")
                .category(),
            crate::ErrorCategory::InvalidInput
        );
    }

    #[test]
    fn enum_wrappers_report_missing_and_additional_variants_before_payload_reuse() {
        let mut names = Interner::new();
        let wrapper = events::start(XmlName::new("wrapper"), vec![], &mut names).expect("wrapper");
        let close = events::end(XmlName::new("wrapper"), &mut names).expect("wrapper end");
        let variant = events::start(XmlName::new("variant"), vec![], &mut names).expect("variant");
        let end = events::end(XmlName::new("variant"), &mut names).expect("variant end");
        let mut context = Context::new(Limits::default());
        let mut empty = state_with_policy(u32::element_state(), false);
        empty.push(&wrapper, &names, &mut context).expect("header");
        assert_eq!(
            empty
                .push(&close, &names, &mut context)
                .expect_err("missing variant")
                .to_string(),
            "missing enum variant"
        );
        let mut state = state_with_policy(u32::element_state(), false);
        for event in [&wrapper, &variant, &XmlEvent::Text("7".into()), &end] {
            assert!(
                state
                    .push(event, &names, &mut context)
                    .expect("payload")
                    .is_none()
            );
        }
        assert_eq!(
            state
                .push(&variant, &names, &mut context)
                .expect_err("extra variant")
                .to_string(),
            "expected exactly one enum variant child"
        );
        let mut text = state_with_policy(u32::element_state(), false);
        text.push(&wrapper, &names, &mut context).expect("header");
        assert_eq!(
            text.push(&XmlEvent::Text("unexpected".into()), &names, &mut context)
                .expect_err("unclaimed text")
                .to_string(),
            "expected exactly one enum variant child"
        );
    }
}
