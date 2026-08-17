#![expect(clippy::unwrap_used, reason = "regression assertions")]

use core::fmt;
use std::collections::BTreeMap;

use core::convert::Infallible;
use core::error;
use core::ops;
#[cfg(feature = "std")]
use core::ptr;
use exemel::Position;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::Context;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::ToXmlElement;
use exemel::serialization::{
    AttributeMap, Binary, Error, FromXmlEvents, Hex, Limit, Limits, ToXmlEvents,
};
use exemel::stream::adapters::EventReader;
use std::borrow::Cow;
#[cfg(feature = "std")]
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ffi::CString;
#[cfg(feature = "std")]
use std::ffi::OsString;
#[cfg(feature = "std")]
use std::path::PathBuf;

#[test]
fn dec10_late_exhausted_ranges_cannot_be_encoded_as_live_singletons() {
    for endpoint in [0_u16, 7, u16::MAX] {
        let mut range = endpoint..=endpoint;
        let live = range
            .to_xml_string(XmlName::new("range"))
            .expect("a live singleton can be represented by its endpoints");
        assert_eq!(
            ops::RangeInclusive::<u16>::from_xml_str(&live).expect("the live endpoints round trip"),
            range,
        );
        assert_eq!(range.by_ref().last(), Some(endpoint));
        assert!(range.is_empty());
        assert_eq!(range.start(), range.end());
        let error = range
            .to_xml_string(XmlName::new("range"))
            .expect_err("exhaustion must not disappear during event encoding");
        assert_eq!(
            error.to_string(),
            "exhausted inclusive ranges cannot be represented by endpoints",
        );
        #[cfg(feature = "readwrite-dom")]
        {
            let mut out = String::from("prefix");
            let mut context = Context::new(Limits::default());
            let error = ToXmlElement::write_xml_element_with_context(
                &range,
                XmlName::new("range"),
                &mut out,
                &mut context,
            )
            .expect_err("DOM encoding must reject exhaustion before writing endpoints");
            assert_eq!(
                error.to_string(),
                "exhausted inclusive ranges cannot be represented by endpoints"
            );
            assert_eq!(out, "prefix");
            assert_eq!(context.depth(), 0);
        }
    }
}

struct CampaignReader {
    events: VecDeque<exemel::Result<XmlEvent<'static, 'static>>>,
    reads: usize,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_buffer_dom_reports_inconsistent_external_names_without_panicking() {
    use exemel::dom::Navigator as _;
    use exemel::serialization::{BufferedElement, Context, FromXmlElement};

    let source = super::support::external_tree::with_mismatched_closing_parent();
    let mut context = Context::new(Limits::default());
    let error = BufferedElement::from_xml_element_with_context(
        source
            .root()
            .child_elements()
            .next()
            .expect("external root"),
        &mut context,
    )
    .expect_err("the child's reported parent closes a different element");
    assert!(
        matches!(error, Error::Parse(ref error) if error.context() == Some("mismatched end element")),
        "{error:?}"
    );
    assert_eq!(context.depth(), 0);
}

#[test]
fn campaign_chunk_output_propagates_writer_configuration_errors_without_panicking() {
    use exemel::serialization::{StreamWriteError, WriteOptions};
    use exemel::stream::WriterOptions;

    let memory = bytesbuf::mem::GlobalPool::new();
    let options = WriteOptions::new().with_writer_options(
        WriterOptions::new().with_indent(Some(String::from("not whitespace"))),
    );
    let mut calls = 0;
    let error = 7_u32
        .to_chunks_with_options(XmlName::new("v"), &options, &memory, |_| {
            calls += 1;
            Ok::<(), Infallible>(())
        })
        .expect_err("writer rejects invalid indentation");
    assert!(matches!(
        error,
        StreamWriteError::Encode(Error::Parse(ref error))
            if error.context() == Some("indentation must contain only XML whitespace")
    ));
    assert_eq!(calls, 0);
}

impl CampaignReader {
    fn new(parser_error: bool) -> Self {
        let mut events = VecDeque::from([
            Ok(XmlEvent::new(EventKind::StartDocument {
                declaration: None,
            })),
            Ok(XmlEvent::start_element(XmlName::new("v"))),
            Ok(XmlEvent::start_element(XmlName::new("wrong"))),
            Ok(XmlEvent::end_element(XmlName::new("wrong"))),
            Ok(XmlEvent::end_element(XmlName::new("v"))),
            Ok(XmlEvent::new(EventKind::EndDocument)),
        ]);
        if parser_error {
            events.push_front(Err(exemel::Error::invalid_state(Position::START)
                .with_context("campaign parser sentinel")));
        }
        Self { events, reads: 0 }
    }
}

impl EventReader<'static> for CampaignReader {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.reads += 1;
        self.events.pop_front()
    }
}

