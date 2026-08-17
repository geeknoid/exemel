use crate::serialization::*;
use crate::serialization::{
    derive_support::events, element_state::NativeState as _, event_source::NativeSource as _,
};
use crate::{Interner, XmlEvent, XmlName};
use alloc::{
    borrow::Cow,
    string::{String, ToString},
    vec,
    vec::Vec,
};
use core::cell::Cell;

#[derive(Debug)]
struct Bare;
impl ToXmlEvents for Bare {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut phase = 0;
        move |names: &mut Interner, _: &mut String, _: &mut Context| {
            let event = match phase {
                0 => Some(events::start(name, vec![], names)?),
                1 => Some(
                    // #[gamma::skip(try.propagate_to_unwrap, tag = "equivalent", reason = "Reaching phase one requires start with this immutable name to have succeeded. end only repeats that same name validation and infallible interning.")]
                    events::end(name, names)?,
                ),
                _ => None,
            };
            phase += 1;
            Ok(event)
        }
    }
}

#[test]
fn bare_source_emits_one_complete_element_then_stops() {
    let mut names = Interner::new();
    let mut text = String::new();
    let mut context = Context::new(Limits::default());
    let mut source = Bare.element_source(XmlName::new("child"));
    let start = source
        .next(&mut names, &mut text, &mut context)
        .expect("start");
    assert!(matches!(
        start,
        Some(XmlEvent::StartElement { empty: false, .. })
    ));
    let end = source
        .next(&mut names, &mut text, &mut context)
        .expect("end");
    assert!(matches!(end, Some(XmlEvent::EndElement { .. })));
    assert!(
        source
            .next(&mut names, &mut text, &mut context)
            .expect("exhausted")
            .is_none()
    );
    let mut invalid = Bare.element_source(XmlName::new("bad:name"));
    invalid
        .next(&mut names, &mut text, &mut context)
        .expect_err("invalid XML name");
}

#[test]
fn campaign_scalar_and_unit_sources_reject_names_and_depth_before_emitting_anything() {
    fn check(mut source: impl EventSource, depth: usize) {
        let mut names = Interner::new();
        let mut text = String::new();
        let mut context = Context::new(Limits::default().with_depth(depth));
        let error = source
            .next(&mut names, &mut text, &mut context)
            .expect_err("root admission");
        if depth == 0 {
            assert_eq!(
                error.to_string(),
                "mapping depth limit exceeded (maximum 0)"
            );
        }
        assert_eq!(context.depth(), 0);
    }
    fn exact(mut source: impl EventSource) {
        assert!(
            source
                .next(
                    &mut Interner::new(),
                    &mut String::new(),
                    &mut Context::new(Limits::default().with_depth(1))
                )
                .expect("exact root depth")
                .is_some()
        );
    }
    let value = String::from("text");
    let hex = Hex(vec![0xab_u8]);
    for (name, depth) in [(XmlName::new("invalid:name"), 10), (XmlName::new("v"), 0)] {
        check(().element_source(name), depth);
        check(value.element_source(name), depth);
        check(hex.element_source(name), depth);
        check(String::from("owned").into_element_source(name), depth);
        check((1_u8, 2_u8).element_source(name), depth);
    }
    let name = XmlName::new("v");
    exact(().element_source(name));
    exact(value.element_source(name));
    exact(hex.element_source(name));
    exact(String::from("owned").into_element_source(name));
    exact((1_u8, 2_u8).element_source(name));
}

#[test]
fn campaign_ordered_sources_report_the_first_item_index_before_admission() {
    fn check(mut source: impl EventSource) {
        let mut names = Interner::new();
        let mut text = String::new();
        source
            .next(&mut names, &mut text, &mut Context::new(Limits::default()))
            .expect("root");
        let error = source
            .next(
                &mut names,
                &mut text,
                &mut Context::new(Limits::default().with_collection_entries(0)),
            )
            .expect_err("first item exceeds collection limit");
        assert!(error.to_string().starts_with("[0]: "));
    }
    check((1_u8, 2_u8).element_source(XmlName::new("v")));
    check(crate::serialization::compound_source::four(
        (1_u8, 2_u8, 3_u8, 4_u8),
        XmlName::new("v"),
    ));
}

