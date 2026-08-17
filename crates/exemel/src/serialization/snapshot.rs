use alloc::{string::String, vec::Vec};
use core::mem;

use super::{Context, Error, EventSource, Limit, ToXmlEvents};
use crate::{Interner, XmlEvent};

pub(super) fn capture(
    value: &(impl ToXmlEvents + ?Sized),
    name: crate::XmlName<'_>,
    names: &mut Interner,
    context: &Context,
) -> Result<Vec<XmlEvent<'static>>, Error> {
    let mut local = Context::new(*context.limits());
    for _ in 0..context.depth() {
        // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Context admission guarantees depth is within these same limits; replaying that depth cannot fail.")]
        local.enter_element()?;
    }
    let mut source = value.element_source(name);
    let mut text = String::new();
    let mut buffer = Vec::new();
    let mut bytes = 0usize;
    let mut payload_bytes = 0usize;
    loop {
        let Some(event) = source.next(names, &mut text, &mut local)? else {
            // #[gamma::skip(loop.break_to_continue, tag = "timeout", reason = "The recorded mutant repeatedly polls an exhausted snapshot source forever.")]
            break;
        };
        let payload = match &event {
            XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            } => attributes.iter().fold(
                attributes
                    .capacity()
                    .saturating_mul(mem::size_of::<crate::Attribute<'_>>())
                    .saturating_add(
                        namespaces
                            .capacity()
                            .saturating_mul(mem::size_of::<crate::NamespaceBinding>()),
                    ),
                |total, attribute| total.saturating_add(attribute.value.as_str().len()),
            ),
            XmlEvent::Text(text)
            | XmlEvent::CData(text)
            | XmlEvent::Comment(text)
            | XmlEvent::EntityReference(text) => text.as_str().len(),
            XmlEvent::ProcessingInstruction { target, data } => {
                target.as_str().len().saturating_add(data.as_str().len())
            }
            XmlEvent::EndElement { .. } => 0,
            XmlEvent::StartDocument { .. } | XmlEvent::EndDocument | XmlEvent::Doctype(_) => {
                return Err(Error::mapping("snapshot requires element content"));
            }
        };
        payload_bytes = payload_bytes.saturating_add(payload);
        bytes = bytes
            .saturating_add(mem::size_of::<XmlEvent<'static>>())
            .saturating_add(payload);
        local.limits().check(Limit::BufferedBytes, bytes)?;
        local.observe(&event)?;
        if buffer.len() == buffer.capacity() {
            let remaining = local
                .limits()
                .buffered_bytes()
                .saturating_sub(payload_bytes);
            let max_events = remaining / mem::size_of::<XmlEvent<'static>>();
            let grown = if buffer.capacity()
                ==
                // #[gamma::skip(literal.int_increment, tag = "equivalent", reason = "Starting growth from capacity 1 instead of 0 only adds one intermediate Vec reallocation; final events, errors, and budget cap are identical.")]
                0
            {
                4
            } else {
                buffer.capacity().saturating_mul(2)
            };
            let target = grown.min(max_events).max(buffer.len().saturating_add(
                // #[gamma::skip(literal.int_decrement, tag = "equivalent", reason = "bytes = (buffer.len() + 1) * size_of::<XmlEvent>() + payload_bytes was just checked against buffered_bytes, so max_events >= buffer.len() + 1 and grown >= buffer.len() + 1 always hold.")]
                1,
            ));
            buffer.reserve_exact(target - buffer.len());
        }
        buffer.push(event);
    }
    Ok(buffer)
}

pub(super) fn source<'a>(
    build: impl FnOnce(&mut Interner, &Context) -> Result<Vec<XmlEvent<'static>>, Error> + 'a,
) -> impl EventSource + 'a {
    let mut build = Some(build);
    let mut events = None;
    move |names: &mut Interner, _: &mut String, context: &mut Context| {
        if let Some(build) = build.take() {
            events = Some(build(names, context)?.into_iter());
        }
        Ok(events.as_mut().and_then(Iterator::next))
    }
}
use super::event_source::NativeSource as _;

#[cfg(test)]
mod tests {
    use alloc::string::{String, ToString};

    use crate::serialization::{Context, Error, EventSource, Limits, ToXmlEvents};
    use crate::{Interner, XmlEvent, XmlName};
    use alloc::vec;
    use core::mem;

    struct DocumentEnd;

    impl ToXmlEvents for DocumentEnd {
        fn element_source<'a>(&'a self, _: XmlName<'a>) -> impl EventSource + 'a {
            |_: &mut Interner, _: &mut String, _: &mut Context| {
                Ok::<_, Error>(Some(XmlEvent::EndDocument))
            }
        }
    }

