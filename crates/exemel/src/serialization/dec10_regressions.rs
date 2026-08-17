#![expect(
    clippy::panic,
    reason = "an exhausted source before its expected error fails the regression"
)]

use crate::serialization::{
    derive_support::events, element_state::NativeState as _, event_source::NativeSource as _, *,
};
use crate::{Interner, XmlEvent, XmlName};
#[cfg(any(feature = "readonly-dom", feature = "readwrite-dom"))]
use alloc::borrow::Cow;
#[cfg(feature = "readwrite-dom")]
use alloc::collections::BTreeMap;
use alloc::{
    string::{String, ToString},
    vec,
    vec::Vec,
};
#[cfg(feature = "std")]
use core::error;
use core::iter;
use core::mem;
use core::num::NonZeroU8;
#[cfg(all(feature = "std", unix))]
use std::ffi::CString;
#[cfg(feature = "std")]
use std::io;

#[expect(
    clippy::needless_pass_by_value,
    reason = "the assertion consumes an operation's returned error"
)]
fn limit_error(error: Error, expected: Limit, maximum: usize) {
    assert!(
        matches!(error.cause(), Error::LimitExceeded { limit, maximum: actual }
            if *limit == expected && *actual == maximum),
        "{error:?}"
    );
}

#[test]
#[should_panic(expected = "ScalarBytes")]
fn limit_assertion_rejects_the_wrong_limit_category() {
    limit_error(
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            maximum: 3,
        },
        Limit::Depth,
        3,
    );
}

#[derive(Debug, PartialEq, Eq)]
struct RememberedName(String);

fn native_memory()
-> impl FnMut(&XmlEvent<'_>, &Interner, &mut Context) -> Result<Option<RememberedName>, Error> {
    let mut attribute = None;
    move |event, names, _| match event {
        XmlEvent::StartElement { attributes, .. } => {
            attribute = attributes.first().map(|attribute| attribute.expanded.local);
            Ok(None)
        }
        XmlEvent::EndElement { .. } => {
            Ok(attribute.map(|atom| RememberedName(String::from(names.resolve(atom)))))
        }
        _ => Ok(None),
    }
}

impl FromXmlEvents for RememberedName {
    const ROOT_LOCAL: Option<&'static str> = Some("v");

    fn element_state() -> impl ElementState<Self> {
        native_memory()
    }
}

impl<'de> FromXmlEventsBorrowed<'de> for RememberedName {
    fn borrowed_element_state<'state>() -> impl BorrowedElementState<'de, Self> + 'state
    where
        Self: 'state,
        'de: 'state,
    {
        native_memory()
    }
}

fn foreign_root() -> crate::model::XmlEvent<'static, 'static> {
    use crate::model::{Attribute, Attributes, EventKind, Namespaces};
    static ATTRIBUTES: [Attribute<'static>; 2] = [
        Attribute {
            name: XmlName::new("remembered"),
            value: "value",
        },
        Attribute {
            name: XmlName::new("other"),
            value: "ignored",
        },
    ];
    crate::model::XmlEvent::new(EventKind::StartElement {
        name: XmlName::new("v"),
        attributes: Attributes::new(&ATTRIBUTES),
        namespaces: Namespaces::new(&[]),
        empty:
        // #[gamma::skip(literal.bool_flip, tag = "equivalent", reason = "This private fixture only feeds decoder/state/router adapters, which use the separate EndElement event rather than this lexical empty-tag hint. No writer observes this field.")]
        false,
    })
}

#[test]
fn dec10_native_adapters_keep_names_needed_to_complete_deferred_values() {
    let start = foreign_root();
    let end = crate::model::XmlEvent::end_element(XmlName::new("v"));
    let mut context = Context::new(Limits::default());
    let mut state = native_memory();
    assert_eq!(
        ElementState::push_event(&mut state, &start, &mut context).expect("start"),
        None
    );
    assert_eq!(
        ElementState::push_event(&mut state, &end, &mut context).expect("deferred attribute name"),
        Some(RememberedName(String::from("remembered")))
    );
    let mut context = Context::new(Limits::default());
    let mut state = native_memory();
    assert_eq!(
        BorrowedElementState::push(&mut state, &start, &mut context).expect("start"),
        None
    );
    assert_eq!(
        BorrowedElementState::push(&mut state, &end, &mut context)
            .expect("deferred borrowed attribute name"),
        Some(RememberedName(String::from("remembered")))
    );
}

#[test]
fn dec10_owned_and_borrowed_decoders_keep_deferred_name_resolution() {
    use crate::model::{EventKind, XmlEvent as PublicEvent};
    let start = foreign_root();
    let end = PublicEvent::end_element(XmlName::new("v"));
    let mut decoder = RememberedName::element_decoder();
    decoder.push(&start).expect("start");
    decoder.push(&end).expect("end");
    assert_eq!(
        decoder.finish().expect("attribute name"),
        RememberedName(String::from("remembered"))
    );
    let mut decoder = RememberedName::borrowed_decoder(Limits::default());
    for event in [
        PublicEvent::new(EventKind::StartDocument { declaration: None }),
        start,
        end,
        PublicEvent::new(EventKind::EndDocument),
    ] {
        decoder.push(&event).expect("borrowed event");
    }
    assert_eq!(
        decoder.finish().expect("attribute name"),
        RememberedName(String::from("remembered"))
    );
}

