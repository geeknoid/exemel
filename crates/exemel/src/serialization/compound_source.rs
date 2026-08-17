use alloc::string::String;

use super::{Context, EventSource, IntoXmlEvents, ordered};
use crate::{Interner, XmlName};

pub(super) fn cons_with<'a, S: EventSource + 'a>(
    make: impl FnOnce() -> S + 'a,
    index: usize,
    mut tail: impl EventSource + 'a,
) -> impl EventSource + 'a {
    let mut make = Some(make);
    let mut active = None;
    move |names: &mut Interner, text: &mut String, context: &mut Context| {
        if make.is_some() {
            ordered::check_item(index, context)?;
            active = make.take().map(|make| make());
        }
        if let Some(source) = &mut active
            && let Some(event) = source
                .next(names, text, context)
                .map_err(|error| error.at_index(index))?
        {
            return Ok(Some(event));
        }
        active = None;
        tail.next(names, text, context)
    }
}

pub(super) fn cons<'a>(
    value: impl IntoXmlEvents + 'a,
    index: usize,
    tail: impl EventSource + 'a,
) -> impl EventSource + 'a {
    cons_with(
        move || value.into_element_source(ordered::ITEM),
        index,
        tail,
    )
}

pub(super) fn one<'a>(
    value: (impl IntoXmlEvents + 'a,),
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    ordered::source(name, cons(value.0, 0, ordered::empty_source()))
}

pub(super) fn pair<'a>(
    value: (impl IntoXmlEvents + 'a, impl IntoXmlEvents + 'a),
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    ordered::source(
        name,
        cons(value.0, 0, cons(value.1, 1, ordered::empty_source())),
    )
}

pub(super) fn four<'a>(
    value: (
        impl IntoXmlEvents + 'a,
        impl IntoXmlEvents + 'a,
        impl IntoXmlEvents + 'a,
        impl IntoXmlEvents + 'a,
    ),
    name: XmlName<'a>,
) -> impl EventSource + 'a {
    ordered::source(
        name,
        cons(
            value.0,
            0,
            cons(
                value.1,
                1,
                cons(value.2, 2, cons(value.3, 3, ordered::empty_source())),
            ),
        ),
    )
}
use super::event_source::NativeSource as _;
