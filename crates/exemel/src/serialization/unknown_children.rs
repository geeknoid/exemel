use super::field_routing::{
    FieldKind, FieldName, FromXmlEventsFields, ToXmlEventsFields, collision,
};
use core::mem;

use super::{
    BufferedElement, Context, ElementState, Error, EventSource, FromXmlEvents, Limit, ToXmlEvents,
};
use crate::{Interner, XmlEvent, XmlName};
use alloc::{string::String, vec::Vec};

/// The child elements that no named or flattened field reads.
///
/// Use it on a derived struct field with `#[xml(catch_all = "children")]`.
/// Input stores each unknown child as a [`BufferedElement`], in document order.
/// The [`Limits::buffered_bytes`](super::Limits::buffered_bytes) limit bounds the cumulative
/// buffered size of all captured children.
/// Output writes the stored children back.
///
/// # Examples
///
/// ```
/// # #[cfg(feature = "derive")] {
/// use exemel::serialization::{Context, FromXmlEvents, Limits, UnknownChildren};
///
/// #[derive(FromXmlEvents)]
/// # #[xml(crate = "exemel")]
/// struct Order {
///     id: u32,
///     #[xml(catch_all = "children")]
///     rest: UnknownChildren,
/// }
///
/// let order = Order::from_xml_str("<order><id>7</id><gift><wrap/></gift><note>fragile</note></order>")?;
/// assert_eq!(order.id, 7);
/// let names: Vec<_> = order.rest.0.iter().map(|child| child.name().local).collect();
/// assert_eq!(names, ["gift", "note"]);
///
/// // A captured child can be decoded later.
/// let note: String = order.rest.0[1].decode_with_context(&Context::new(Limits::default()))?;
/// assert_eq!(note, "fragile");
/// # }
/// # Ok::<(), exemel::serialization::Error>(())
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UnknownChildren(pub Vec<BufferedElement>);

wrapper_conversions!(UnknownChildren, Vec<BufferedElement>);
wrapper_collection!([] UnknownChildren, Vec<BufferedElement>, 0);

impl UnknownChildren {
    /// Creates an empty capture.
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    /// Recovers the captured children.
    #[must_use]
    pub fn into_inner(self) -> Vec<BufferedElement> {
        self.0
    }
}

pub(super) fn capture_context(context: &Context, retained: usize) -> Result<Context, Error> {
    context.limits().check(Limit::BufferedBytes, retained)?;
    let limits = context
        .limits()
        .with_buffered_bytes(context.limits().buffered_bytes() - retained);
    let mut capture = Context::new(limits);
    for _ in 0..context.depth() {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Context depth never exceeds its checked depth limit. Reconstructing that same depth under cloned limits cannot fail.")]
        capture.enter_element()?;
    }
    Ok(capture)
}

pub(super) fn capture_error(error: Error, context: &Context) -> Error {
    match error {
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            ..
        } => Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            maximum: context.limits().buffered_bytes(),
        },
        error => error,
    }
}

impl FromXmlEventsFields for UnknownChildren {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Element)];
    fn fields_state() -> impl ElementState<Self> {
        let mut value = Self::default();
        let mut started = false;
        let mut active = None;
        let mut bytes = 0usize;
        move |event: &XmlEvent<'_>, names: &Interner, context: &mut Context| {
            if !started {
                if !matches!(event, XmlEvent::StartElement { .. }) {
                    return Err(Error::mapping("expected capture root"));
                }
                started = true;
                return Ok(None);
            }
            let state = match &mut active {
                Some(state) => state,
                slot @ None => {
                    if matches!(event, XmlEvent::EndElement { .. }) {
                        return Ok(Some(mem::take(&mut value)));
                    }
                    if !matches!(event, XmlEvent::StartElement { .. }) {
                        return Err(Error::mapping("child capture received non-element content"));
                    }
                    context.collection_entries(value.0.len().saturating_add(1))?;
                    slot.insert(BufferedElement::element_state())
                }
            };
            let mut capture = capture_context(context, bytes)?;
            if let Some(child) = super::element_state::push_raw(state, event, names, &mut capture)
                .map_err(|error| capture_error(error, context))?
            {
                bytes = bytes.saturating_add(child.buffered_bytes());
                // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "capture_context limits the child to maximum minus retained bytes on this same push; an admitted child therefore makes this final summed-byte check infallible.")]
                context.limits().check(Limit::BufferedBytes, bytes)?;
                value.0.push(child);
                active = None;
            }
            Ok(None)
        }
    }
}