#[test]
fn campaign_owned_borrowed_and_seed_readers_stop_at_the_first_mapping_or_parser_error() {
    use exemel::serialization::{FromXmlEventsBorrowed, FromXmlSeed, SequenceSeed};
    for parser_error in [false, true] {
        let expected_reads = if parser_error { 1 } else { 3 };
        let mut reader = CampaignReader::new(parser_error);
        let error = String::from_events_with_limits(&mut reader, Limits::default()).unwrap_err();
        assert_eq!(reader.reads, expected_reads);
        if parser_error {
            assert!(error.to_string().contains("campaign parser sentinel"));
        }
        let mut reader = CampaignReader::new(parser_error);
        let error = Cow::<str>::from_events_borrowed_with_limits(&mut reader, Limits::default())
            .unwrap_err();
        assert_eq!(reader.reads, expected_reads);
        if parser_error {
            assert!(error.to_string().contains("campaign parser sentinel"));
        }
        let mut reader = CampaignReader::new(parser_error);
        let mut destination = Vec::<String>::new();
        let error = SequenceSeed::new(&mut destination)
            .read_events(&mut reader, Limits::default())
            .unwrap_err();
        assert_eq!(reader.reads, expected_reads);
        if parser_error {
            assert!(error.to_string().contains("campaign parser sentinel"));
        }
    }
    let mut reader = CampaignReader::new(true);
    assert!(
        String::read_element(&mut reader)
            .unwrap_err()
            .to_string()
            .contains("campaign parser sentinel")
    );
    assert_eq!(reader.reads, 1);
}

#[test]
fn campaign_public_event_decoders_retain_name_identity_between_separate_pushes() {
    use exemel::model::{EventKind, XmlEvent};
    use exemel::serialization::FromXmlEventsBorrowed;
    let mut owned = String::decoder();
    let mut borrowed = Cow::<str>::borrowed_decoder(Limits::default());
    for event in [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(XmlName::new("root")),
    ] {
        owned.push(&event).unwrap();
        borrowed.push(&event).unwrap();
    }
    let wrong = XmlEvent::end_element(XmlName::new("wrong"));
    owned.push(&wrong).unwrap_err();
    borrowed.push(&wrong).unwrap_err();
    owned.finish().unwrap_err();
    borrowed.finish().unwrap_err();
}

#[test]
fn campaign_exact_document_size_boundary_keeps_the_complete_utf8_loading_route() {
    use exemel::serialization::{Context, ElementState, PublicState, ReadOptions};
    use exemel::stream::{ByteReader, ReaderOptions, ResourceRequest, adapters::EventReader};
    #[derive(Debug, PartialEq)]
    struct Route(bool);
    impl FromXmlEvents for Route {
        fn element_state() -> impl ElementState<Self> {
            PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(None::<Self>))
        }
        fn from_events_with_limits<'a>(
            _: &mut (impl EventReader<'a> + ?Sized),
            _: Limits,
        ) -> Result<Self, Error> {
            Ok(Self(true))
        }
        fn from_byte_chunks(
            _: ByteReader,
            _: impl IntoIterator<Item = impl AsRef<[u8]>>,
            _: Limits,
            _: impl FnMut(ResourceRequest<'_>) -> exemel::Result<()>,
        ) -> Result<Self, Error> {
            Ok(Self(false))
        }
    }
    let input = b"<v/>";
    let options = ReadOptions::new()
        .with_reader_options(ReaderOptions::default().with_max_document_size(input.len()));
    assert_eq!(
        Route::from_bytes_with_options(input, &options).unwrap(),
        Route(true)
    );
}

#[test]
fn formatting_errors_propagate_at_every_output_boundary() {
    struct BoundedWriter(usize);
    impl fmt::Write for BoundedWriter {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if s.len() > self.0 {
                return Err(fmt::Error);
            }
            self.0 -= s.len();
            Ok(())
        }
    }
    for error in [
        Error::MissingField("key".into()),
        Error::MissingField("'\"\\".into()),
        Error::NoMatchingVariant(vec![Error::mapping("first"), Error::mapping("second")]),
        Error::mapping("bad")
            .at_field("inner")
            .at_index(2)
            .at_field("outer"),
    ] {
        let length = error.to_string().len();
        for budget in 0..length {
            assert!(fmt::write(&mut BoundedWriter(budget), format_args!("{error}")).is_err());
        }
        fmt::write(&mut BoundedWriter(length), format_args!("{error}"))
            .expect("exact formatting budget");
    }
}