    #[test]
    fn snapshots_reject_document_events() {
        let result = super::capture(
            &DocumentEnd,
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default()),
        );
        assert!(
            result
                .as_ref()
                .is_err_and(|error| error.to_string() == "snapshot requires element content"),
            "{result:?}"
        );
    }

    #[test]
    fn snapshot_capture_grows_geometrically_within_buffered_bytes_budget() {
        let children = vec![(); 4_999];
        let event_size = mem::size_of::<XmlEvent<'static>>();
        let total_events = 10_000usize;
        let start = crate::serialization::derive_support::events::start(
            XmlName::new("v"),
            vec![],
            &mut Interner::new(),
        )
        .expect("fixture start");
        let XmlEvent::StartElement {
            attributes,
            namespaces,
            ..
        } = start
        else {
            unreachable!("start helper produces a start event");
        };
        let start_payload = attributes.capacity() * mem::size_of::<crate::Attribute<'_>>()
            + namespaces.capacity() * mem::size_of::<crate::NamespaceBinding>();
        let exact_budget = total_events * event_size + (total_events / 2) * start_payload;
        let loose_budget = exact_budget * 2;
        let limits = Limits::default()
            .with_collection_entries(total_events)
            .with_buffered_bytes(loose_budget);
        let captured = super::capture(
            &children,
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(limits),
        )
        .expect("10k-event snapshot succeeds");
        assert_eq!(captured.len(), total_events);
        assert!(
            captured.capacity() > captured.len(),
            "expected geometric over-allocation instead of per-event reserve_exact(1), got cap={}",
            captured.capacity()
        );
        assert!(captured.capacity() * event_size <= loose_budget);

        let tight = Limits::default()
            .with_collection_entries(total_events)
            .with_buffered_bytes(exact_budget);
        let exact = super::capture(
            &children,
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(tight),
        )
        .expect("exact budget snapshot succeeds");
        assert_eq!(exact.len(), total_events);
        assert!(exact.capacity() * event_size <= exact_budget);
    }

    struct SevenEvents(String);

    impl ToXmlEvents for SevenEvents {
        fn element_source<'a>(
            &'a self,
            _: XmlName<'a>,
        ) -> impl crate::serialization::EventSource + 'a {
            let mut step = 0usize;
            let text = self.0.clone();
            move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let current = step;
                step += 1;
                let start = |local: &str, names: &mut Interner| {
                    let atom = names.intern(local);
                    XmlEvent::StartElement {
                        name: crate::QName::local(atom),
                        expanded: crate::ExpandedName::no_namespace(atom),
                        attributes: alloc::vec::Vec::new(),
                        namespaces: alloc::vec::Vec::new(),
                        empty: false,
                    }
                };
                let end = |local: &str, names: &mut Interner| {
                    let atom = names.intern(local);
                    XmlEvent::EndElement {
                        name: crate::QName::local(atom),
                        expanded: crate::ExpandedName::no_namespace(atom),
                    }
                };
                Ok(match current {
                    0 => Some(start("v", names)),
                    1 => Some(XmlEvent::Text(text.clone().into())),
                    2 => Some(start("a", names)),
                    3 => Some(end("a", names)),
                    4 => Some(start("b", names)),
                    5 => Some(end("b", names)),
                    6 => Some(end("v", names)),
                    _ => None,
                })
            }
        }
    }

    #[test]
    fn snapshot_capture_respects_exact_initial_and_doubling_capacities() {
        let event_size = mem::size_of::<XmlEvent<'static>>();
        let start = crate::serialization::derive_support::events::start(
            XmlName::new("v"),
            vec![],
            &mut Interner::new(),
        )
        .expect("fixture start");
        let start_payload = match start {
            XmlEvent::StartElement {
                attributes,
                namespaces,
                ..
            } => {
                attributes.capacity() * mem::size_of::<crate::Attribute<'_>>()
                    + namespaces.capacity() * mem::size_of::<crate::NamespaceBinding>()
            }
            _ => 0,
        };
        assert!(matches!(
            crate::serialization::derive_support::events::start(
                XmlName::new("v"),
                vec![],
                &mut Interner::new(),
            ),
            Ok(XmlEvent::StartElement { .. })
        ));

        let loose = super::capture(
            &(),
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default()),
        )
        .expect("2-event capture");
        assert_eq!(loose.len(), 2);
        assert_eq!(loose.capacity(), 4);

        let exact_four = 4 * event_size + start_payload;
        let cap_four = super::capture(
            &(),
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default().with_buffered_bytes(exact_four)),
        )
        .expect("exact 4-event budget");
        assert_eq!(cap_four.capacity(), 4);

        let exact_two = 2 * event_size + start_payload;
        let cap_two = super::capture(
            &(),
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default().with_buffered_bytes(exact_two)),
        )
        .expect("exact 2-event budget");
        assert_eq!(cap_two.capacity(), 2);

        let two_children = vec![(); 2];
        let six = super::capture(
            &two_children,
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default()),
        )
        .expect("6-event capture");
        assert_eq!(six.len(), 6);
        assert_eq!(six.capacity(), 8);
    }

    #[test]
    fn snapshot_capture_subtracts_prior_payload_bytes_when_growing_capacity() {
        let event_size = mem::size_of::<XmlEvent<'static>>();
        let big_text = "x".repeat(10 * event_size);
        let exact_seven = 7 * event_size + big_text.len();
        let cap_seven = super::capture(
            &SevenEvents(big_text),
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default().with_buffered_bytes(exact_seven)),
        )
        .expect("exact 7-event payload-bounded capture");
        assert_eq!(cap_seven.len(), 7);
        assert_eq!(cap_seven.capacity(), 7);
    }
}
