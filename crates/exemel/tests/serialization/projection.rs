//! Public streaming projection, backpressure, borrowing, and lifecycle contracts.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use core::iter;
use core::mem;
use std::cell::Cell;

use exemel::ErrorCategory;
use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::serialization::projection::{Options, Projection};
use exemel::serialization::{Error, Limit, Limits};
use exemel::stream::{ByteReader, ReaderOptions};

use crate::owned_events;
use core::error;
use core::str;
use exemel::serialization::PublicState;

fn events(xml: &[u8]) -> owned_events::OwnedEvents {
    owned_events::OwnedEvents::parse(str::from_utf8(xml).unwrap())
}

#[test]
fn byte_projection_preserves_a_readers_preexisting_terminal_error() {
    let mut reader = ByteReader::new();
    let original = {
        let mut input = reader.push(b"<root></wrong>").unwrap();
        loop {
            match input.next_item() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("expected mismatched-end error"),
            }
        }
    };
    let path = [XmlName::new("root")];
    let mut session = Projection::<String>::new(&path)
        .bytes(reader, &Options::default())
        .unwrap();
    let error = session.push(b"<root/>").unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(error.to_string(), original.to_string());
    assert_eq!(session.failure().unwrap().to_string(), error.to_string());
    assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
}

#[test]
fn batches_stop_exactly_at_each_matching_close_and_do_not_prefetch() {
    events(b"<root><take>1</take><take>2</take></root>").with_events(|events| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        let mut session = Projection::<u32>::new(&path).events(&Options::default());
        let consumed = Cell::new(0);
        let mut output = session
            .push_many(events.iter().inspect(|_| consumed.set(consumed.get() + 1)))
            .unwrap();
        assert_eq!(format!("{output:?}"), "ProjectionItems { done: false, .. }");
        assert_eq!(consumed.get(), 0);
        assert_eq!(output.next().unwrap().unwrap(), 1);
        assert_eq!(consumed.get(), 5);
        assert_eq!(output.next().unwrap().unwrap(), 2);
        assert_eq!(consumed.get(), 8);
        assert!(output.next().is_none());
        assert_eq!(format!("{output:?}"), "ProjectionItems { done: true, .. }");
        assert_eq!(consumed.get(), events.len());
        assert!(output.next().is_none());
        drop(output);
        assert!(session.failure().is_none());
        session.finish().unwrap();
    });
}

#[test]
fn huge_lazy_batch_is_not_collected_or_converted_before_delivery() {
    events(b"<root><take>1</take></root>").with_events(|events| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        let consumed = Cell::new(0);
        let input = events[..2]
            .iter()
            .chain(events[2..5].iter().cycle().take(3_000_000))
            .chain(events[5..].iter())
            .inspect(|_| consumed.set(consumed.get() + 1));
        let mut session = Projection::<u32>::new(&path).events(&Options::default());
        let mut output = session.push_many(input).unwrap();
        assert_eq!(consumed.get(), 0);
        assert_eq!(output.next().unwrap().unwrap(), 1);
        assert_eq!(consumed.get(), 5);
        drop(output);
        assert_eq!(
            session.failure().unwrap().category(),
            ErrorCategory::Cancelled
        );
        assert_eq!(
            session.finish().unwrap_err().category(),
            ErrorCategory::Cancelled
        );
    });
}

#[test]
fn mapping_failure_after_delivery_is_sticky_and_stops_consumption() {
    events(b"<root><take>7</take><take>bad</take><take>9</take></root>").with_events(|events| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        let mut session = Projection::<u32>::new(&path).events(&Options::default());
        let consumed = Cell::new(0);
        let mut output = session
            .push_many(events.iter().inspect(|_| consumed.set(consumed.get() + 1)))
            .unwrap();
        let delivered = output.next().unwrap().unwrap();
        let error = output.next().unwrap().unwrap_err();
        assert_eq!(consumed.get(), 8);
        assert!(output.next().is_none());
        drop(output);
        let original = session.failure().unwrap().to_string();
        assert_eq!(error.to_string(), original);
        session.fail(Error::mapping("must not replace original"));
        let replayed = session
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err();
        assert_eq!(replayed.to_string(), original);
        assert_eq!(
            error::Error::source(&replayed).map(ToString::to_string),
            error::Error::source(session.failure().unwrap()).map(ToString::to_string)
        );
        assert!(error::Error::source(&replayed).is_some());
        assert_eq!(session.finish().unwrap_err().to_string(), original);
        assert_eq!(delivered, 7);
    });
}