#[test]
fn campaign_platform_bytes_use_base64_not_hexadecimal_output_limits() {
    use exemel::serialization::PlatformBytes;
    let value = PlatformBytes(CString::new("abc").unwrap());
    let limits = Limits::default().with_scalar_bytes(4);
    let mut encoder = value.encoder_with_limits(XmlName::new("v"), limits);
    let mut count = 0;
    while encoder
        .next_event()
        .expect("three bytes encode in four base64 characters")
        .is_some()
    {
        count += 1;
    }
    assert_eq!(count, 5);
    crate::support::output_error(&value, &Limits::default().with_scalar_bytes(3));
}

#[test]
fn campaign_output_option_rejections_keep_specific_diagnostics() {
    use exemel::serialization::WriteOptions;
    use exemel::stream::{OutputEncoding, WriterOptions};
    for (writer, expected) in [
        (
            WriterOptions::new().with_fragments(true),
            "document output does not accept fragment mode",
        ),
        (
            WriterOptions::new().with_encoding(OutputEncoding::Utf16Le),
            "string output requires UTF-8 encoding",
        ),
    ] {
        assert_eq!(
            ().to_xml_string_with_options(
                XmlName::new("v"),
                &WriteOptions::new().with_writer_options(writer)
            )
            .unwrap_err()
            .to_string(),
            expected
        );
    }
}

#[test]
fn campaign_owned_names_compare_both_parts_of_expanded_names_but_not_prefixes() {
    use exemel::serialization::OwnedName;
    let name = |local, namespace, prefix| {
        OwnedName::new(XmlName {
            local,
            namespace,
            prefix,
        })
    };
    let value = name("id", Some("urn:a"), Some("a"));
    assert_eq!(value, name("id", Some("urn:a"), Some("b")));
    assert_ne!(value, name("other", Some("urn:a"), Some("a")));
    assert_ne!(value, name("id", Some("urn:b"), Some("a")));
    assert_ne!(value, name("id", None, None));
}

#[test]
fn campaign_projection_reports_abandoned_finished_and_incomplete_operations_exactly() {
    use exemel::serialization::projection::{Options, Projection};
    let path = [XmlName::new("v")];
    assert_eq!(
        Projection::<String>::new(&path)
            .events(&Options::default())
            .finish()
            .unwrap_err()
            .to_string(),
        "incomplete XML event stream"
    );
    let events = crate::owned_events::OwnedEvents::parse("<v>text</v>");
    events.with_events(|events| {
        let mut session = Projection::<String>::new(&path).events(&Options::default());
        let mut values = session.push_many(events.iter()).unwrap();
        assert_eq!(values.next().unwrap().unwrap(), "text");
        assert!(values.next().is_none());
        drop(values);
        assert_eq!(
            session
                .push_many(events.iter().take(0))
                .unwrap_err()
                .to_string(),
            "projection already finished"
        );
    });
    let mut session = Projection::<String>::new(&path).events(&Options::default());
    let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    drop(session.push(&start).unwrap());
    assert!(
        session
            .failure()
            .unwrap()
            .to_string()
            .contains("projection operation was abandoned")
    );
}

#[test]
fn campaign_duplicate_variant_errors_name_the_second_variant_and_retain_the_first() {
    use exemel::serialization::VariantSlot;
    let mut slot = VariantSlot::new();
    slot.insert("first", 7).unwrap();
    assert_eq!(
        slot.insert("second", 9).unwrap_err().to_string(),
        "second: expected exactly one variant child"
    );
    assert_eq!(slot.finish().unwrap(), 7);
}

#[test]
fn campaign_late_decoder_failure_revokes_previously_complete_status() {
    let input = crate::owned_events::OwnedEvents::parse("<v>text</v>");
    input.with_events(|events| {
        let mut decoder = String::decoder();
        for event in events {
            decoder.push(event).unwrap();
        }
        assert!(decoder.is_complete());
        decoder.fail(Error::mapping("late failure"));
        assert!(!decoder.is_complete());
        assert_eq!(decoder.finish().unwrap_err().to_string(), "late failure");
    });
}

