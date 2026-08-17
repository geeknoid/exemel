//! Mapping limits on scalar text, depth, collections, and zero budgets.
#![cfg(all(feature = "readwrite-dom", feature = "derive"))]
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use core::num::ParseIntError;
use std::collections::{BTreeMap, BTreeSet};

use exemel::model::XmlName;
use exemel::serialization::{
    AttributeMap, Context, FromXmlElement, FromXmlElementBorrowed, FromXmlElementSeed, Limit,
    Limits, MapSeed, SequenceSeed, ToXmlElement, ToXmlEvents,
};

use crate::support::{Item, Order, assert_limit, assert_limit_with_maximum, decode};
use core::fmt;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::serialization::Error;
use exemel::serialization::EventSource;
use exemel::serialization::Records;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;

#[test]
fn owned_mapping_accepts_an_explicit_hardened_reader_policy() {
    let xml = "<!DOCTYPE v [<!ENTITY x 'allowed'>]><v>&x;</v>";
    assert_eq!(String::from_xml(xml).unwrap(), "allowed");
    let error =
        String::from_xml_with_reader_options(xml, &ReaderOptions::hardened(), Limits::default())
            .unwrap_err();
    assert!(matches!(error, Error::Parse(error) if error.is_dtd_prohibited()));

    let error = String::from_xml_with_reader_options(
        "<v>long</v>",
        &ReaderOptions::hardened(),
        Limits::default().with_scalar_bytes(2),
    )
    .unwrap_err();
    assert_limit(&error, Limit::ScalarBytes);

    let error = String::from_xml_with_reader_options(
        "",
        &ReaderOptions::new().with_recover(true),
        Limits::default(),
    )
    .unwrap_err();
    assert!(
        matches!(error, Error::Parse(error) if error.category() == ErrorCategory::UnsupportedFeature)
    );
}

#[test]
fn all_caller_configured_byte_and_dom_entry_points_require_normalized_xml() {
    use exemel::serialization::{
        Error, FromXmlEvents, FromXmlSeed,
        projection::{Options, Projection},
    };
    use exemel::stream::{ByteReader, ReaderOptions};
    for reader in [
        ReaderOptions::new().with_recover(true),
        ReaderOptions::new().with_namespaces(false),
        ReaderOptions::new().with_entity_references_as_events(true),
    ] {
        let limits = Limits::default();
        let path = [XmlName::new("root")];
        let mut destination = Vec::<u32>::new();
        for error in [
            String::from_xml_with_reader_options("<root/>", &reader, limits).unwrap_err(),
            Projection::<String>::new(&path)
                .bytes(ByteReader::with_options(&reader), &Options::default())
                .err()
                .unwrap(),
            String::from_byte_chunks(
                ByteReader::with_options(&reader),
                [b"<root/>"],
                limits,
                |_| panic!("resource callback must not run"),
            )
            .unwrap_err(),
            SequenceSeed::new(&mut destination)
                .read_byte_chunks(
                    ByteReader::with_options(&reader),
                    [b"<root/>"],
                    limits,
                    |_| panic!("resource callback must not run"),
                )
                .unwrap_err(),
        ] {
            assert!(
                matches!(error.cause(), Error::Parse(error) if error.category() == ErrorCategory::UnsupportedFeature),
                "{error}"
            );
        }
        assert_eq!(destination, [] as [u32; 0]);
    }
}