#[test]
fn abandoned_empty_partial_and_last_value_operations_cancel_including_forget() {
    events(b"<root><take>1</take></root>").with_events(|events| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        for mode in 0..4 {
            let mut session = Projection::<u32>::new(&path).events(&Options::default());
            match mode {
                0 => drop(
                    session
                        .push_many(iter::empty::<&XmlEvent<'_, '_>>())
                        .unwrap(),
                ),
                1 => drop(session.push(&events[0]).unwrap()),
                2 => {
                    let mut output = session.push_many(&events[..5]).unwrap();
                    assert_eq!(output.next().unwrap().unwrap(), 1);
                    drop(output);
                }
                _ => mem::forget(session.push_many(events.iter()).unwrap()),
            }
            assert_eq!(
                session.failure().unwrap().category(),
                ErrorCategory::Cancelled
            );
            assert_eq!(
                session.push(&events[0]).unwrap_err().category(),
                ErrorCategory::Cancelled
            );
            assert_eq!(
                session.finish().unwrap_err().category(),
                ErrorCategory::Cancelled
            );
        }
    });
}

#[test]
fn single_event_pushes_yield_at_close_and_finish_checks_end_document() {
    events(b"<root><take>1</take></root>").with_events(|events| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        for omit_end in [true, false] {
            let mut session = Projection::<u32>::new(&path).events(&Options::default());
            let mut values = Vec::new();
            for (index, event) in events
                .iter()
                .enumerate()
                .take(events.len() - usize::from(omit_end))
            {
                let output: Vec<_> = session
                    .push(event)
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap();
                assert_eq!(output.len(), usize::from(index == 4));
                values.extend(output);
            }
            assert_eq!(values, [1]);
            assert_eq!(session.finish().is_err(), omit_end);
        }
        let mut session = Projection::<u32>::new(&path).events(&Options::default());
        session
            .push_many(events)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let error = session
            .push_many(iter::empty::<&XmlEvent<'_, '_>>())
            .unwrap_err();
        assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
    });
}

#[test]
fn no_match_empty_path_root_path_and_namespaces_are_exact() {
    events(b"<r xmlns:p='urn:v'><p:v>4</p:v><v>9</v><nested><p:v>8</p:v></nested></r>")
        .with_events(|events| {
            for (path, expected) in [
                (
                    vec![
                        XmlName::new("r"),
                        XmlName {
                            local: "v",
                            namespace: Some("urn:v"),
                            prefix: Some("ignored"),
                        },
                    ],
                    vec![4],
                ),
                (vec![XmlName::new("r"), XmlName::new("v")], vec![9]),
                (vec![XmlName::new("missing")], vec![]),
                (
                    vec![XmlName::new("r"), XmlName::new("nested"), XmlName::new("v")],
                    vec![],
                ),
            ] {
                let mut session = Projection::<u32>::new(&path).events(&Options::default());
                assert_eq!(
                    session
                        .push_many(events)
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap(),
                    expected
                );
                session.finish().unwrap();
            }
            let mut session = Projection::<u32>::new(&[]).events(&Options::default());
            assert!(session.push_many(events).unwrap().next().unwrap().is_err());
            assert!(session.finish().is_err());
            self::events(b"<v>8</v>").with_events(|events| {
                let path = [XmlName::new("v")];
                let mut session = Projection::<u32>::new(&path).events(&Options::default());
                assert_eq!(
                    session
                        .push_many(events)
                        .unwrap()
                        .collect::<Result<Vec<_>, _>>()
                        .unwrap(),
                    [8]
                );
                session.finish().unwrap();
            });
        });
}