#[test]
fn campaign_mixed_source_checks_child_depth_after_a_non_element_item() {
    let value = MixedContent::<Bare>::new(vec![
        Content::Text(String::from("a")),
        Content::Element {
            name: OwnedName::new(XmlName::new("child")),
            value: Bare,
        },
    ]);
    let mut source = value.element_source(XmlName::new("v"));
    let mut names = Interner::new();
    let mut text = String::new();
    for _ in 0..2 {
        source
            .next(&mut names, &mut text, &mut Context::new(Limits::default()))
            .expect("root then text");
    }
    let error = source
        .next(
            &mut names,
            &mut text,
            &mut Context::new(Limits::default().with_depth(0)),
        )
        .expect_err("child depth");
    assert!(error.to_string().starts_with("[1]: "));
}

#[test]
fn campaign_snapshot_capture_preserves_depth_without_adding_a_phantom_ancestor() {
    let context = Context::new(Limits::default().with_depth(1));
    let mut names = Interner::new();
    let captured = crate::serialization::snapshot::capture(
        &String::from("text"),
        XmlName::new("v"),
        &mut names,
        &context,
    )
    .expect("one level");
    assert_eq!(captured.len(), 3);
    assert_eq!(context.depth(), 0);
}

#[test]
fn campaign_scalar_state_rejects_all_content_before_start_and_a_second_start() {
    let mut names = Interner::new();
    let mut context = Context::new(Limits::default());
    let end = events::end(XmlName::new("v"), &mut names).expect("end");
    for event in [
        XmlEvent::Comment("comment".into()),
        XmlEvent::ProcessingInstruction {
            target: "p".into(),
            data: "data".into(),
        },
        XmlEvent::Text("text".into()),
        XmlEvent::CData("data".into()),
        end,
    ] {
        assert_eq!(
            String::element_state()
                .push(&event, &names, &mut context)
                .expect_err("not started")
                .to_string(),
            "expected scalar element content"
        );
    }
    let start = events::start(XmlName::new("v"), vec![], &mut names).expect("start");
    let mut state = String::element_state();
    state.push(&start, &names, &mut context).expect("root");
    assert_eq!(
        state
            .push(&start, &names, &mut context)
            .expect_err("second root")
            .to_string(),
        "expected scalar element content"
    );
}

#[test]
fn campaign_encoder_rejects_document_boundaries_inside_a_source_subtree() {
    for boundary in [
        XmlEvent::StartDocument { declaration: None },
        XmlEvent::EndDocument,
    ] {
        let mut phase = 0;
        let source = move |names: &mut Interner, _: &mut String, _: &mut Context| {
            let event = match phase {
                0 => Some(events::start(XmlName::new("v"), vec![], names)?),
                1 => Some(boundary.clone()),
                _ => None,
            };
            phase += 1;
            Ok(event)
        };
        let mut encoder = EventEncoder::new(source, false, Limits::default());
        assert!(encoder.next_event().expect("root").is_some());
        assert_eq!(
            encoder
                .next_event()
                .expect_err("nested document boundary")
                .to_string(),
            "element source emitted content outside its subtree"
        );
    }
}

#[test]
fn campaign_root_check_rejects_each_independent_expanded_name_mismatch() {
    struct Named;
    impl FromXmlEvents for Named {
        const ROOT_LOCAL: Option<&'static str> = Some("right");
        const ROOT_NAMESPACE: Option<&'static str> = Some("urn:right");
        fn element_state() -> impl ElementState<Self> {
            |_: &XmlEvent<'_>, _: &Interner, _: &mut Context| Ok(None::<Self>)
        }
    }
    for (local, namespace, accepted) in [
        ("right", Some("urn:right"), true),
        ("wrong", Some("urn:right"), false),
        ("right", Some("urn:wrong"), false),
        ("right", None, false),
    ] {
        let event = crate::model::XmlEvent::start_element(XmlName {
            local,
            namespace,
            prefix: None,
        });
        assert_eq!(
            crate::serialization::decoder::check_root::<Named>(&event).is_ok(),
            accepted
        );
    }
}

#[test]
fn campaign_flattened_string_keys_reject_namespaces_with_a_specific_diagnostic() {
    use crate::serialization::xml_field_key::XmlFieldKey as _;
    assert_eq!(
        String::from_xml_field_name(XmlName {
            local: "id",
            namespace: Some("urn:a"),
            prefix: Some("a")
        })
        .expect_err("string key cannot retain namespace")
        .to_string(),
        "namespaced flattened map keys require OwnedName"
    );
}