#[test]
fn public_event_names_stop_at_mapping_count_and_byte_limits() {
    use exemel::model::{EventKind, XmlEvent};
    use exemel::serialization::{BufferedElement, Error, FromXmlEvents, FromXmlEventsBorrowed};
    for (limits, expected) in [
        (Limits::default().with_name_entries(0), Limit::NameEntries),
        (Limits::default().with_name_bytes(3), Limit::NameBytes),
    ] {
        let event = XmlEvent::start_element(XmlName::new("unique_large_name"));
        let mut decoder = BufferedElement::element_decoder_with_limits(limits);
        assert!(decoder.push(&event).is_err());
        assert!(
            matches!(decoder.finish().unwrap_err().cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
        );
        let mut decoder = <&str>::borrowed_element_decoder(limits);
        assert!(decoder.push(&event).is_err());
        assert!(
            matches!(decoder.finish().unwrap_err().cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
        );
        let mut encoder =
            "text".element_encoder_with_limits(XmlName::new("unique_large_name"), limits);
        assert!(
            matches!(encoder.next_event().unwrap_err().cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
        );
        assert!(encoder.next_event().unwrap().is_none());
    }
    let limits = Limits::default().with_name_entries(2);
    let mut decoder = BufferedElement::element_decoder_with_limits(limits);
    let events = [
        XmlEvent::start_element(XmlName::new("unique_root")),
        XmlEvent::start_element(XmlName::new("unique_first")),
        XmlEvent::end_element(XmlName::new("unique_first")),
        XmlEvent::start_element(XmlName::new("unique_second")),
    ];
    for event in &events[..3] {
        decoder.push(event).unwrap();
    }
    assert!(decoder.push(&events[3]).is_err());
    assert!(matches!(
        decoder.finish().unwrap_err().cause(),
        Error::LimitExceeded {
            limit: Limit::NameEntries,
            maximum: 2
        }
    ));

    let mut events = vec![
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(XmlName::new("unique_root")),
    ];
    for name in [
        "unique_first",
        "unique_second",
        "unique_third",
        "unique_fourth",
    ] {
        events.push(XmlEvent::start_element(XmlName::new(name)));
        events.push(XmlEvent::end_element(XmlName::new(name)));
    }
    events.push(XmlEvent::end_element(XmlName::new("unique_root")));
    events.push(XmlEvent::new(EventKind::EndDocument));
    let record_limits = limits.with_name_entries(1);
    let records = Records::<_, BufferedElement>::with_limits(
        crate::support::ManualEvents(events.into()),
        record_limits,
    )
    .collect::<Result<Vec<_>, _>>()
    .unwrap();
    assert_eq!(
        records
            .iter()
            .map(|record| record.name().local)
            .collect::<Vec<_>>(),
        [
            "unique_first",
            "unique_second",
            "unique_third",
            "unique_fourth"
        ]
    );
}

#[test]
fn skipped_projection_names_have_a_cumulative_ceiling() {
    use exemel::model::{EventKind, XmlEvent};
    use exemel::serialization::projection::{Options, Projection};
    let limits = Limits::default().with_name_entries(2);
    let path = [XmlName::new("unique_root"), XmlName::new("selected")];
    let mut session = Projection::<String>::new(&path).events(&Options::with_limits(limits));
    for event in [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(XmlName::new("unique_root")),
        XmlEvent::start_element(XmlName::new("unique_first")),
        XmlEvent::end_element(XmlName::new("unique_first")),
    ] {
        assert!(session.push(&event).unwrap().next().is_none());
    }
    let event = XmlEvent::start_element(XmlName::new("unique_second"));
    let error = session.push(&event).unwrap().next().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn generated_names_have_a_cumulative_ceiling() {
    use exemel::serialization::{Error, EventContext, PublicSource};
    struct Names;
    impl ToXmlEvents for Names {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut step = 0;
            PublicSource::new(move |context: &mut EventContext<'_>| {
                let event = match step {
                    0 => context.start(name, vec![])?,
                    1 => context.start(XmlName::new("unique_first"), vec![])?,
                    2 => context.end(XmlName::new("unique_first"))?,
                    3 => context.start(XmlName::new("unique_second"), vec![])?,
                    _ => return Ok(None),
                };
                step += 1;
                Ok(Some(event))
            })
        }
    }
    let limits = Limits::default().with_name_entries(2);
    let mut encoder = Names.element_encoder_with_limits(XmlName::new("unique_root"), limits);
    for _ in 0..3 {
        assert!(encoder.next_event().unwrap().is_some());
    }
    assert!(matches!(
        encoder.next_event().unwrap_err().cause(),
        Error::LimitExceeded {
            limit: Limit::NameEntries,
            maximum: 2
        }
    ));
}

fn whitespace<T>(xml: &str, expected: &T)
where
    T: FromXmlElement + fmt::Debug + PartialEq,
{
    let exact = Limits::default()
        .with_scalar_bytes(2)
        .with_buffered_bytes(0);
    assert_eq!(&T::from_xml_with_limits(xml, exact).unwrap(), expected);
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let elem = doc.document_element().unwrap();
    let mut context = Context::new(exact);
    context.enter_element().unwrap();
    assert_eq!(
        &T::from_xml_element_with_context(elem, &mut context).unwrap(),
        expected
    );
    assert_eq!(context.depth(), 1);
    let mut context = Context::new(exact.with_scalar_bytes(1));
    context.enter_element().unwrap();
    let error = T::from_xml_element_with_context(elem, &mut context).unwrap_err();
    assert_limit(&error, Limit::ScalarBytes);
    assert_eq!(context.depth(), 1);
}

#[test]
fn owned_wrappers_count_split_whitespace() {
    let empty = "<v> <!--split--><![CDATA[ ]]></v>";
    whitespace(empty, &Vec::<u32>::new());
    whitespace(empty, &BTreeSet::<u32>::new());
    whitespace(empty, &BTreeMap::<u32, u32>::new());
    whitespace(
        "<v><entry> <key>1</key><!--split--><![CDATA[ ]]><value>2</value></entry></v>",
        &BTreeMap::from([(1u32, 2u32)]),
    );
    whitespace(
        "<v><entry key='1'> <value>2</value><!--split--><![CDATA[ ]]></entry></v>",
        &AttributeMap::new(BTreeMap::from([(1u32, 2u32)])),
    );
    whitespace(
        "<v> <some>x</some><!--split--><![CDATA[ ]]></v>",
        &Some(Some(String::from("x"))),
    );
}

#[test]
fn borrowed_wrappers_count_split_whitespace() {
    macro_rules! check {
        ($ty:ty, $xml:literal, $expected:expr) => {{
            let doc = exemel::dom::Document::parse(
                exemel::stream::adapters::StringEventReader::from_str(&($xml)),
            )
            .unwrap();
            let elem = doc.document_element().unwrap();
            let limits = Limits::default()
                .with_scalar_bytes(2)
                .with_buffered_bytes(0);
            let mut context = Context::new(limits);
            context.enter_element().unwrap();
            assert_eq!(
                <$ty>::from_xml_element_borrowed_with_context(elem, &mut context).unwrap(),
                $expected
            );
            assert_eq!(context.depth(), 1);
            let mut context = Context::new(limits.with_scalar_bytes(1));
            context.enter_element().unwrap();
            let error =
                <$ty>::from_xml_element_borrowed_with_context(elem, &mut context).unwrap_err();
            assert_limit(&error, Limit::ScalarBytes);
            assert_eq!(context.depth(), 1);
        }};
    }
    check!(
        Vec<&str>,
        "<v> <!--split--><![CDATA[ ]]></v>",
        Vec::<&str>::new()
    );
    check!(
        Option<Option<&str>>,
        "<v> <some>x</some><!--split--><![CDATA[ ]]></v>",
        Some(Some("x"))
    );
}

#[test]
fn late_whitespace_failure_keeps_completed_seed_insertions() {
    let limits = Limits::default()
        .with_scalar_bytes(1)
        .with_buffered_bytes(0);
    let mut context = Context::new(limits);
    context.enter_element().unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        "<v><item>1</item> <!--split--><![CDATA[ ]]></v>",
    ))
    .unwrap();
    let mut values = vec![9u32];
    let error = SequenceSeed::new(&mut values)
        .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
        .unwrap_err();
    assert_limit(&error, Limit::ScalarBytes);
    assert_eq!(values, [9, 1]);
    assert_eq!(context.depth(), 1);

    let doc = Document::parse(StringEventReader::from_str(
        "<m><entry><key>1</key><value>2</value></entry> <!--split--><![CDATA[ ]]></m>",
    ))
    .unwrap();
    let mut values = BTreeMap::from([(9u32, 8u32)]);
    let error = MapSeed::new(&mut values)
        .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
        .unwrap_err();
    assert_limit(&error, Limit::ScalarBytes);
    assert_eq!(values, BTreeMap::from([(9, 8), (1, 2)]));
    assert_eq!(context.depth(), 1);

    let doc = Document::parse(StringEventReader::from_str(
        "<m><entry><key>3</key> <value>4</value><!--split--><![CDATA[ ]]></entry></m>",
    ))
    .unwrap();
    let error = MapSeed::new(&mut values)
        .read_xml_element_with_context(doc.document_element().unwrap(), &mut context)
        .unwrap_err();
    assert_limit(&error, Limit::ScalarBytes);
    assert_eq!(values, BTreeMap::from([(9, 8), (1, 2)]));
    assert_eq!(context.depth(), 1);
}