#[test]
fn malformed_event_framing_and_incomplete_input_fail_after_delivery() {
    events(b"<root><take>1</take></root>").with_events(|valid| {
        let path = [XmlName::new("root"), XmlName::new("take")];
        for suffix in [
            vec![
                XmlEvent::start_element(XmlName::new("root")),
                XmlEvent::new(EventKind::EndDocument),
            ],
            vec![
                XmlEvent::start_element(XmlName::new("take")),
                XmlEvent::end_element(XmlName::new("root")),
            ],
            vec![XmlEvent::new(EventKind::EndDocument)],
            vec![
                XmlEvent::end_element(XmlName::new("root")),
                XmlEvent::end_element(XmlName::new("root")),
            ],
        ] {
            let mut session = Projection::<u32>::new(&path).events(&Options::default());
            let mut output = session
                .push_many(valid[..5].iter().chain(suffix.iter()))
                .unwrap();
            assert_eq!(output.next().unwrap().unwrap(), 1);
            assert!(output.next().unwrap().is_err());
            assert!(output.next().is_none());
            drop(output);
            assert!(session.finish().is_err());
        }
    });
}

#[test]
fn document_match_budgets_are_distinct_from_per_value_collections_and_depth() {
    events(b"<root><take><item>1</item><item>2</item></take><take><item>3</item><item>4</item></take></root>").with_events(|events| {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let options = Options::default()
        .with_document_limits(Limits::default().with_collection_entries(1))
        .with_value_limits(Limits::default().with_collection_entries(2).with_depth(2));
    let mut session = Projection::<Vec<u32>>::new(&path).events(&options);
    let mut output = session.push_many(events).unwrap();
    assert_eq!(output.next().unwrap().unwrap(), [1, 2]);
    assert_eq!(
        output.next().unwrap().unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    drop(output);
    assert!(matches!(
        session.failure().unwrap(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            maximum: 1
        }
    ));
    assert!(session.finish().is_err());

    let options =
        Options::default().with_value_limits(Limits::default().with_collection_entries(1));
    let mut session = Projection::<Vec<u32>>::new(&path).events(&options);
    assert!(
        session
            .push_many(events)
            .unwrap()
            .next()
            .unwrap()
            .is_err()
    );
    assert!(session.finish().is_err());

    let options = Options::default()
        .with_value_limits(Limits::default().with_depth(2).with_collection_entries(2));
    let mut session = Projection::<Vec<u32>>::new(&path).events(&options);
    assert_eq!(
        session
            .push_many(events)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        [vec![1, 2], vec![3, 4]]
    );
    session.finish().unwrap();
    });
}

#[test]
fn skipped_content_obeys_document_limits_across_matches() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    for (xml, limits) in [
        (
            "<root><take>1</take><skip><deep/></skip></root>",
            Limits::default().with_depth(2),
        ),
        (
            "<root><take>1</take><skip>too much</skip></root>",
            Limits::default().with_scalar_bytes(3),
        ),
        (
            "<root><take>1</take><skip attr='too much'/></root>",
            Limits::default().with_scalar_bytes(3),
        ),
        (
            "<root>ab<take>1</take>cd</root>",
            Limits::default().with_scalar_bytes(3),
        ),
    ] {
        events(xml.as_bytes()).with_events(|events| {
            let mut session = Projection::<u32>::new(&path)
                .events(&Options::default().with_document_limits(limits));
            let mut output = session.push_many(events).unwrap();
            assert_eq!(output.next().unwrap().unwrap(), 1);
            assert_eq!(
                output.next().unwrap().unwrap_err().category(),
                ErrorCategory::ResourceLimit
            );
            drop(output);
            assert!(session.finish().is_err());
        });
    }
}