#[test]
fn dec10_projection_keeps_names_across_independent_pushes() {
    use crate::model::{EventKind, XmlEvent as PublicEvent};
    use crate::serialization::projection::{Options, Projection};
    let path = [XmlName::new("v")];
    let mut session = Projection::<RememberedName>::new(&path).events(&Options::default());
    let mut values = Vec::new();
    for event in [
        PublicEvent::new(EventKind::StartDocument { declaration: None }),
        foreign_root(),
        PublicEvent::end_element(XmlName::new("v")),
        PublicEvent::new(EventKind::EndDocument),
    ] {
        for value in session.push(&event).expect("operation") {
            values.push(value.expect("deferred name"));
        }
    }
    session.finish().expect("finished");
    assert_eq!(values, [RememberedName(String::from("remembered"))]);
}

#[test]
fn dec10_field_router_preserves_names_for_deferred_fields() {
    use crate::serialization::field_routing::{FieldKind, FieldName};
    static FIELDS: [FieldName; 1] = [FieldName::Name(FieldKind::Attribute, "remembered", None)];
    let mut router = crate::serialization::field_events::Router::new([&FIELDS], false);
    let mut context = Context::new(Limits::default());
    let mut state = native_memory();
    let mut result = None;
    for event in [
        foreign_root(),
        crate::model::XmlEvent::end_element(XmlName::new("v")),
    ] {
        router
            .push(&event, &mut context, |_, event, context| {
                result = ElementState::push_event(&mut state, event, context)?;
                Ok(())
            })
            .expect("routed event");
    }
    assert_eq!(result, Some(RememberedName(String::from("remembered"))));
}

#[test]
fn dec10_root_metadata_rejection_uses_the_root_diagnostic() {
    assert_eq!(
        crate::serialization::decoder::check_root::<RememberedName>(
            &crate::model::XmlEvent::start_element(XmlName::new("wrong"))
        )
        .expect_err("wrong root")
        .to_string(),
        "unexpected root element"
    );
}

#[test]
fn dec10_subtree_reader_stops_before_consuming_the_event_after_failure() {
    use crate::{model::XmlEvent as PublicEvent, stream::adapters::EventReader};
    use alloc::collections::VecDeque;
    struct Reader(VecDeque<crate::Result<PublicEvent<'static, 'static>>>);
    impl EventReader<'static> for Reader {
        fn next_event(&mut self) -> Option<crate::Result<PublicEvent<'_, 'static>>> {
            self.0.pop_front()
        }
    }
    for parser_error in [false, true] {
        let failing = if parser_error {
            Err(crate::Error::invalid_state(crate::Position::START)
                .with_context("dec10 parser sentinel"))
        } else {
            Ok(PublicEvent::start_element(XmlName::new("child")))
        };
        let mut reader = Reader(VecDeque::from([
            Ok(PublicEvent::start_element(XmlName::new("v"))),
            failing,
            Ok(PublicEvent::end_element(XmlName::new("retained"))),
        ]));
        let error = String::read_element(&mut reader).expect_err("the second event fails");
        if parser_error {
            assert!(error.to_string().contains("dec10 parser sentinel"));
        } else {
            assert_eq!(error.to_string(), "expected scalar element content");
        }
        let next = reader
            .next_event()
            .expect("unconsumed event")
            .expect("end event");
        assert!(
            matches!(next.kind(), crate::model::EventKind::EndElement { name } if name.local == "retained")
        );
    }
}

#[test]
fn dec10_cancelled_byte_reader_finish_returns_the_original_failure() {
    let mut reader = crate::stream::ByteReader::new();
    drop(reader.push(b"<v>").expect("operation"));
    let error = crate::serialization::loading::decode_byte_chunks(
        reader,
        iter::empty::<&[u8]>(),
        String::decoder(),
        |_| Ok(()),
    )
    .expect_err("finishing an abandoned reader returns its cancellation");
    assert_eq!(error.category(), crate::ErrorCategory::Cancelled);
}

#[test]
fn dec10_projection_loader_rejects_events_after_end_document() {
    use crate::model::{EventKind, XmlEvent as PublicEvent};
    use alloc::collections::VecDeque;
    struct Reader(VecDeque<crate::Result<PublicEvent<'static, 'static>>>);
    impl crate::stream::adapters::EventReader<'static> for Reader {
        fn next_event(&mut self) -> Option<crate::Result<PublicEvent<'_, 'static>>> {
            self.0.pop_front()
        }
    }
    let mut reader = Reader(VecDeque::from([
        Ok(PublicEvent::new(EventKind::StartDocument {
            declaration: None,
        })),
        Ok(PublicEvent::start_element(XmlName::new("v"))),
        Ok(PublicEvent::text("1")),
        Ok(PublicEvent::end_element(XmlName::new("v"))),
        Ok(PublicEvent::new(EventKind::EndDocument)),
        Ok(PublicEvent::new(EventKind::Comment("too late"))),
    ]));
    let path = [XmlName::new("v")];
    let error = crate::serialization::projection::Projection::<u8>::new(&path)
        .project_events(&mut reader)
        .expect_err("reader emitted an event after the document ended");
    assert_eq!(error.to_string(), "projection already finished");
}

