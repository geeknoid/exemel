//! Shared implementation of fixed-length, ordered element mappings.

use alloc::{string::String, vec::Vec};

use super::derive_support::events;
use super::{Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents};
use crate::{Interner, XmlEvent, XmlName};

pub const ITEM: XmlName<'static> = XmlName::new("item");

#[must_use]
pub fn length_error(index: usize) -> Error {
    Error::mapping("incorrect number of ordered items").at_index(index)
}

pub fn check_item(index: usize, context: &Context) -> Result<(), Error> {
    context
        .collection_entries(index.saturating_add(1))
        .and_then(|()| {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))
        })
        .map_err(|error| error.at_index(index))
}

pub fn state<T>(length: usize, mut items: impl ElementState<T>) -> impl ElementState<T> {
    let mut started = false;
    let mut finished = false;
    let mut depth = 0usize;
    let mut count = 0usize;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if finished {
            return Err(Error::mapping("ordered mapping is already complete"));
        }
        if !started {
            events::reject_nil(event, names)?;
            if !matches!(event, XmlEvent::StartElement { .. }) {
                return Err(Error::mapping("expected ordered wrapper"));
            }
            started = true;
            return Ok(None);
        }
        if depth == 0 {
            if super::option::insignificant(event) {
                return Ok(None);
            }
            match event {
                XmlEvent::StartElement { expanded, .. } => {
                    if count == length {
                        return Err(length_error(count));
                    }
                    if !events::matches_name(names, *expanded, "item", None) {
                        return Err(Error::mapping("unexpected ordered item name").at_index(count));
                    }
                    context
                        .collection_entries(count.saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                }
                XmlEvent::EndElement { .. } => {
                    if count != length {
                        return Err(length_error(count));
                    }
                    finished = true;
                    return items.push(event, names, context);
                }
                _ => return Err(Error::mapping("unexpected ordered content").at_index(count)),
            }
        }
        match event {
            XmlEvent::StartElement { .. } => depth += 1,
            XmlEvent::EndElement { .. } => {
                depth -= 1;
                if depth == 0 {
                    count += 1;
                }
            }
            _ => {}
        }
        items.push(event, names, context)
    }
}

#[must_use]
pub(super) fn empty_state() -> impl ElementState<()> {
    |_: &XmlEvent<'_>, _: &Interner, _: &mut Context| Ok(Some(()))
}

pub(super) fn cons_state<H: FromXmlEvents, T>(
    index: usize,
    mut tail: impl ElementState<T>,
) -> impl ElementState<(H, T)> {
    let mut head = None;
    let mut active = None;
    move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
        if head.is_none() {
            let state = active.get_or_insert_with(H::element_state);
            if let Some(value) = state
                .push(event, names, context)
                .map_err(|error| error.at_index(index))?
            {
                head = Some(value);
                active = None;
            }
            Ok(None)
        } else {
            Ok(tail
                .push(event, names, context)?
                .and_then(|tail| head.take().map(|head| (head, tail))))
        }
    }
}

#[cfg(all(test, feature = "std"))]
mod campaign_cleanup {
    use super::*;
    use crate::serialization::{
        Limits, element_state::NativeState as _, event_source::NativeSource as _,
    };
    use core::cell::Cell;
    std::thread_local! {
        static DROPS: Cell<usize> = const { Cell::new(0) };
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            DROPS.with(|value| value.set(value.get() + 1));
        }
    }
    struct Value;
    impl FromXmlEvents for Value {
        fn element_state() -> impl ElementState<Self> {
            let guard = Guard;
            move |event: &XmlEvent<'_>, _: &Interner, _: &mut Context| {
                let _ = &guard;
                Ok(matches!(event, XmlEvent::EndElement { .. }).then_some(Self))
            }
        }
    }
    impl ToXmlEvents for Value {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let guard = Guard;
            let mut phase = 0;
            move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let _ = &guard;
                let event = match phase {
                    0 => Some(events::start(name, Vec::new(), names)?),
                    1 => Some(events::end(name, names)?),
                    _ => None,
                };
                phase += 1;
                Ok(event)
            }
        }
    }

    #[test]
    fn campaign_completed_ordered_states_release_the_active_head_before_the_tail() {
        DROPS.with(|value| value.set(0));
        let mut names = Interner::new();
        let start = events::start(ITEM, Vec::new(), &mut names).expect("start");
        let end = events::end(ITEM, &mut names).expect("end");
        let mut context = Context::new(Limits::default());
        let mut state = cons_state::<Value, _>(0, empty_state());
        assert!(
            state
                .push(&start, &names, &mut context)
                .expect("start")
                .is_none()
        );
        assert!(
            state
                .push(&end, &names, &mut context)
                .expect("head complete")
                .is_none()
        );
        DROPS.with(|value| assert_eq!(value.get(), 1));
    }

    #[test]
    fn campaign_completed_ordered_sources_release_the_active_head_before_the_tail() {
        fn check(mut source: impl EventSource) {
            DROPS.with(|value| value.set(0));
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(Limits::default());
            assert!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .expect("start")
                    .is_some()
            );
            assert!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .expect("end")
                    .is_some()
            );
            assert!(
                source
                    .next(&mut names, &mut text, &mut context)
                    .expect("head retired")
                    .is_none()
            );
            DROPS.with(|value| assert_eq!(value.get(), 1));
        }
        let value = Value;
        check(cons_source(&value, 0, empty_source()));
        check(crate::serialization::compound_source::cons_with(
            || value.element_source(ITEM),
            0,
            empty_source(),
        ));
    }
}