impl ToXmlEventsFields for UnknownChildren {
    const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Element)];
    fn validate_fields(&self, names: &[FieldName]) -> Result<(), Error> {
        for child in &self.0 {
            collision(names, FieldKind::Element, child.name())?;
        }
        Ok(())
    }
    fn fields_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut stage = 0;
        let mut children = self.0.iter().enumerate();
        let mut active = None;
        move |names: &mut Interner, text: &mut String, context: &mut Context| {
            if stage == 0 {
                stage = 1;
                return super::derive_support::events::start(name, Vec::new(), names).map(Some);
            }
            loop {
                if let Some(source) = active.as_mut() {
                    if let Some(event) =
                        super::event_source::next_raw(source, names, text, context)?
                    {
                        return Ok(Some(event));
                    }
                    // #[gamma::skip(stmt.delete_assign, tag = "equivalent", reason = "Only BufferedElement sources occur here. Exhausted sources return None before any checks and own no custom destructor; the next child replaces this source before output.")]
                    active = None;
                }
                if stage == 1 {
                    if let Some((index, child)) = children.next() {
                        context.collection_entries(index.saturating_add(1))?;
                        active = Some(child.element_source(child.name()));
                        continue;
                    }
                    stage =
                        // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "After the root end, stages two and three both bypass the child branch and return None.")]
                        2;
                    return super::derive_support::events::end(name, names).map(Some);
                }
                return Ok(None);
            }
        }
    }
}

#[cfg(feature = "dom")]
mod dom {
    use super::super::field_routing::reserved;
    use super::*;
    use crate::dom::{ElementRef, Navigator};
    use crate::serialization::FromXmlElement;
    use crate::serialization::derive_support::field_routing::FromXmlElementFields;
    #[cfg(feature = "readwrite-dom")]
    use {
        crate::dom::ElementMut,
        crate::serialization::{ToXmlElement, derive_support::field_routing::ToXmlElementFields},
    };