#[test]
fn dec10_buffer_replay_and_snapshot_respect_exact_depth_and_storage_budgets() {
    let buffer = BufferedElement::from_xml_str("<v/>").expect("buffer");
    assert_eq!(
        buffer
            .decode_with_context::<()>(&Context::new(Limits::default().with_depth(1)))
            .expect("one root fits depth one"),
        ()
    );
    let start =
        events::start(XmlName::new("v"), vec![], &mut Interner::new()).expect("fixture start");
    let XmlEvent::StartElement { namespaces, .. } = start else {
        unreachable!("start helper produces a start event")
    };
    let bytes = 2 * mem::size_of::<XmlEvent<'static>>()
        + namespaces.capacity() * mem::size_of::<crate::NamespaceBinding>();
    let captured = crate::serialization::snapshot::capture(
        &(),
        XmlName::new("v"),
        &mut Interner::new(),
        &Context::new(Limits::default().with_buffered_bytes(bytes)),
    )
    .expect("two event headers fit the exact snapshot budget");
    assert_eq!(captured.len(), 2);
    assert!(
        captured.capacity() * mem::size_of::<XmlEvent<'static>>() <= bytes,
        "snapshot reservation exceeds its exact retained-event storage budget"
    );
}

#[test]
fn dec10_snapshot_five_event_budget_does_not_overshoot() {
    struct FiveEvents;
    impl ToXmlEvents for FiveEvents {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut step = 0u8;
            move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let ev = match step {
                    0 => events::start(name, vec![], names)?,
                    1 => events::start(XmlName::new("a"), vec![], names)?,
                    2 => events::end(XmlName::new("a"), names)?,
                    3 => XmlEvent::Text("x".into()),
                    4 => events::end(name, names)?,
                    _ => return Ok(None),
                };
                step += 1;
                Ok(Some(ev))
            }
        }
    }
    let mut probe_names = Interner::new();
    let Ok(XmlEvent::StartElement { namespaces, .. }) =
        events::start(XmlName::new("v"), vec![], &mut probe_names)
    else {
        unreachable!("events::start always emits StartElement");
    };
    let ns_bytes = namespaces.capacity() * mem::size_of::<crate::NamespaceBinding>();
    let five_bytes = 5 * mem::size_of::<XmlEvent<'static>>() + 2 * ns_bytes + 1;
    let five = crate::serialization::snapshot::capture(
        &FiveEvents,
        XmlName::new("v"),
        &mut Interner::new(),
        &Context::new(Limits::default().with_buffered_bytes(five_bytes)),
    )
    .expect("five events fit exact snapshot budget");
    assert_eq!(five.len(), 5);
    assert!(
        five.capacity() * mem::size_of::<XmlEvent<'static>>() + 2 * ns_bytes < five_bytes,
        "fifth event reservation must not overshoot exact budget"
    );
}

#[test]
fn dec10_snapshot_observation_rejects_unchecked_nested_depth() {
    struct Nested;
    impl ToXmlEvents for Nested {
        fn element_source<'a>(&'a self, _: XmlName<'a>) -> impl EventSource + 'a {
            |names: &mut Interner, _: &mut String, _: &mut Context| {
                events::start(XmlName::new("v"), vec![], names).map(Some)
            }
        }
    }
    limit_error(
        crate::serialization::snapshot::capture(
            &Nested,
            XmlName::new("v"),
            &mut Interner::new(),
            &Context::new(Limits::default().with_depth(1)),
        )
        .expect_err("a custom source cannot bypass observed depth"),
        Limit::Depth,
        1,
    );
}

#[test]
fn dec10_unknown_mixed_child_checks_depth_before_creating_its_source() {
    let child = BufferedElement::from_xml_str("<child/>").expect("child buffer");
    let mixed =
        MixedContent::<()>::new(vec![Content::Text(String::new()), Content::Unknown(child)]);
    let mut names = Interner::new();
    let mut text = String::new();
    let mut context = Context::new(Limits::default().with_depth(1));
    let mut source = mixed.element_source(XmlName::new("v"));
    let root = source
        .next(&mut names, &mut text, &mut context)
        .expect("root")
        .expect("root");
    context.observe(&root).expect("root depth");
    source
        .next(&mut names, &mut text, &mut context)
        .expect("empty text item");
    let error = source
        .next(&mut names, &mut text, &mut context)
        .expect_err("unknown child depth");
    assert_eq!(
        error.path().cloned().collect::<Vec<_>>(),
        [PathSegment::Index(1)]
    );
    limit_error(error, Limit::Depth, 1);
}

#[test]
fn dec10_attribute_entry_sources_report_key_and_value_failures_separately() {
    fn failure(key: &str, value: &str, maximum: usize) -> Error {
        let mut source = super::entry_source(&key, &value, XmlName::new("entry"));
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default().with_scalar_bytes(maximum));
        loop {
            match source.next(&mut names, &mut text, &mut context) {
                Err(error) => return error,
                Ok(Some(_)) => {}
                Ok(None) => panic!("the oversized scalar must fail"),
            }
        }
    }
    assert_eq!(
        failure("long", "", 0).path().cloned().collect::<Vec<_>>(),
        [PathSegment::Field(String::from("key"))]
    );
    assert_eq!(
        failure("", "long", 0).path().cloned().collect::<Vec<_>>(),
        [PathSegment::Field(String::from("value"))]
    );
    let mut source = super::entry_source(&"", &"", XmlName::new("entry"));
    let mut names = Interner::new();
    let mut text = String::new();
    let mut context = Context::new(Limits::default().with_depth(1));
    let root = source
        .next(&mut names, &mut text, &mut context)
        .expect("root")
        .expect("root");
    context.observe(&root).expect("root depth");
    let error = source
        .next(&mut names, &mut text, &mut context)
        .expect_err("the value child exceeds the entry's remaining depth");
    assert_eq!(
        error.path().cloned().collect::<Vec<_>>(),
        [PathSegment::Field(String::from("value"))]
    );
    limit_error(error, Limit::Depth, 1);
}