#[test]
fn campaign_borrowed_document_value_without_end_document_is_still_incomplete() {
    let mut names = Interner::new();
    let start = events::start(XmlName::new("v"), vec![], &mut names).expect("start");
    let end = events::end(XmlName::new("v"), &mut names).expect("end");
    let mut decoder = Cow::<str>::borrowed_decoder(Limits::default());
    for event in [
        XmlEvent::StartDocument { declaration: None },
        start,
        XmlEvent::Text("text".into()),
        end,
    ] {
        decoder
            .push(&crate::model::XmlEvent::borrow_raw(&event, &names))
            .expect("partial document");
    }
    assert_eq!(
        decoder
            .finish()
            .expect_err("missing document end")
            .to_string(),
        "incomplete XML event stream"
    );
}

#[test]
fn campaign_nil_rejection_diagnostics_match_for_native_and_public_events() {
    let mut names = Interner::new();
    let nil = events::start(
        XmlName::new("v"),
        vec![(
            XmlName {
                local: "nil",
                namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
                prefix: Some("xsi"),
            },
            String::from("true"),
        )],
        &mut names,
    )
    .expect("nil element");
    assert_eq!(
        events::reject_nil(&nil, &names)
            .expect_err("native required")
            .to_string(),
        "null is not allowed for a required value"
    );
    assert_eq!(
        crate::serialization::public_events::reject_nil(&crate::model::XmlEvent::borrow_raw(
            &nil, &names
        ))
        .expect_err("public required")
        .to_string(),
        "null is not allowed for a required value"
    );
}

#[test]
fn campaign_attribute_map_entry_events_keep_distinct_key_and_value_names() {
    let key = String::from("alpha");
    let value = String::from("one");
    let mut source = super::entry_source(&key, &value, XmlName::new("entry"));
    let mut names = Interner::new();
    let mut text = String::new();
    let mut context = Context::new(Limits::default());
    let root = source
        .next(&mut names, &mut text, &mut context)
        .expect("entry start")
        .expect("event");
    let (_, _, attributes) = events::start_tag(&root).expect("entry");
    assert_eq!(attributes.len(), 1);
    assert_eq!(names.resolve(attributes[0].expanded.local), "key");
    assert_eq!(attributes[0].value.as_str(), "alpha");
    let child = source
        .next(&mut names, &mut text, &mut context)
        .expect("value start")
        .expect("event");
    let (_, expanded, _) = events::start_tag(&child).expect("value");
    assert_eq!(names.resolve(expanded.local), "value");
}

#[test]
fn option_sequence_and_mixed_sources_check_depth_before_custom_children() {
    struct OptionalBare(Bare);
    impl ToXmlEvents for OptionalBare {
        const IS_OPTION: bool = true;

        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            self.0.element_source(name)
        }
    }

    let mut names = Interner::new();
    let mut text = String::new();
    let nested = OptionalBare(Bare);
    let mixed: MixedContent<Bare> = MixedContent::new(vec![Content::Element {
        name: OwnedName::new(XmlName::new("item")),
        value: Bare,
    }]);
    macro_rules! depth {
        ($source:expr) => {{
            let mut source = $source;
            source
                .next(
                    &mut names,
                    &mut text,
                    &mut Context::new(Limits::default().with_depth(0)),
                )
                .expect_err("wrapper exceeds depth");
            let mut source = $source;
            assert!(
                source
                    .next(&mut names, &mut text, &mut Context::new(Limits::default()))
                    .expect("root")
                    .is_some()
            );
            source
                .next(
                    &mut names,
                    &mut text,
                    &mut Context::new(Limits::default().with_depth(0)),
                )
                .expect_err("custom child exceeds depth");
        }};
    }
    depth!(crate::serialization::option::source(
        Some(&nested),
        XmlName::new("v")
    ));
    depth!(crate::serialization::sequence::source_with(
        [Bare].into_iter(),
        XmlName::new("v"),
        XmlName::new("item"),
        |value, _| {
            let mut phase = 0;
            move |names: &mut Interner, _: &mut String, _: &mut Context| {
                let _ = &value;
                let event = match phase {
                    0 => Some(events::start(XmlName::new("item"), vec![], names)?),
                    1 => Some(events::end(XmlName::new("item"), names)?),
                    _ => None,
                };
                phase += 1;
                Ok(event)
            }
        }
    ));
    depth!(mixed.element_source(XmlName::new("v")));
    let mut source = crate::serialization::option::source::<String>(None, XmlName::new("v"));
    source
        .next(
            &mut names,
            &mut text,
            &mut Context::new(Limits::default().with_scalar_bytes(3)),
        )
        .expect_err("nil value exceeds text budget");
    let value = Some(vec![String::from("x")]);
    let mut encoder = value.encoder_with_limits(XmlName::new("v"), Limits::default().with_depth(2));
    while encoder
        .next_event()
        .expect("two levels suffice for optional sequence")
        .is_some()
    {}
    let mixed: MixedContent<Bare> = MixedContent::new(vec![Content::Text(String::from("text"))]);
    let mut source = mixed.element_source(XmlName::new("v"));
    source
        .next(&mut names, &mut text, &mut Context::new(Limits::default()))
        .expect("root");
    assert!(
        source
            .next(
                &mut names,
                &mut text,
                &mut Context::new(Limits::default().with_collection_entries(1))
            )
            .expect("one text item")
            .is_some()
    );
}