#[test]
fn byte_chunks_cover_all_splits_empty_input_unicode_and_utf16() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let xml = "<root><take>α😀</take><take>last</take></root>";
    for split in 0..=xml.len() {
        let mut session = Projection::<String>::new(&path)
            .bytes(ByteReader::new(), &Options::default())
            .unwrap();
        let mut values = Vec::new();
        for chunk in [&xml.as_bytes()[..split], &[], &xml.as_bytes()[split..]] {
            let mut output = session.push(chunk).unwrap();
            assert_eq!(
                format!("{output:?}"),
                "ByteProjectionItems { done: false, .. }"
            );
            values.extend(output.by_ref().collect::<Result<Vec<_>, _>>().unwrap());
            assert_eq!(
                format!("{output:?}"),
                "ByteProjectionItems { done: true, .. }"
            );
        }
        values.extend(
            session
                .finish()
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
        );
        assert_eq!(values, ["α😀", "last"]);
    }
    let utf16: Vec<u8> = [0xff, 0xfe]
        .into_iter()
        .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let mut session = Projection::<String>::new(&path)
        .bytes(ByteReader::new(), &Options::default())
        .unwrap();
    let mut values = Vec::new();
    for chunk in utf16.chunks(1) {
        values.extend(
            session
                .push(chunk)
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap(),
        );
    }
    values.extend(
        session
            .finish()
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
    );
    assert_eq!(values, ["α😀", "last"]);
}

#[test]
fn byte_projection_yields_before_later_malformed_skipped_or_trailing_input() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    for suffix in [
        "<skip><a></skip></root>",
        "<skip>&unknown;</skip></root>",
        "<skip><unbound:x/></skip></root>",
        "</root><extra/>",
        "</root><!--",
        "",
    ] {
        let xml = format!("<root><take>7</take>{suffix}");
        let mut session = Projection::<u32>::new(&path)
            .bytes(ByteReader::new(), &Options::default())
            .unwrap();
        let mut output = session.push(xml.as_bytes()).unwrap();
        assert_eq!(output.next().unwrap().unwrap(), 7, "{suffix}");
        let mut failed = false;
        for value in output.by_ref() {
            failed |= value.is_err();
        }
        drop(output);
        if failed {
            let original = session.failure().unwrap().to_string();
            assert_eq!(session.push(b"").unwrap_err().to_string(), original);
            assert_eq!(session.finish().unwrap_err().to_string(), original);
        } else {
            assert!(
                session
                    .finish()
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .is_err(),
                "{suffix}"
            );
        }
    }
}

#[test]
fn byte_cancellation_after_last_output_and_before_processing_is_sticky() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    for mode in 0..3 {
        let mut session = Projection::<u32>::new(&path)
            .bytes(ByteReader::new(), &Options::default())
            .unwrap();
        let mut output = session.push(b"<root><take>7</take></root>").unwrap();
        if mode == 1 {
            assert_eq!(output.next().unwrap().unwrap(), 7);
        }
        if mode == 2 {
            mem::forget(output);
        } else {
            drop(output);
        }
        assert_eq!(
            session.failure().unwrap().category(),
            ErrorCategory::Cancelled
        );
        assert_eq!(
            session.push(b"").unwrap_err().category(),
            ErrorCategory::Cancelled
        );
        assert_eq!(
            session.finish().unwrap_err().category(),
            ErrorCategory::Cancelled
        );
    }
}

#[test]
fn byte_parser_document_size_budget_does_not_restart_at_selected_values() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let reader = ByteReader::with_options(&ReaderOptions::default().with_max_document_size(64));
    let mut session = Projection::<u32>::new(&path)
        .bytes(reader, &Options::default())
        .unwrap();
    assert!(session.push(b"<root>").unwrap().next().is_none());
    let mut count = 0;
    loop {
        let mut output = session.push(b"<take>1</take>").unwrap();
        match output.next().unwrap() {
            Ok(value) => {
                assert_eq!(value, 1);
                count += 1;
                assert!(output.next().is_none());
            }
            Err(error) => {
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                break;
            }
        }
        assert!(count < 10);
    }
    assert!(count > 0);
    assert!(session.finish().is_err());
}