#[test]
fn dec10_consuming_compound_sources_keep_each_failed_position() {
    use crate::serialization::compound_source;
    fn failing() -> impl IntoXmlEvents {
        String::from("oversized")
    }
    fn check(mut source: impl EventSource, index: usize) {
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default().with_scalar_bytes(0));
        loop {
            match source.next(&mut names, &mut text, &mut context) {
                Err(error) => {
                    assert_eq!(
                        error.path().cloned().collect::<Vec<_>>(),
                        [PathSegment::Index(index)]
                    );
                    limit_error(error, Limit::ScalarBytes, 0);
                    return;
                }
                Ok(Some(event)) => context.observe(&event).expect("framing"),
                Ok(None) => panic!("the selected scalar must fail"),
            }
        }
    }
    check(compound_source::one((failing(),), XmlName::new("v")), 0);
    check(
        compound_source::four((&(), failing(), &(), &()), XmlName::new("v")),
        1,
    );
    check(
        compound_source::four((&(), &(), failing(), &()), XmlName::new("v")),
        2,
    );
    check(
        compound_source::four((&(), &(), &(), failing()), XmlName::new("v")),
        3,
    );
}

#[test]
fn dec10_bound_sources_attach_errors_to_tag_and_optional_payload() {
    use core::ops::Bound;
    fn failure(value: &Bound<String>, maximum: usize) -> Error {
        let mut encoder = value.encoder_with_limits(
            XmlName::new("v"),
            Limits::default().with_scalar_bytes(maximum),
        );
        loop {
            match encoder.next_event() {
                Err(error) => return error,
                Ok(Some(_)) => {}
                Ok(None) => panic!("bounded scalar must fail"),
            }
        }
    }
    let tag = failure(&Bound::Unbounded, 0);
    assert_eq!(
        tag.path().cloned().collect::<Vec<_>>(),
        [PathSegment::Index(0)]
    );
    let payload = failure(&Bound::Included(String::from("long")), 1);
    assert_eq!(
        payload.path().cloned().collect::<Vec<_>>(),
        [PathSegment::Index(1)]
    );
}