#[derive(Debug, PartialEq, FromXmlElement)]
struct Required {
    value: u32,
}

#[derive(Debug, PartialEq, FromXmlElement)]
struct Optional {
    value: Option<u32>,
}

#[derive(Debug, PartialEq, FromXmlElement)]
struct Repeated {
    value: Vec<u32>,
}

fn parse_number(text: &str) -> Result<u32, ParseIntError> {
    text.parse()
}

#[derive(Debug, PartialEq, FromXmlElement)]
struct Hooked {
    #[xml(read_with = "parse_number")]
    value: u32,
}

fn descendants<T>(xml: &str, expected: &T, depth: usize)
where
    T: FromXmlElement + fmt::Debug + PartialEq,
{
    let exact = Limits::default().with_depth(depth).with_buffered_bytes(0);
    assert_eq!(&T::from_xml_with_limits(xml, exact).unwrap(), expected);
    assert_limit(
        &T::from_xml_with_limits(xml, exact.with_depth(depth - 1)).unwrap_err(),
        Limit::Depth,
    );
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let elem = doc.document_element().unwrap();
    let mut context = Context::new(exact.with_depth(depth + 1));
    context.enter_element().unwrap();
    assert_eq!(
        &T::from_xml_element_with_context(elem, &mut context).unwrap(),
        expected
    );
    assert_eq!(context.depth(), 1);
    let mut context = Context::new(exact);
    context.enter_element().unwrap();
    assert_limit(
        &T::from_xml_element_with_context(elem, &mut context).unwrap_err(),
        Limit::Depth,
    );
    assert_eq!(context.depth(), 1);
}