    impl FromXmlElementFields for UnknownChildren {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Element)];
        fn read_fields<S: Navigator + ?Sized>(
            elem: ElementRef<'_, S>,
            context: &mut Context,
            names: &[FieldName],
        ) -> Result<Self, Error> {
            let mut value = Self::default();
            let mut bytes = 0usize;
            for child in elem.as_node().child_elements() {
                let name = XmlName {
                    local: child.local_name(),
                    namespace: child.namespace_uri(),
                    prefix: None,
                };
                if !reserved(names, FieldKind::Element, name) {
                    context.collection_entries(value.0.len().saturating_add(1))?;
                    let mut capture =
                        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 546b8a0350c5: Previously retained children were already admitted against these unchanged limits; reconstructing the remaining capture budget cannot fail.")]
                        capture_context(context, bytes)?;
                    let child = BufferedElement::from_xml_element_with_context(child, &mut capture)
                        .map_err(|error| capture_error(error, context))?;
                    bytes = bytes.saturating_add(child.buffered_bytes());
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Dec13 08a638ea9324: The child was captured under maximum minus retained bytes, so their summed buffered size is already admitted.")]
                    context.limits().check(Limit::BufferedBytes, bytes)?;
                    value.0.push(child);
                }
            }
            Ok(value)
        }
    }

    #[cfg(feature = "readwrite-dom")]
    impl ToXmlElementFields for UnknownChildren {
        const NAMES: &'static [FieldName] = &[FieldName::CatchAll(FieldKind::Element)];
        fn validate_fields(&self, names: &[FieldName]) -> Result<(), Error> {
            ToXmlEventsFields::validate_fields(self, names)
        }
        fn write_attributes(&self, _: &mut String, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
        fn write_content(&self, out: &mut String, context: &mut Context) -> Result<(), Error> {
            for (index, child) in self.0.iter().enumerate() {
                context.collection_entries(index.saturating_add(1))?;
                child.write_xml_element_with_context(child.name(), out, context)?;
            }
            Ok(())
        }
        fn append_attributes(&self, _: &mut ElementMut<'_>, _: &mut Context) -> Result<(), Error> {
            Ok(())
        }
        fn append_content(
            &self,
            elem: &mut ElementMut<'_>,
            context: &mut Context,
        ) -> Result<(), Error> {
            for (index, child) in self.0.iter().enumerate() {
                context.collection_entries(index.saturating_add(1))?;
                child.append_xml_element_with_context(
                    &mut elem.as_node_mut(),
                    child.name(),
                    context,
                )?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serialization::{
        Limits, element_state::NativeState as _, event_source::NativeSource as _,
    };
    use alloc::vec;

    #[test]
    fn campaign_capture_context_subtracts_retained_bytes_and_preserves_depth() {
        let mut context = Context::new(Limits::default().with_depth(2).with_buffered_bytes(17));
        context.enter_element().expect("outer");
        context.enter_element().expect("inner");
        let capture = capture_context(&context, 7).expect("remaining budget");
        assert_eq!(capture.depth(), 2);
        assert_eq!(capture.limits().buffered_bytes(), 10);
        assert_eq!(
            capture_context(&context, 17)
                .expect("exact retained")
                .limits()
                .buffered_bytes(),
            0
        );
        assert!(matches!(
            capture_context(&context, 18),
            Err(Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                maximum: 17
            })
        ));
    }

    #[test]
    fn campaign_unknown_child_source_retires_each_child_and_checks_its_index() {
        let value = UnknownChildren(vec![
            BufferedElement::from_xml_str("<a/>").expect("first"),
            BufferedElement::from_xml_str("<b/>").expect("second"),
        ]);
        for maximum in [1, 2] {
            let mut source = value.fields_source(XmlName::new("v"));
            let mut names = Interner::new();
            let mut text = String::new();
            let mut context = Context::new(Limits::default().with_collection_entries(maximum));
            let mut events = Vec::new();
            let mut failure = None;
            for _ in 0..10 {
                match source.next(&mut names, &mut text, &mut context) {
                    Ok(Some(event)) => events.push(event),
                    Ok(None) => break,
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                }
            }
            if maximum == 1 {
                assert!(matches!(
                    failure,
                    Some(Error::LimitExceeded {
                        limit: Limit::CollectionEntries,
                        maximum: 1
                    })
                ));
                assert_eq!(events.len(), 3);
            } else {
                assert!(failure.is_none());
                assert_eq!(events.len(), 6);
                assert!(
                    source
                        .next(&mut names, &mut text, &mut context)
                        .expect("remains exhausted")
                        .is_none()
                );
            }
        }
        let mut source = value.fields_source(XmlName::new("v"));
        let mut names = Interner::new();
        let mut text = String::new();
        source
            .next(&mut names, &mut text, &mut Context::new(Limits::default()))
            .expect("capture root");
        source
            .next(
                &mut names,
                &mut text,
                &mut Context::new(Limits::default().with_depth(0)),
            )
            .expect_err("propagate child source error");
    }

    #[test]
    fn unknown_child_count_and_retained_byte_boundaries_are_exact() {
        let child = BufferedElement::from_xml_str("<a/>").expect("child");
        // Generated start events include an empty default binding that parsed <a/> omits.
        let maximum = child.buffered_bytes() + mem::size_of::<crate::NamespaceBinding>();
        let mut names = Interner::new();
        let root =
            super::super::derive_support::events::start(XmlName::new("v"), vec![], &mut names)
                .expect("root");
        let start =
            super::super::derive_support::events::start(XmlName::new("a"), vec![], &mut names)
                .expect("child");
        let end =
            super::super::derive_support::events::end(XmlName::new("a"), &mut names).expect("end");
        assert!(matches!(&start, XmlEvent::StartElement { namespaces, .. }
            if namespaces.len() == 1 && names.resolve(namespaces[0].uri).is_empty()));
        for entries in [0, 1] {
            let mut state = UnknownChildren::fields_state();
            let mut context = Context::new(
                Limits::default()
                    .with_collection_entries(entries)
                    .with_buffered_bytes(maximum),
            );
            state.push(&root, &names, &mut context).expect("wrapper");
            let result = state.push(&start, &names, &mut context);
            if entries == 0 {
                assert!(result.is_err());
                continue;
            }
            result.expect("exactly one child");
            state
                .push(&end, &names, &mut context)
                .expect("exact byte budget");
            state
                .push(&start, &names, &mut context)
                .expect_err("second child exceeds entry limit");
        }
        let root_end = super::super::derive_support::events::end(XmlName::new("v"), &mut names)
            .expect("wrapper end");
        for budget in [2 * maximum - 1, 2 * maximum] {
            let mut state = UnknownChildren::fields_state();
            let mut context = Context::new(
                Limits::default()
                    .with_collection_entries(2)
                    .with_buffered_bytes(budget),
            );
            for event in [&root, &start, &end, &start] {
                state
                    .push(event, &names, &mut context)
                    .expect("admitted prefix");
            }
            let result = state.push(&end, &names, &mut context);
            if budget == 2 * maximum - 1 {
                assert!(matches!(result, Err(Error::LimitExceeded {
                    limit: Limit::BufferedBytes, maximum: actual
                }) if actual == budget));
            } else {
                result.expect("exact two-child byte budget");
                let children = state
                    .push(&root_end, &names, &mut context)
                    .expect("completed wrapper")
                    .expect("captured children");
                assert_eq!(children.0.len(), 2);
                assert!(
                    children
                        .0
                        .iter()
                        .all(|child| child.buffered_bytes() == maximum)
                );
            }
        }
        let mut state = UnknownChildren::fields_state();
        let mut context = Context::new(Limits::default());
        for event in [&root, &start, &end] {
            state
                .push(event, &names, &mut context)
                .expect("first child");
        }
        state
            .push(
                &start,
                &names,
                &mut Context::new(Limits::default().with_buffered_bytes(0)),
            )
            .expect_err("retained child exceeds revised budget");
    }
}