#[test]
fn dec10_borrow_required_text_and_empty_variant_diagnostics_are_exact() {
    assert_eq!(
        <&str>::from_xml_str_borrowed("<v>a&amp;b</v>")
            .expect_err("an expanded reference requires storage")
            .to_string(),
        "source text requires owned storage; use Cow<str>"
    );
    assert_eq!(
        VariantSlot::<u8>::new()
            .finish()
            .expect_err("no selected variant")
            .to_string(),
        "missing variant child"
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn dec10_late_named_text_fields_are_present_only_for_nonempty_direct_text() {
    use crate::serialization::derive_support::field_events;
    use crate::serialization::derive_support::field_routing::{FieldKind, FieldName};

    let fields = [FieldName::Name(FieldKind::Text, "", None)];
    for (xml, expected) in [
        ("<r>value</r>", true),
        ("<r><![CDATA[value]]></r>", true),
        ("<r/>", false),
        ("<r attribute='value'/>", false),
        ("<r><child>value</child></r>", false),
    ] {
        let document =
            crate::dom::Document::parse(crate::stream::adapters::StringEventReader::from_str(xml))
                .expect("valid text-field input");
        assert_eq!(
            field_events::present_element(
                document.document_element().expect("root element"),
                &fields,
                &[],
            ),
            expected,
            "{xml}",
        );
    }
}

#[test]
fn dec10_enum_default_policy_accepts_unknown_wrapper_attributes() {
    let mut names = Interner::new();
    let root = events::start(
        XmlName::new("v"),
        vec![(XmlName::new("extra"), String::from("kept"))],
        &mut names,
    )
    .expect("wrapper");
    let child = events::start(XmlName::new("variant"), vec![], &mut names).expect("child");
    let child_end = events::end(XmlName::new("variant"), &mut names).expect("end");
    let root_end = events::end(XmlName::new("v"), &mut names).expect("end");
    let mut state = crate::serialization::enum_support::state(
        crate::serialization::enum_support::discard(Some(19)),
    );
    let mut context = Context::new(Limits::default());
    for event in [&root, &child, &child_end] {
        assert_eq!(
            state.push(event, &names, &mut context).expect("accepted"),
            None
        );
    }
    assert_eq!(
        state
            .push(&root_end, &names, &mut context)
            .expect("complete"),
        Some(19)
    );
}

#[test]
fn dec10_end_tag_validation_and_value_adapter_errors_propagate() {
    use crate::serialization::value_adapter::TextValue as _;
    let error =
        events::end(XmlName::new("invalid:name"), &mut Interner::new()).expect_err("invalid close");
    assert_eq!(error.to_string(), "invalid XML mapping name");
    let mut state = crate::serialization::value_adapter::state::<NonZeroU8>();
    let mut context = Context::new(Limits::default());
    let mut names = Interner::new();
    let root = events::start(XmlName::new("v"), vec![], &mut names).expect("root");
    state
        .push(&root, &names, &mut context)
        .expect("root accepted");
    assert_eq!(
        state
            .push(
                &events::start(XmlName::new("child"), vec![], &mut names).expect("nested"),
                &names,
                &mut context,
            )
            .expect_err("scalar cannot have a child")
            .to_string(),
        "expected scalar element content"
    );
    let mut source = crate::serialization::value_adapter::source_with(XmlName::new("v"), |_| {
        Ok(String::from("oversized"))
    });
    let mut text = String::new();
    let mut context = Context::new(Limits::default().with_scalar_bytes(1));
    source
        .next(&mut names, &mut text, &mut context)
        .expect("root");
    limit_error(
        source
            .next(&mut names, &mut text, &mut context)
            .expect_err("text is bounded even when formatter returns an unchecked string"),
        Limit::ScalarBytes,
        1,
    );
    let c_string = alloc::ffi::CString::new("long").expect("CString");
    limit_error(
        c_string
            .format(&Context::new(Limits::default().with_scalar_bytes(1)))
            .expect_err("CString formatting obeys the scalar budget"),
        Limit::ScalarBytes,
        1,
    );
}

#[cfg(feature = "std")]
#[test]
fn dec10_error_categories_handle_sources_that_redirect_after_repeated_visits() {
    use alloc::collections::VecDeque;
    use core::{cell::RefCell, fmt};

    #[derive(Debug)]
    enum Step {
        First,
        Second,
        Limit,
    }
    std::thread_local! {
        static STEPS: RefCell<VecDeque<Step>> = const { RefCell::new(VecDeque::new()) };
    }
    #[derive(Debug)]
    struct Link(u8);
    impl fmt::Display for Link {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "redirecting source {}", self.0)
        }
    }
    impl error::Error for Link {
        fn source(&self) -> Option<&(dyn error::Error + 'static)> {
            static FIRST: Link = Link(1);
            static SECOND: Link = Link(2);
            static LIMIT: Error = Error::LimitExceeded {
                limit: Limit::Depth,
                maximum: 0,
            };
            match STEPS.with(|steps| steps.borrow_mut().pop_front()) {
                Some(Step::First) => Some(&FIRST),
                Some(Step::Second) => Some(&SECOND),
                Some(Step::Limit) => Some(&LIMIT),
                None => None,
            }
        }
    }

    STEPS.with(|steps| {
        *steps.borrow_mut() = VecDeque::from([Step::First, Step::First, Step::Limit]);
    });
    assert_eq!(
        Error::custom(Link(0)).category(),
        crate::ErrorCategory::ResourceLimit
    );
    STEPS.with(|steps| {
        *steps.borrow_mut() =
            VecDeque::from([Step::First, Step::Second, Step::Second, Step::Limit]);
    });
    assert_eq!(
        Error::custom(Link(0)).category(),
        crate::ErrorCategory::InvalidInput
    );
}

#[cfg(feature = "std")]
#[test]
fn dec10_writer_and_stream_error_preserve_underlying_failures() {
    use core::cell::Cell;
    use core::{error::Error as _, fmt};
    #[derive(Debug)]
    struct Outer(fmt::Error);
    impl fmt::Display for Outer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("outer")
        }
    }
    impl error::Error for Outer {
        fn source(&self) -> Option<&(dyn error::Error + 'static)> {
            Some(&self.0)
        }
    }
    struct Reject;
    impl io::Write for Reject {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("dec10 write sentinel"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    struct Output {
        text: String,
        ended: Cell<bool>,
    }
    impl ToXmlEvents for Output {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut phase = 0;
            move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let event = match phase {
                    0 => Some(events::start(name, vec![], names)?),
                    1 => Some(XmlEvent::Text(self.text.clone().into())),
                    2 => {
                        self.ended.set(true);
                        Some(events::end(name, names)?)
                    }
                    _ => None,
                };
                phase += 1;
                Ok(event)
            }
        }
    }
    let output = Output {
        text: "x".repeat(65_536),
        ended: Cell::new(false),
    };
    let error = output
        .to_writer(XmlName::new("v"), Reject)
        .expect_err("the destination rejects output");
    assert!(matches!(error, Error::Parse(_)), "{error:?}");
    assert!(
        !output.ended.get(),
        "the write failed during sink.push, before requesting the closing event"
    );
    let sink = StreamWriteError::Sink(Outer(fmt::Error));
    assert!(sink.source().expect("sink cause").is::<fmt::Error>());
    let encoded = StreamWriteError::<Outer>::Encode(Error::custom(Outer(fmt::Error)));
    assert!(encoded.source().expect("encode cause").is::<fmt::Error>());
}