#[test]
fn sequence_mapping_names_and_content_errors_are_exact() {
    let mut names = Interner::new();
    let root = events::start(XmlName::new("v"), vec![], &mut names).expect("root");
    let mut context = Context::new(Limits::default());
    let mut state = crate::serialization::sequence::state::<Vec<String>>(XmlName::new("not:item"));
    state
        .push(&root, &names, &mut context)
        .expect_err("invalid item name");
    let mut source = crate::serialization::sequence::source_with(
        [Bare].into_iter(),
        XmlName::new("v"),
        XmlName::new("not:item"),
        |_, _| |_: &mut Interner, _: &mut String, _: &mut Context| Ok(None),
    );
    source
        .next(&mut names, &mut String::new(), &mut context)
        .expect_err("invalid item name");
    let mut state = crate::serialization::sequence::state::<Vec<String>>(XmlName::new("item"));
    state.push(&root, &names, &mut context).expect("wrapper");
    assert_eq!(
        state
            .push(&XmlEvent::Text("bad".into()), &names, &mut context)
            .expect_err("unexpected text")
            .to_string(),
        "[0]: unexpected sequence content"
    );
}

#[test]
fn borrowed_states_reject_nil_bad_sequence_events_and_decoder_framing_errors() {
    use crate::serialization::borrowed::NativeBorrowedState as _;
    let mut names = Interner::new();
    let root = events::start(XmlName::new("v"), vec![], &mut names).expect("root");
    let end = events::end(XmlName::new("v"), &mut names).expect("end");
    let nil = events::start(
        XmlName::new("v"),
        vec![(
            XmlName {
                local: "nil",
                prefix: Some("x"),
                namespace: Some("http://www.w3.org/2001/XMLSchema-instance"),
            },
            String::from("true"),
        )],
        &mut names,
    )
    .expect("nil root");
    let mut context = Context::new(Limits::default());
    Cow::<str>::borrowed_element_state()
        .push_raw(&nil, &names, &mut context)
        .expect_err("non-optional string rejects nil");
    Vec::<String>::borrowed_element_state()
        .push_raw(&nil, &names, &mut context)
        .expect_err("non-optional sequence rejects nil");
    assert_eq!(
        Vec::<String>::borrowed_element_state()
            .push_raw(&XmlEvent::EndDocument, &names, &mut context)
            .expect_err("missing wrapper")
            .to_string(),
        "expected sequence wrapper"
    );
    let mut state = Vec::<String>::borrowed_element_state();
    state
        .push_raw(&root, &names, &mut context)
        .expect("wrapper");
    assert_eq!(
        state
            .push_raw(&XmlEvent::Text("bad".into()), &names, &mut context)
            .expect_err("bad sequence text")
            .to_string(),
        "[0]: unexpected sequence content"
    );
    state
        .push_raw(&end, &names, &mut context)
        .expect("complete");
    assert_eq!(
        state
            .push_raw(&end, &names, &mut context)
            .expect_err("complete twice")
            .to_string(),
        "borrowed sequence is already complete"
    );
    let mut decoder = Cow::<str>::borrowed_decoder(Limits::default());
    for event in [
        XmlEvent::StartDocument { declaration: None },
        root.clone(),
        XmlEvent::Text("value".into()),
        end.clone(),
        XmlEvent::Text(" \n".into()),
        XmlEvent::EndDocument,
    ] {
        decoder
            .push(&crate::model::XmlEvent::borrow_raw(&event, &names))
            .expect("document with trailing whitespace");
    }
    assert_eq!(decoder.finish().expect("value"), "value");
    let mut decoder = Cow::<str>::borrowed_element_decoder(Limits::default());
    decoder
        .push(&crate::model::XmlEvent::borrow_raw(&root, &names))
        .expect("root");
    let wrong_end = events::end(XmlName::new("wrong"), &mut names).expect("wrong end");
    decoder
        .push(&crate::model::XmlEvent::borrow_raw(&wrong_end, &names))
        .expect_err("mismatched end element");
}