pub fn source<'a>(name: XmlName<'a>, mut items: impl EventSource + 'a) -> impl EventSource + 'a {
    let mut phase = 0;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if phase == 0 {
            context
                .limits()
                .check(Limit::Depth, context.depth().saturating_add(1))?;
            events::validate_name(name)?;
            phase = 1;
            return events::start(name, Vec::new(), names).map(Some);
        }
        if phase == 1 {
            if let Some(event) = items.next(names, text, context)? {
                return Ok(Some(event));
            }
            phase =
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Phases two and three both bypass the only active branches (zero and one) and return None without further counter changes.")]
                2;
            return events::end(name, names).map(Some);
        }
        Ok(None)
    }
}

#[must_use]
pub(super) fn empty_source() -> impl EventSource {
    |_: &mut Interner, _: &mut String, _: &mut Context| Ok(None)
}

pub(super) fn cons_source<'a, H: ToXmlEvents + ?Sized + 'a>(
    head: &'a H,
    index: usize,
    mut tail: impl EventSource + 'a,
) -> impl EventSource + 'a {
    let mut active = None;
    let mut finished = false;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if !finished {
            if active.is_none() {
                check_item(index, context)?;
                active = Some(head.element_source(ITEM));
            }
            if let Some(source) = &mut active
                && let Some(event) = source
                    .next(names, text, context)
                    .map_err(|error| error.at_index(index))?
            {
                return Ok(Some(event));
            }
            active = None;
            finished = true;
        }
        tail.next(names, text, context)
    }
}

#[cfg(feature = "dom")]
pub mod dom {
    use super::*;
    #[cfg(feature = "readwrite-dom")]
    use crate::dom::{ElementMut, NodeMut};
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::derive_support::dom;

    pub fn read<T, S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        length: usize,
        context: &mut Context,
        decode: impl FnOnce(ElementRef<'_, S>, &mut Context) -> Result<T, Error>,
    ) -> Result<T, Error> {
        dom::reject_nil_with_context(elem, context)?;
        context.enter_element()?;
        let result = (|| {
            let mut count = 0usize;
            let mut text_bytes = 0usize;
            for node in elem.as_node().children() {
                if let Some(child) = node.as_element() {
                    if count == length {
                        return Err(length_error(count));
                    }
                    if child.local_name() != "item" || child.namespace_uri().is_some() {
                        return Err(Error::mapping("unexpected ordered item name").at_index(count));
                    }
                    context
                        .collection_entries(count.saturating_add(1))
                        .map_err(|error| error.at_index(count))?;
                    count += 1;
                } else {
                    match node.kind() {
                        crate::NodeKind::Comment | crate::NodeKind::ProcessingInstruction => {}
                        crate::NodeKind::Text | crate::NodeKind::CData => {
                            let text = node.string_value();
                            text_bytes =
                                context.limits().add_scalar_bytes(text_bytes, text.len())?;
                            if !text
                                .bytes()
                                .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
                            {
                                return Err(
                                    Error::mapping("unexpected ordered content").at_index(count)
                                );
                            }
                        }
                        _ => {
                            return Err(
                                Error::mapping("unexpected ordered content").at_index(count)
                            );
                        }
                    }
                }
            }
            if count != length {
                return Err(length_error(count));
            }
            decode(elem, context)
        })();
        context.leave_element();
        result
    }

    #[cfg(feature = "readwrite-dom")]
    pub fn append<'a>(
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
        append: impl FnOnce(&mut ElementMut<'_>, &mut Context) -> Result<(), Error>,
    ) -> Result<ElementMut<'a>, Error> {
        events::validate_name(name)?;
        context.enter_element()?;
        let result = (|| {
            let parent = parent;
            let mut elem = parent.append_element_ns(name.namespace, name.prefix, name.local)?;
            append(&mut elem, context)?;
            Ok(elem)
        })();
        context.leave_element();
        result
    }

    #[cfg(feature = "readwrite-dom")]
    pub fn write(
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
        write: impl FnOnce(&mut String, &mut Context) -> Result<(), Error>,
    ) -> Result<(), Error> {
        events::validate_name(name)?;
        context.enter_element()?;
        let previous_namespace = context.replace_element_namespace(name);
        let result = (|| {
            super::super::scalar::write_open(name, out, context)?;
            write(out, context)?;
            super::super::scalar::write_close(name, out);
            Ok(())
        })();
        context.replace_default_namespace(previous_namespace);
        context.leave_element();
        result
    }
}
use super::{element_state::NativeState as _, event_source::NativeSource as _};