#[cfg(all(feature = "std", unix))]
#[test]
fn dec10_platform_storage_checks_base64_length_before_copying() {
    use crate::serialization::value_adapter::TextValue as _;
    use std::{ffi::OsString, path::PathBuf};
    for maximum in [3, 4] {
        let context = Context::new(Limits::default().with_scalar_bytes(maximum));
        let os = PlatformBytes(OsString::from("abc"));
        let path = PlatformBytes(PathBuf::from("abc"));
        if maximum == 4 {
            assert_eq!(os.format(&context).expect("base64 fits"), "YWJj");
            assert_eq!(path.format(&context).expect("base64 fits"), "YWJj");
        } else {
            limit_error(
                os.format(&context).expect_err("base64 budget"),
                Limit::ScalarBytes,
                3,
            );
            limit_error(
                path.format(&context).expect_err("base64 budget"),
                Limit::ScalarBytes,
                3,
            );
        }
    }
    <PlatformBytes<CString> as crate::serialization::value_adapter::TextValue>::parse(
        "!",
        &Context::new(Limits::default()),
    )
    .expect_err("invalid base64 must return an error rather than panic");
}

#[cfg(any(feature = "readonly-dom", feature = "readwrite-dom"))]
mod dom {
    use super::*;
    #[cfg(feature = "readwrite-dom")]
    use crate::serialization::field_routing::ToXmlElementFields;
    #[cfg(feature = "readwrite-dom")]
    use alloc::collections::BTreeSet;

    macro_rules! parse {
        ($xml:expr, $doc:ident, $root:ident) => {
            #[cfg(feature = "readonly-dom")]
            let $doc = crate::dom::ReadOnlyDocument::parse(
                crate::stream::adapters::StringEventReader::from_str($xml),
            )
            .expect("well-formed fixture");
            #[cfg(not(feature = "readonly-dom"))]
            let $doc = crate::dom::Document::parse(
                crate::stream::adapters::StringEventReader::from_str($xml),
            )
            .expect("well-formed fixture");
            let $root = $doc.document_element().expect("root");
        };
    }

    #[test]
    fn dec10_attribute_entry_dom_errors_retain_field_names_and_structure() {
        for (xml, maximum, expected) in [
            (
                "<entry key='a'><value/></entry>",
                0,
                "key: scalar bytes limit exceeded (maximum 0)",
            ),
            (
                "<entry key='bad'><value/></entry>",
                100,
                "key: bad value for 'key'",
            ),
            (
                "<entry key='1'><key/><value/></entry>",
                100,
                "attribute map entry requires a value child",
            ),
        ] {
            parse!(xml, doc, root);
            let error = super::super::Entry::<u32, String>::from_xml_element_with_context(
                root,
                &mut Context::new(Limits::default().with_scalar_bytes(maximum)),
            )
            .err()
            .expect("bad key or entry shape");
            assert!(error.to_string().starts_with(expected), "{error}");
        }
        parse!("<entry key='1'><value/></entry>", doc, root);
        limit_error(
            super::super::Entry::<u32, String>::from_xml_element_with_context(
                root,
                &mut Context::new(Limits::default().with_depth(0)),
            )
            .err()
            .expect("entry depth"),
            Limit::Depth,
            0,
        );
    }