#[test]
fn default_limits_match_their_documentation() {
    let limits = Limits::default();
    assert_eq!(limits.depth(), 256);
    assert_eq!(limits.scalar_bytes(), 1024 * 1024);
    assert_eq!(limits.collection_entries(), 1_000_000);
    assert_eq!(limits.binary_bytes(), 16 * 1024 * 1024);
    assert_eq!(limits.buffered_bytes(), 1024 * 1024);

    let nested = |levels: usize| {
        let inner = levels - 2;
        format!(
            "<root><value>{}7{}</value></root>",
            "<a>".repeat(inner),
            "</a>".repeat(inner)
        )
    };
    assert_eq!(
        Required::from_xml(nested(256)).unwrap(),
        Required { value: 7 }
    );
    assert_limit(&Required::from_xml(nested(257)).unwrap_err(), Limit::Depth);
}

#[test]
fn derived_scalar_fields_bound_descendant_depth() {
    let xml = "<root><value><nested>7</nested></value></root>";
    descendants(xml, &Required { value: 7 }, 3);
    descendants(xml, &Optional { value: Some(7) }, 3);
    descendants(xml, &Repeated { value: vec![7] }, 3);
    descendants(xml, &Hooked { value: 7 }, 3);
    descendants(
        "<root><value>1<a><b>2</b></a>3<c>4</c></value></root>",
        &Required { value: 1234 },
        4,
    );
    descendants(
        "<root><value>7<a><b/></a></value><value><c>8</c></value></root>",
        &Repeated { value: vec![7, 8] },
        4,
    );
}

#[derive(Debug, FromXmlElementBorrowed)]
struct BorrowedRequired<'a> {
    #[xml(borrow)]
    value: &'a str,
}

#[derive(Debug, FromXmlElementBorrowed)]
struct BorrowedOptional<'a> {
    #[xml(borrow)]
    value: Option<&'a str>,
}

#[derive(Debug, FromXmlElementBorrowed)]
struct BorrowedRepeated<'a> {
    #[xml(borrow)]
    value: Vec<&'a str>,
}