#[test]
fn stable_borrows_outlive_events_and_session_but_point_into_input() {
    use exemel::stream::adapters::StringEventReader;
    use std::borrow::Cow;
    let input = String::from("<root><take>stable</take><take>a&amp;b</take></root>");
    let values = {
        let mut values = Vec::new();
        let path = [XmlName::new("root"), XmlName::new("take")];
        let mut session =
            Projection::<Cow<'_, str>>::new(&path).borrowed_events(&Options::default());
        let mut reader = StringEventReader::from_str(&input);
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            values.extend(
                session
                    .push(&event)
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap(),
            );
        }
        session.finish().unwrap();
        values
    };
    assert!(matches!(values[0], Cow::Borrowed("stable")));
    assert!(matches!(&values[1], Cow::Owned(text) if text == "a&b"));
    assert_eq!(values[0].as_ptr(), input[12..].as_ptr());
}

#[test]
fn zero_match_budget_allows_no_matches_but_never_a_first_match() {
    let options =
        Options::default().with_document_limits(Limits::default().with_collection_entries(0));
    assert_eq!(options.document_limits().collection_entries(), 0);
    assert_eq!(options.value_limits(), &Limits::default());
    for (xml, matches) in [
        ("<root><skip/></root>", false),
        ("<root><take>1</take></root>", true),
    ] {
        events(xml.as_bytes()).with_events(|events| {
            let path = [XmlName::new("root"), XmlName::new("take")];
            let mut session = Projection::<u32>::new(&path).events(&options);
            assert_eq!(
                session
                    .push_many(events)
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .is_err(),
                matches
            );
            assert_eq!(session.finish().is_err(), matches);
        });
    }
}

#[test]
fn byte_resource_requests_fail_without_performing_io() {
    let path = [XmlName::new("root")];
    let reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut session = Projection::<String>::new(&path)
        .bytes(reader, &Options::default())
        .unwrap();
    let mut output = session
        .push(b"<!DOCTYPE root SYSTEM 'missing.dtd'><root/>")
        .unwrap();
    let error = output.next().unwrap().unwrap_err();
    assert!(error.to_string().contains("resource requests require"));
    assert!(output.next().is_none());
    drop(output);
    assert_eq!(session.failure().unwrap().to_string(), error.to_string());
    assert!(session.finish().is_err());
}

#[test]
fn byte_finish_reports_truncated_encoding_and_missing_document() {
    let path = [XmlName::new("root"), XmlName::new("take")];
    let mut session = Projection::<u32>::new(&path)
        .bytes(ByteReader::new(), &Options::default())
        .unwrap();
    assert_eq!(
        session
            .push(b"<root><take>1</take></root>")
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap(),
        [1]
    );
    assert!(session.push([0xf0]).unwrap().next().is_none());
    let mut finalization = session.finish().unwrap();
    assert!(finalization.next().unwrap().is_err());
    assert!(finalization.next().is_none());
    assert!(finalization.next().is_none());

    let session = Projection::<u32>::new(&path)
        .bytes(ByteReader::new(), &Options::default())
        .unwrap();
    assert!(
        session
            .finish()
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .is_err()
    );
    let session = Projection::<u32>::new(&path).events(&Options::default());
    assert!(session.finish().is_err());
}

#[test]
fn mismatched_selected_mapping_completion_is_rejected() {
    use exemel::serialization::{Context, ElementState, FromXmlEvents};
    struct Early;
    impl FromXmlEvents for Early {
        fn element_state() -> impl ElementState<Self> {
            PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(Some(Self)))
        }
    }
    struct Late;
    impl FromXmlEvents for Late {
        fn element_state() -> impl ElementState<Self> {
            PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(None))
        }
    }
    events(b"<root/>").with_events(|events| {
        let path = [XmlName::new("root")];
        let mut session = Projection::<Early>::new(&path).events(&Options::default());
        assert!(session.push_many(events).unwrap().next().unwrap().is_err());
        assert!(session.finish().is_err());
        let mut session = Projection::<Late>::new(&path).events(&Options::default());
        assert!(session.push_many(events).unwrap().next().unwrap().is_err());
        assert!(session.finish().is_err());
    });
}