#[test]
fn tagged_sources_enforce_payload_errors_tag_lengths_collisions_and_name_capacity() {
    use crate::serialization::tagged;
    let mut names = Interner::new();
    let mut text = String::new();
    let failure =
        |_: &mut Interner, _: &mut String, _: &mut Context| Err(Error::mapping("payload failure"));
    let mut source = tagged::source(failure, "kind", "value", false);
    assert_eq!(
        source
            .next(&mut names, &mut text, &mut Context::new(Limits::default()))
            .expect_err("payload")
            .to_string(),
        "payload failure"
    );
    for (maximum, accepted) in [(4, false), (5, true)] {
        let mut source = tagged::source(
            Bare.element_source(XmlName::new("v")),
            "kind",
            "value",
            false,
        );
        assert_eq!(
            source
                .next(
                    &mut names,
                    &mut text,
                    &mut Context::new(Limits::default().with_scalar_bytes(maximum))
                )
                .is_ok(),
            accepted
        );
    }

    let payload = |names: &mut Interner, _: &mut String, _: &mut Context| {
        events::start(
            XmlName::new("v"),
            vec![(XmlName::new("kind"), String::from("old"))],
            names,
        )
        .map(Some)
    };
    assert_eq!(
        tagged::source(payload, "kind", "value", false)
            .next(&mut names, &mut text, &mut Context::new(Limits::default()))
            .expect_err("collision")
            .to_string(),
        "internal enum tag collides with payload attribute"
    );
    let mut names = Interner::new();
    names.intern("v");
    names.set_capacity_limits(names.len(), usize::MAX);
    tagged::source(
        Bare.element_source(XmlName::new("v")),
        "kind",
        "value",
        false,
    )
    .next(&mut names, &mut text, &mut Context::new(Limits::default()))
    .expect_err("text tag requires buffered output");
}

#[test]
fn late_tag_scan_rejects_bad_discriminators_before_replay_and_retains_ancestor_depth() {
    use crate::serialization::tagged;
    for xml in [
        "<v><kind>a</kind><kind>b</kind></v>",
        "<v><kind><nested/></kind></v>",
    ] {
        let buffer = BufferedElement::from_xml_str(xml).expect("buffer");
        let replayed = Cell::new(false);
        let mut state = tagged::late_state(
            "kind",
            None,
            false,
            |_, _, _| -> Result<Option<()>, Error> {
                replayed.set(true);
                Err(Error::mapping("unexpected payload replay"))
            },
        );
        let mut context = Context::new(Limits::default());
        let mut result = Ok(None);
        for event in buffer.raw_events() {
            result = state.push(event, buffer.interner(), &mut context);
            if result.is_err() {
                break;
            }
        }
        let message = result.expect_err("bad discriminator").to_string();
        assert!(
            !replayed.get(),
            "invalid tag must not invoke payload replay"
        );
        assert!(
            message == "duplicate field 'kind'" || message == "enum tag must contain only text"
        );
    }
    let buffer = BufferedElement::from_xml_str(
        "<v><data><kind>ignored</kind></data><kind>chosen</kind></v>",
    )
    .expect("buffer");
    let mut state = tagged::late_state("kind", Some("data"), false, |tag, event, context| {
        assert_eq!(tag, "chosen");
        match event.kind() {
            crate::model::EventKind::StartElement { name, .. } if name.local == "data" => {
                assert_eq!(context.depth(), 4);
                Ok(None)
            }
            crate::model::EventKind::EndElement { name } if name.local == "data" => {
                assert_eq!(context.depth(), 3);
                Ok(Some(()))
            }
            _ => Ok(None),
        }
    });
    let mut context = Context::new(Limits::default());
    context.enter_element().expect("ancestor");
    context.enter_element().expect("ancestor");
    let mut value = None;
    for event in buffer.raw_events() {
        context.observe(event).expect("input accounting");
        value = state
            .push(event, buffer.interner(), &mut context)
            .expect("late tag with nested non-tag payload");
    }
    assert_eq!(value, Some(()));
    let buffer =
        BufferedElement::from_xml_str("<v><kind>chosen</kind><data/></v>").expect("buffer");
    let mut state = tagged::late_state("kind", Some("data"), false, |_, event, _| {
        Ok(matches!(event.kind(), crate::model::EventKind::EndElement { .. }).then_some(()))
    });
    let mut context = Context::new(Limits::default().with_depth(1));
    let mut failed = false;
    for event in buffer.raw_events() {
        if state.push(event, buffer.interner(), &mut context).is_err() {
            failed = true;
            break;
        }
    }
    assert!(failed);
}