#[test]
fn campaign_default_namespace_changes_are_not_confused_with_prefixed_bindings() {
    use exemel::serialization::BufferedElement;
    let value =
        BufferedElement::from_xml_str("<r xmlns='urn:d' xmlns:p='urn:p'><a xmlns='urn:p'/></r>")
            .unwrap();
    let xml = value
        .to_xml_string(XmlName {
            local: "r",
            namespace: Some("urn:d"),
            prefix: None,
        })
        .unwrap();
    let replay = BufferedElement::from_xml_str(&xml).unwrap();
    let names = replay
        .events()
        .filter_map(|event| match event.kind() {
            EventKind::StartElement { name, .. } => {
                Some((name.local.to_owned(), name.namespace.map(str::to_owned)))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            ("r".into(), Some("urn:d".into())),
            ("a".into(), Some("urn:p".into()))
        ]
    );
}

#[test]
fn dec10_owned_names_order_and_hash_both_expanded_name_components() {
    use core::hash::{Hash, Hasher};
    use exemel::serialization::OwnedName;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct RecordingHasher(Vec<u8>);
    impl Hasher for RecordingHasher {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }
    fn name(local: &str, namespace: Option<&str>) -> OwnedName {
        OwnedName::new(XmlName {
            local,
            namespace,
            prefix: None,
        })
    }
    let base = name("a", Some("urn:a"));
    let other_local = name("b", Some("urn:a"));
    let other_namespace = name("a", Some("urn:b"));
    assert!(base < other_local);
    assert!(base < other_namespace);
    let mut keys = BTreeMap::new();
    keys.insert(base.clone(), 1);
    keys.insert(other_local.clone(), 2);
    keys.insert(other_namespace.clone(), 3);
    assert_eq!(keys.len(), 3);
    let hash = |value: &OwnedName| {
        let mut recorder = RecordingHasher::default();
        value.hash(&mut recorder);
        recorder.0
    };
    assert_ne!(hash(&base), hash(&other_local));
    assert_ne!(hash(&base), hash(&other_namespace));
}

#[test]
fn dec10_sequence_equality_compares_values_not_only_wrappers() {
    use exemel::serialization::Sequence;
    assert_ne!(Sequence::new(vec![1_u8, 2]), Sequence::new(vec![1_u8, 3]));
    assert_ne!(Sequence::new(vec![1_u8]), Sequence::new(vec![1_u8, 2]));
}

#[test]
fn dec10_inclusive_range_exhaustion_includes_equal_endpoints() {
    let mut range = u8::MAX..=u8::MAX;
    assert_eq!(range.by_ref().last(), Some(u8::MAX));
    assert!(range.is_empty());
    assert_eq!(range.start(), range.end());
    let error = range
        .to_xml_string(XmlName::new("v"))
        .expect_err("an exhausted singleton must not round trip as a live singleton");
    assert_eq!(
        error.to_string(),
        "exhausted inclusive ranges cannot be represented by endpoints"
    );
}

#[cfg(feature = "std")]
#[test]
fn cloned_parse_error_retains_its_original_backtrace() {
    use exemel::serialization::ParseValueError;

    let original = ParseValueError::invalid_integer();
    let cloned = original.clone();
    assert!(ptr::eq(original.backtrace(), cloned.backtrace()));
    assert!(cloned.is_invalid_integer());
}

#[test]
fn public_closure_adapters_implement_debug_for_capturing_closures() {
    use exemel::model::XmlEvent;
    use exemel::serialization::{
        Context, EventContext, PublicBorrowedState, PublicSource, PublicState,
    };

    struct NonDebugSecret(&'static str);

    let secret = NonDebugSecret("top-secret-token");
    let source = PublicSource::new(move |_ctx: &mut EventContext<'_>| {
        let _ = secret.0;
        Ok(None)
    });
    let source_debug = format!("{source:?}");
    assert!(source_debug.contains("PublicSource"), "{source_debug}");
    assert!(!source_debug.contains("top-secret-token"), "{source_debug}");

    let secret = NonDebugSecret("top-secret-token");
    let state = PublicState::new(move |_event: &XmlEvent<'_, '_>, _ctx: &mut Context| {
        let _ = secret.0;
        Ok(Some(()))
    });
    let state_debug = format!("{state:?}");
    assert!(state_debug.contains("PublicState"), "{state_debug}");
    assert!(!state_debug.contains("top-secret-token"), "{state_debug}");

    let secret = NonDebugSecret("top-secret-token");
    let borrowed =
        PublicBorrowedState::new(move |_event: &XmlEvent<'_, '_>, _ctx: &mut Context| {
            let _ = secret.0;
            Ok(Some(()))
        });
    let borrowed_debug = format!("{borrowed:?}");
    assert!(
        borrowed_debug.contains("PublicBorrowedState"),
        "{borrowed_debug}"
    );
    assert!(
        !borrowed_debug.contains("top-secret-token"),
        "{borrowed_debug}"
    );
}

#[test]
fn campaign_error_paths_keep_the_sources_of_transparently_wrapped_custom_failures() {
    use core::error::Error as _;
    #[derive(Debug)]
    struct Outer;
    impl fmt::Display for Outer {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("outer")
        }
    }
    impl error::Error for Outer {
        fn source(&self) -> Option<&(dyn error::Error + 'static)> {
            static INNER: fmt::Error = fmt::Error;
            Some(&INNER)
        }
    }
    let error = Error::custom(Outer).at_field("field");
    assert!(
        error
            .source()
            .expect("transparent custom source")
            .is::<fmt::Error>()
    );
}