#[test]
fn borrowed_batch_delivers_stable_text_before_an_unavailable_borrow() {
    use exemel::stream::adapters::StringEventReader;
    let input = String::from("<root><take>stable</take><take>a&amp;b</take></root>");
    let mut readers: Vec<_> = (0..10)
        .map(|_| StringEventReader::from_str(&input))
        .collect();
    let events: Vec<_> = readers
        .iter_mut()
        .enumerate()
        .map(|(index, reader)| {
            for _ in 0..index {
                reader.next_event().unwrap().unwrap();
            }
            reader.next_event().unwrap().unwrap()
        })
        .collect();
    let path = [XmlName::new("root"), XmlName::new("take")];
    let mut session = Projection::<&str>::new(&path).borrowed_events(&Options::default());
    let mut output = session.push_many(events).unwrap();
    let text = output.next().unwrap().unwrap();
    assert_eq!(text, "stable");
    assert_eq!(text.as_ptr(), input[12..].as_ptr());
    assert!(output.next().unwrap().is_err());
    assert!(output.next().is_none());
    drop(output);
    assert!(session.finish().is_err());
    assert_eq!(text, "stable");
}

#[test]
fn large_byte_push_constructs_only_the_next_selected_value() {
    use exemel::serialization::{Context, ElementState, FromXmlEvents};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    struct Counted(u32);
    impl FromXmlEvents for Counted {
        fn element_state() -> impl ElementState<Self> {
            STARTED.fetch_add(1, Ordering::Relaxed);
            let mut state = u32::element_state();
            PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
                state
                    .push_event(event, context)
                    .map(|value| value.map(Self))
            })
        }
    }
    let path = [XmlName::new("root"), XmlName::new("take")];
    let xml = format!("<root>{}</root>", "<take>7</take>".repeat(10_000));
    let mut session = Projection::<Counted>::new(&path)
        .bytes(ByteReader::new(), &Options::default())
        .unwrap();
    let mut output = session.push(xml.into_bytes()).unwrap();
    assert_eq!(STARTED.load(Ordering::Relaxed), 0);
    assert_eq!(output.next().unwrap().unwrap().0, 7);
    assert_eq!(STARTED.load(Ordering::Relaxed), 1);
    assert_eq!(output.next().unwrap().unwrap().0, 7);
    assert_eq!(STARTED.load(Ordering::Relaxed), 2);
    drop(output);
    assert_eq!(STARTED.load(Ordering::Relaxed), 2);
    assert_eq!(
        session.finish().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
}

#[test]
fn byte_output_survives_async_backpressure_between_values() {
    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    let delivered = Cell::new(0);
    let work = async {
        let path = [XmlName::new("root"), XmlName::new("take")];
        let mut session = Projection::<u32>::new(&path)
            .bytes(ByteReader::new(), &Options::default())
            .unwrap();
        let mut output = session
            .push(b"<root><take>7</take><take>9</take></root>")
            .unwrap();
        for value in output.by_ref() {
            delivered.set(delivered.get() + value.unwrap());
            let mut pending = true;
            poll_fn(|context| {
                if mem::take(&mut pending) {
                    context.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        drop(output);
        assert!(session.finish().unwrap().next().is_none());
    };
    let mut work = pin!(work);
    let mut context = Context::from_waker(Waker::noop());
    assert!(work.as_mut().poll(&mut context).is_pending());
    assert_eq!(delivered.get(), 7);
    assert!(work.as_mut().poll(&mut context).is_pending());
    assert_eq!(delivered.get(), 16);
    assert!(work.as_mut().poll(&mut context).is_ready());
    assert_eq!(delivered.get(), 16);
}