#[derive(Debug, FromXmlElementBorrowed)]
struct BorrowedHooked<'a> {
    #[xml(borrow)]
    label: &'a str,
    #[xml(read_with = "parse_number")]
    value: u32,
}

#[test]
fn borrowed_derived_scalars_keep_depth_and_leaf_contracts() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root><label>x</label><value>7</value></root>",
    ))
    .unwrap();
    let elem = doc.document_element().unwrap();
    let limits = Limits::default().with_depth(2).with_buffered_bytes(0);
    macro_rules! check {
        ($ty:ty) => {{
            let mut context = Context::new(limits);
            let value = <$ty>::from_xml_element_borrowed_with_context(elem, &mut context).unwrap();
            assert_eq!(context.depth(), 0);
            let mut context = Context::new(limits.with_depth(1));
            let error =
                <$ty>::from_xml_element_borrowed_with_context(elem, &mut context).unwrap_err();
            assert_limit(&error, Limit::Depth);
            assert_eq!(context.depth(), 0);

            let nested = exemel::dom::Document::parse(
                exemel::stream::adapters::StringEventReader::from_str(
                    "<root><label>x</label><value><nested>7</nested></value></root>",
                ),
            )
            .unwrap();
            let mut context = Context::new(limits);
            <$ty>::from_xml_element_borrowed_with_context(
                nested.document_element().unwrap(),
                &mut context,
            )
            .unwrap_err();
            assert_eq!(context.depth(), 0);
            value
        }};
    }
    assert_eq!(check!(BorrowedRequired<'_>).value, "7");
    assert_eq!(check!(BorrowedOptional<'_>).value, Some("7"));
    assert_eq!(check!(BorrowedRepeated<'_>).value, ["7"]);
    let value = check!(BorrowedHooked<'_>);
    assert_eq!(value.label, "x");
    assert_eq!(value.value, 7);
}

#[test]
fn scalar_limits_count_utf8_bytes_and_split_text() {
    let limits = Limits::default().with_scalar_bytes(4);
    let xml = "<value>a<![CDATA[bc]]>d</value>";
    assert_eq!(String::from_xml_with_limits(xml, limits).unwrap(), "abcd");
    assert_eq!(decode::<String>(xml, &limits).unwrap(), "abcd");
    assert_eq!(
        "abcd"
            .to_xml_element_string_with_limits(XmlName::new("v"), limits)
            .unwrap(),
        "<v>abcd</v>"
    );
    for error in [
        String::from_xml_with_limits("<v>abcde</v>", limits).unwrap_err(),
        decode::<String>("<v>a<![CDATA[bcd]]>e</v>", &limits).unwrap_err(),
        "abcde"
            .to_xml_element_string_with_limits(XmlName::new("v"), limits)
            .unwrap_err(),
        "abcde"
            .to_xml_document_with_limits(XmlName::new("v"), limits)
            .unwrap_err(),
        String::from_xml_with_limits("<v>&#x1f600;x</v>", limits).unwrap_err(),
    ] {
        assert_limit_with_maximum(&error, Limit::ScalarBytes, 4);
    }
    let mut encoder = "abcde".encoder_with_limits(XmlName::new("v"), limits);
    assert!(encoder.next_event().unwrap().is_some());
    assert!(encoder.next_event().unwrap().is_some());
    assert_limit_with_maximum(&encoder.next_event().unwrap_err(), Limit::ScalarBytes, 4);
    assert!(encoder.next_event().unwrap().is_none());
}

#[test]
fn nested_depth_and_collection_budgets_are_shared() {
    let value = Order {
        items: vec![Item { quantity: 1 }, Item { quantity: 2 }],
    };
    let xml = value.to_xml_element_string(XmlName::new("order")).unwrap();
    let limits = Limits::default().with_depth(3).with_collection_entries(2);
    assert_eq!(Order::from_xml_with_limits(&xml, limits).unwrap(), value);
    assert_eq!(decode::<Order>(&xml, &limits).unwrap(), value);
    for (limits, kind, maximum) in [
        (Limits::default().with_depth(2), Limit::Depth, 2),
        (
            Limits::default().with_collection_entries(1),
            Limit::CollectionEntries,
            1,
        ),
    ] {
        for error in [
            Order::from_xml_with_limits(&xml, limits).unwrap_err(),
            decode::<Order>(&xml, &limits).unwrap_err(),
            value
                .to_xml_element_string_with_limits(XmlName::new("order"), limits)
                .unwrap_err(),
            value
                .to_xml_document_with_limits(XmlName::new("order"), limits)
                .unwrap_err(),
        ] {
            assert_limit_with_maximum(&error, kind, maximum);
        }
        let mut encoder = value.encoder_with_limits(XmlName::new("order"), limits);
        loop {
            match encoder.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("missing limit error"),
                Err(error) => {
                    assert_limit_with_maximum(&error, kind, maximum);
                    break;
                }
            }
        }
        assert!(encoder.next_event().unwrap().is_none());
    }
}

#[test]
fn zero_budgets_forbid_resources_without_truncating_empty_values() {
    let limits = Limits::default()
        .with_scalar_bytes(0)
        .with_collection_entries(0);
    assert_eq!(String::from_xml_with_limits("<v/>", limits).unwrap(), "");
    assert_eq!(decode::<String>("<v/>", &limits).unwrap(), "");
    <()>::from_xml_with_limits("<v/>", limits).unwrap();
    assert_eq!(
        Order::from_xml_with_limits("<order/>", limits)
            .unwrap()
            .items,
        []
    );
    let limits = Limits::default().with_depth(0);
    for error in [
        String::from_xml_with_limits("<v/>", limits).unwrap_err(),
        decode::<String>("<v/>", &limits).unwrap_err(),
        ().to_xml_element_string_with_limits(XmlName::new("v"), limits)
            .unwrap_err(),
    ] {
        assert_limit_with_maximum(&error, Limit::Depth, 0);
    }
}

#[test]
fn limit_labels_getters_checks_and_interning_enforcements_cover_all_variants() {
    use exemel::model::XmlEvent;
    use exemel::serialization::{ElementState, FromXmlEvents};

    assert_eq!(Limit::VariantTrials.to_string(), "variant trials");
    assert_eq!(Limit::ReplayEvents.to_string(), "replay events");

    let limits = Limits::default()
        .with_variant_trials(3)
        .with_replay_events(5)
        .with_name_entries(7)
        .with_name_bytes(11);
    assert_eq!(limits.name_entries(), 7);
    assert_eq!(limits.name_bytes(), 11);

    for (limit, maximum) in [
        (Limit::VariantTrials, 3),
        (Limit::ReplayEvents, 5),
        (Limit::NameEntries, 7),
        (Limit::NameBytes, 11),
    ] {
        limits
            .check(limit, maximum)
            .expect("at-limit value succeeds");
        let error = limits
            .check(limit, maximum + 1)
            .expect_err("above-limit value fails");
        assert_limit_with_maximum(&error, limit, maximum);
    }

    for (name_limits, expected, maximum) in [
        (
            Limits::default().with_name_entries(0),
            Limit::NameEntries,
            0,
        ),
        (Limits::default().with_name_bytes(3), Limit::NameBytes, 3),
    ] {
        let mut state = String::element_state();
        let mut context = Context::new(name_limits);
        let event = XmlEvent::start_element(XmlName::new("unique_oversized_name"));
        let error = state
            .push_event(&event, &mut context)
            .expect_err("foreign event exceeding name limits must fail");
        assert_limit_with_maximum(&error, expected, maximum);
    }

    let prefixed = XmlName {
        local: "alpha_local",
        prefix: Some("beta_prefix"),
        namespace: Some("urn:example"),
    };
    let mut encoder =
        1_u32.element_encoder_with_limits(prefixed, Limits::default().with_name_entries(1));
    let error = encoder
        .next_event()
        .expect_err("prefix interning must fail when name_entries is 1");
    assert_limit_with_maximum(&error, Limit::NameEntries, 1);

    let mut encoder =
        1_u32.element_encoder_with_limits(prefixed, Limits::default().with_name_entries(2));
    let error = encoder
        .next_event()
        .expect_err("namespace interning must fail when name_entries is 2");
    assert_limit_with_maximum(&error, Limit::NameEntries, 2);
}