#[cfg(feature = "std")]
#[test]
fn campaign_duplicate_map_keys_keep_the_duplicate_key_diagnostic() {
    let xml = "<v><entry><key>a</key><value>1</value></entry><entry><key>a</key><value>2</value></entry></v>";
    for error in [
        BTreeMap::<String, u8>::from_xml_str(xml).unwrap_err(),
        HashMap::<String, u8>::from_xml_str(xml).unwrap_err(),
    ] {
        assert_eq!(error.to_string(), "[1].key: duplicate map key");
    }
}

#[cfg(feature = "std")]
#[test]
fn campaign_platform_text_adapters_propagate_scalar_formatter_limits() {
    let limits = Limits::default().with_scalar_bytes(0);
    for error in [
        crate::support::output_error(&OsString::from("value"), &limits),
        crate::support::output_error(&PathBuf::from("value"), &limits),
    ] {
        assert!(matches!(
            error.cause(),
            Error::LimitExceeded {
                limit: Limit::ScalarBytes,
                maximum: 0
            }
        ));
    }
}

#[test]
fn campaign_chunk_decoding_stops_before_requesting_a_chunk_after_parser_or_resource_failure() {
    use exemel::stream::{ByteReader, ReaderOptions};
    use std::cell::Cell;
    for (first, resources) in [
        (b"<v></wrong>".as_slice(), false),
        (b"<!DOCTYPE v SYSTEM 'external.dtd'><v/>".as_slice(), true),
    ] {
        let consumed = Cell::new(0);
        let chunks = [first, b"unreachable"]
            .into_iter()
            .inspect(|_| consumed.set(consumed.get() + 1));
        let reader = if resources {
            ByteReader::with_resource_requests(&ReaderOptions::default())
        } else {
            ByteReader::new()
        };
        String::from_byte_chunks(reader, chunks, Limits::default(), |_| {
            Err(exemel::Error::invalid_state(Position::START)
                .with_context("resource callback sentinel"))
        })
        .unwrap_err();
        assert_eq!(consumed.get(), 1);
    }
}

#[test]
fn campaign_preexisting_reader_errors_propagate_from_chunk_push_and_projection_finish() {
    use exemel::serialization::projection::{Options, Projection};
    use exemel::stream::ByteReader;
    fn failed_reader() -> (ByteReader, String) {
        let mut reader = ByteReader::new();
        let error = {
            let mut input = reader.push(b"<v></wrong>").unwrap();
            loop {
                match input
                    .next_item()
                    .expect("fixture must reach a parser failure")
                {
                    Ok(_) => {}
                    Err(error) => break error,
                }
            }
        };
        (reader, error.to_string())
    }
    let (reader, expected) = failed_reader();
    assert_eq!(
        String::from_byte_chunks(reader, [b"<v/>"], Limits::default(), |_| Ok(()))
            .unwrap_err()
            .to_string(),
        expected
    );
    let (reader, expected) = failed_reader();
    let path = [XmlName::new("v")];
    assert_eq!(
        Projection::<String>::new(&path)
            .bytes(reader, &Options::default())
            .unwrap()
            .finish()
            .unwrap_err()
            .to_string(),
        expected
    );
}