    #[test]
    fn dec10_borrowed_dom_sequences_reject_qualified_items_and_mixed_text() {
        for (xml, expected) in [
            ("<v><wrong/></v>", "[0]: unexpected sequence item name"),
            (
                "<v xmlns:p='urn:x'><p:item/></v>",
                "[0]: unexpected sequence item name",
            ),
            ("<v> x </v>", "[0]: unexpected sequence content"),
        ] {
            parse!(xml, doc, root);
            assert_eq!(
                Vec::<Cow<'_, str>>::from_xml_element_borrowed_with_context(
                    root,
                    &mut Context::new(Limits::default())
                )
                .expect_err("invalid sequence content")
                .to_string(),
                expected
            );
        }
        parse!("<v> \t<item>a</item>\n</v>", doc, root);
        assert_eq!(
            Vec::<Cow<'_, str>>::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default())
            )
            .expect("whitespace around items"),
            [Cow::Borrowed("a")]
        );
    }

    #[test]
    fn dec10_borrowed_dom_scalar_rejections_keep_diagnostics() {
        parse!("<v><child/></v>", doc, root);
        assert_eq!(
            Cow::<str>::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default())
            )
            .expect_err("child elements")
            .to_string(),
            "scalar element contains child elements"
        );
        assert_eq!(
            Cow::<[u8]>::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default())
            )
            .expect_err("byte scalar child")
            .to_string(),
            "scalar element contains child elements"
        );
        parse!(
            "<v xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/>",
            doc,
            root
        );
        for error in [
            Cow::<str>::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default()),
            )
            .expect_err("required scalar nil"),
            Vec::<Cow<'_, str>>::from_xml_element_borrowed_with_context(
                root,
                &mut Context::new(Limits::default()),
            )
            .expect_err("required sequence nil"),
        ] {
            assert_eq!(
                error.to_string(),
                "null is not allowed for a required value"
            );
        }
    }

    #[test]
    fn dec10_default_enum_dom_policy_ignores_ordinary_attributes() {
        parse!("<v extra='allowed'><chosen/></v>", doc, root);
        assert_eq!(
            crate::serialization::enum_support::read(
                root,
                &mut Context::new(Limits::default()),
                |child, _| Ok(String::from(child.local_name()))
            )
            .expect("default policy"),
            "chosen"
        );
    }

    #[test]
    fn dec10_unknown_children_enforce_the_next_collection_entry() {
        use crate::serialization::field_routing::FromXmlElementFields;
        parse!("<v><a/><b/></v>", doc, root);
        for maximum in [0, 1, 2] {
            let result = UnknownChildren::read_fields(
                root,
                &mut Context::new(Limits::default().with_collection_entries(maximum)),
                &[],
            );
            if maximum == 2 {
                assert_eq!(result.expect("exact entry budget").0.len(), 2);
            } else {
                limit_error(
                    result.expect_err("entry budget"),
                    Limit::CollectionEntries,
                    maximum,
                );
            }
        }
    }

    #[test]
    fn dec10_child_discriminators_ignore_same_local_name_in_another_namespace() {
        parse!(
            "<v xmlns:p='urn:payload'><p:kind>wrong</p:kind><kind>chosen</kind></v>",
            doc,
            root
        );
        assert_eq!(
            crate::serialization::tagged::dom::discriminator(
                root,
                "kind",
                true,
                true,
                1,
                &Context::new(Limits::default()),
            )
            .expect("unqualified discriminator"),
            "chosen"
        );
    }

    #[cfg(feature = "std")]
    #[test]
    fn dec10_instant_dom_propagates_invalid_tuple_shape() {
        parse!("<v/>", doc, root);
        InstantOffset::from_xml_element_with_context(root, &mut Context::new(Limits::default()))
            .expect_err("missing offset tuple members");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_binary_dom_writer_admits_three_bytes_at_four_encoded_characters() {
        let value = Binary(b"abc");
        let mut out = String::new();
        value
            .write_xml_element_with_context(
                XmlName::new("v"),
                &mut out,
                &mut Context::new(Limits::default().with_scalar_bytes(4)),
            )
            .expect("base64 occupies four, not six characters");
        assert_eq!(out, "<v>YWJj</v>");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_empty_cdata_is_permitted_in_a_nil_element() {
        let mut doc = crate::dom::Document::new().expect("document");
        let empty = doc
            .create_cdata("")
            .expect("empty character data")
            .into_handle();
        let mut root = doc.append_element("v").expect("root");
        root.set_attribute_ns(
            Some(crate::serialization::option::XSI),
            Some("xsi"),
            "nil",
            "true",
        )
        .expect("nil attribute");
        root.append_child(empty)
            .expect("attach empty character data");
        assert!(
            crate::serialization::derive_support::dom::nil_with_context(
                root.as_ref(),
                &Context::new(Limits::default())
            )
            .expect("empty CDATA does not give a nil element value content")
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_tag_attribute_collision_ignores_namespaces_but_reports_real_collisions() {
        use crate::serialization::tagged::dom::mark;
        let mut doc = crate::dom::Document::new().expect("document");
        let mut root = doc.append_element("v").expect("root");
        root.set_attribute_ns(Some("urn:payload"), Some("p"), "kind", "payload")
            .expect("qualified payload attribute");
        mark(
            &mut root,
            "kind",
            "chosen",
            false,
            &mut Context::new(Limits::default()),
        )
        .expect("different expanded name is not a collision");
        assert_eq!(root.as_ref().attribute("kind").expect("tag"), "chosen");
        assert_eq!(
            root.as_ref()
                .attribute_ns(Some("urn:payload"), "kind")
                .expect("payload"),
            "payload"
        );
        assert_eq!(
            mark(
                &mut root,
                "kind",
                "other",
                false,
                &mut Context::new(Limits::default())
            )
            .expect_err("unqualified attribute collision")
            .to_string(),
            "internal enum tag collides with payload attribute"
        );
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_dom_append_helpers_reject_a_text_node_parent_without_panicking() {
        fn reject(value: &impl ToXmlElement) {
            let mut doc = crate::dom::Document::new().expect("document");
            let mut root = doc.append_element("parent").expect("root");
            let mut text = root
                .append_text("not a container")
                .expect("text")
                .into_node();
            let error = value
                .append_xml_element_with_context(
                    &mut text,
                    XmlName::new("v"),
                    &mut Context::new(Limits::default()),
                )
                .expect_err("a text node cannot contain an element");
            assert!(matches!(error.cause(), Error::Node(_)), "{error:?}");
        }
        reject(&Scalar::new(1_u8));
        reject(&(1_u8, 2_u8));
        reject(&vec![1_u8]);
        reject(&crate::serialization::map::Entry {
            key: 1_u8,
            value: 2_u8,
        });
        reject(&MixedContent::<()>::new(Vec::new()));
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_mixed_dom_preserves_text_and_cdata_and_checks_item_limits() {
        let mixed = MixedContent::<()>::new(vec![
            Content::CData(String::from("prefix")),
            Content::Text(String::from("a\r")),
            Content::CData(String::from("b")),
        ]);
        let mut doc = crate::dom::Document::new().expect("document");
        let mut parent = doc.root_mut().into_node();
        let root = mixed
            .append_xml_element_with_context(
                &mut parent,
                XmlName::new("v"),
                &mut Context::new(Limits::default().with_collection_entries(3)),
            )
            .expect("three mixed items");
        let nodes = root
            .as_ref()
            .as_node()
            .children()
            .map(|node| (node.kind(), node.string_value().into_owned()))
            .collect::<Vec<_>>();
        assert_eq!(
            nodes,
            [
                (crate::NodeKind::CData, String::from("prefix")),
                (crate::NodeKind::Text, String::from("a\r")),
                (crate::NodeKind::CData, String::from("b")),
            ]
        );
        let one = MixedContent::<()>::new(vec![Content::Text(String::from("a"))]);
        one.append_xml_element_with_context(
            &mut parent,
            XmlName::new("v"),
            &mut Context::new(Limits::default().with_collection_entries(1)),
        )
        .expect("one mixed item fits one slot");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_buffer_dom_retains_cdata_node_kind() {
        let value =
            BufferedElement::from_xml_str("<v>prefix<![CDATA[a]]></v>").expect("CDATA buffer");
        let mut doc = crate::dom::Document::new().expect("document");
        let mut parent = doc.root_mut().into_node();
        let root = value
            .append_xml_element_with_context(
                &mut parent,
                XmlName::new("v"),
                &mut Context::new(Limits::default()),
            )
            .expect("append CDATA buffer");
        let child = root
            .as_ref()
            .as_node()
            .children()
            .nth(1)
            .expect("separate CDATA child");
        assert_eq!(child.kind(), crate::NodeKind::CData);
        assert_eq!(child.string_value(), "a");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_map_key_failures_keep_key_paths_in_both_dom_outputs() {
        let values = BTreeMap::from([(String::from("long"), String::new())]);
        let limits = Limits::default().with_scalar_bytes(0);
        let attribute_map = AttributeMap::new(values.clone());
        let path = [
            PathSegment::Index(0),
            PathSegment::Field(String::from("key")),
        ];
        let mut doc = crate::dom::Document::new().expect("document");
        let error = attribute_map
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut Context::new(limits),
            )
            .expect_err("attribute key");
        assert_eq!(error.path().cloned().collect::<Vec<_>>(), path);
        let error = attribute_map
            .write_xml_element_with_context(
                XmlName::new("v"),
                &mut String::new(),
                &mut Context::new(limits),
            )
            .expect_err("attribute key");
        assert_eq!(error.path().cloned().collect::<Vec<_>>(), path);
        let error = values
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut Context::new(limits),
            )
            .expect_err("element key");
        assert_eq!(error.path().cloned().collect::<Vec<_>>(), path);
        let error = values
            .write_xml_element_with_context(
                XmlName::new("v"),
                &mut String::new(),
                &mut Context::new(limits),
            )
            .expect_err("element key");
        assert_eq!(error.path().cloned().collect::<Vec<_>>(), path);
    }

    #[cfg(all(feature = "readwrite-dom", feature = "derive"))]
    #[test]
    fn dec10_namespace_scope_return_restores_following_sibling_names() {
        #[derive(crate::serialization::ToXmlElement)]
        #[expect(
            clippy::empty_structs_with_brackets,
            reason = "exercise named-struct namespace output; unit structs use a different derive path"
        )]
        struct Value {}
        let mut context = Context::new(Limits::default());
        context.replace_default_namespace(true);
        let mut xml = String::from("<outer xmlns='urn:ambient'><scope xmlns=''>");
        let previous = context.replace_default_namespace(false);
        1_u8.write_xml_element_with_context(XmlName::new("inside"), &mut xml, &mut context)
            .expect("scoped value");
        xml.push_str("</scope>");
        context.replace_default_namespace(previous);
        Value {}
            .write_xml_element_with_context(XmlName::new("following"), &mut xml, &mut context)
            .expect("following unqualified value");
        xml.push_str("</outer>");
        parse!(&xml, doc, root);
        let following = root
            .as_node()
            .child_elements()
            .nth(1)
            .expect("following sibling");
        assert_eq!(following.local_name(), "following");
        assert_eq!(following.namespace_uri(), None, "{xml}");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_sequence_append_validates_the_item_name_before_mutating_the_parent() {
        struct InvalidItem;
        impl ItemName for InvalidItem {
            const LOCAL: &'static str = "bad:name";
        }
        let sequence = Sequence::new(vec![1_u8]).with_item_name::<InvalidItem>();
        let mut doc = crate::dom::Document::new().expect("document");
        let error = sequence
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut Context::new(Limits::default()),
            )
            .expect_err("invalid item name");
        assert_eq!(error.to_string(), "invalid XML mapping name");
        assert!(doc.document_element().is_none());
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_sorted_dom_writers_reject_sort_storage_before_writing() {
        let mut out = String::new();
        let limits = Limits::default().with_buffered_bytes(0);
        let error = SortedMap(BTreeMap::from([(1_u8, 2_u8)]))
            .write_xml_element_with_context(XmlName::new("v"), &mut out, &mut Context::new(limits))
            .expect_err("pair reference storage");
        limit_error(error, Limit::BufferedBytes, 0);
        let error = SortedSet(BTreeSet::from([1_u8]))
            .write_xml_element_with_context(XmlName::new("v"), &mut out, &mut Context::new(limits))
            .expect_err("reference storage");
        limit_error(error, Limit::BufferedBytes, 0);
        assert_eq!(out, "");
    }

    #[cfg(feature = "readwrite-dom")]
    #[test]
    fn dec10_unknown_attribute_writer_propagates_invalid_xml_text() {
        let value = UnknownAttributes(vec![(
            OwnedName::new(XmlName::new("a")),
            String::from("\0"),
        )]);
        assert!(
            value
                .write_attributes(&mut String::new(), &mut Context::new(Limits::default()))
                .is_err()
        );
    }
}