#[test]
fn campaign_records_keep_failed_iteration_diagnostics_and_reject_mismatched_public_events() {
    use exemel::model::{EventKind, XmlEvent};
    use exemel::serialization::Records;
    use exemel::stream::adapters::StringEventReader;
    let mut records =
        Records::<_, u8>::new(StringEventReader::from_str("<rows><row>bad</row></rows>"));
    records.next().unwrap().unwrap_err();
    assert_eq!(
        records.finish().unwrap_err().to_string(),
        "record iteration previously failed"
    );
    let reader = crate::support::ManualEvents(
        [
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("rows")),
            XmlEvent::end_element(XmlName::new("wrong")),
        ]
        .into(),
    );
    Records::<_, String>::new(reader)
        .next()
        .unwrap()
        .unwrap_err();
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_escaped_scalar_count_accumulates_across_formatter_writes_without_escaping_text_quotes()
{
    use exemel::serialization::Context;
    struct Pieces;
    impl fmt::Display for Pieces {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("ab")?;
            f.write_str("\"<")
        }
    }
    let exact = Context::new(Limits::default().with_scalar_bytes(4));
    let mut text = String::new();
    exact.write_text(&Pieces, &mut text).unwrap();
    assert_eq!(text, "ab\"&lt;");
    let tight = Context::new(Limits::default().with_scalar_bytes(3));
    tight.write_text(&Pieces, &mut String::new()).unwrap_err();
    tight
        .write_attribute(&Pieces, &mut String::new())
        .unwrap_err();
    assert_eq!(
        exact
            .format(&"\u{1}", &mut String::new())
            .unwrap_err()
            .to_string(),
        "scalar contains an XML-forbidden character"
    );
}

#[test]
fn attribute_map_names_and_errors_are_not_interchangeable() {
    type Map = AttributeMap<BTreeMap<String, String>>;
    let value = Map::new(BTreeMap::from([("alpha".into(), "one".into())]));
    let xml = value.to_xml_string(XmlName::new("v")).unwrap();
    assert!(xml.contains("key=\"alpha\""));
    assert!(xml.contains("<value>one</value>"));
    assert_eq!(Map::from_xml_str(&xml).unwrap(), value);
    for (xml, expected) in [
        (
            "<v><entry><value>x</value></entry></v>",
            "[0].key: missing field 'key'",
        ),
        (
            "<v><entry key='k'><other>x</other></entry></v>",
            "[0]: attribute map entry requires a value child",
        ),
        (
            "<v><entry key='k'><value>a</value><value>b</value></entry></v>",
            "[0].value: duplicate field 'value'",
        ),
    ] {
        assert_eq!(Map::from_xml_str(xml).unwrap_err().to_string(), expected);
    }
    Map::from_xml_str(
        "<v><entry xmlns:x='http://www.w3.org/2001/XMLSchema-instance' x:nil='true'/></v>",
    )
    .expect_err("non-optional entry rejects nil");
    assert_eq!(
        AttributeMap::<BTreeMap<u32, String>>::from_xml_str(
            "<v><entry key='bad'><value>x</value></entry></v>"
        )
        .unwrap_err()
        .to_string(),
        "[0].key: bad value for 'key'"
    );
    let limits = Limits::default().with_depth(2);
    let error = crate::support::output_error(&value, &limits);
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            maximum: 2
        }
    ));
}

#[test]
fn incomplete_base64_and_invalid_hex_keep_their_mapping_errors() {
    assert_eq!(
        Binary::<Vec<u8>>::from_xml_str("<v>Zg</v>")
            .unwrap_err()
            .to_string(),
        "base64 requires complete padded quartets"
    );
    assert_eq!(
        Hex::<Vec<u8>>::from_xml_str("<v>0g</v>")
            .unwrap_err()
            .to_string(),
        "invalid hexadecimal digit"
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn nested_option_dom_rejects_namespaced_wrappers_and_mixed_whitespace() {
    use exemel::serialization::FromXmlElement;
    for (xml, expected) in [
        ("<v/>", "nested option requires one 'some' element"),
        (
            "<v><some/><some/></v>",
            "nested option requires exactly one 'some' element",
        ),
        ("<v> x <some/></v>", "unexpected text in nested option"),
    ] {
        assert_eq!(
            Option::<Option<String>>::from_xml(xml)
                .unwrap_err()
                .to_string(),
            expected
        );
    }
    Option::<Option<String>>::from_xml("<v><some xmlns='urn:not-some'/></v>")
        .expect_err("nested option rejects namespaced wrapper");
    assert_eq!(
        Option::<Option<String>>::from_xml("<v> \n<some>value</some>\t</v>").unwrap(),
        Some(Some("value".into()))
    );
}
