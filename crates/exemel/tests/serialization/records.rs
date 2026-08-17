//! Typed record iteration over caller-supplied events.
#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]

use std::collections::BTreeMap;

use exemel::serialization;
#[cfg(all(feature = "dom", feature = "derive"))]
use exemel::serialization::Limit;
#[cfg(any(feature = "std", all(feature = "dom", feature = "derive")))]
use exemel::serialization::Limits;
#[cfg(feature = "std")]
use exemel::serialization::ReadOptions;
use exemel::serialization::Records;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "std")]
use std::io;

#[cfg(feature = "std")]
use crate::support::UnreachableIo;
#[cfg(all(feature = "dom", feature = "derive"))]
use crate::support::assert_limit_with_maximum;

#[test]
fn manual_record_streams_require_complete_document_framing_after_delivery() {
    use crate::support::ManualEvents;
    use exemel::model::{EventKind, XmlEvent, XmlName};
    for (close_record, close_root) in [(false, false), (true, false), (true, true)] {
        let mut events = vec![
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("rows")),
            XmlEvent::text(" \n"),
            XmlEvent::start_element(XmlName::new("row")),
            XmlEvent::text("7"),
        ];
        if close_record {
            events.push(XmlEvent::end_element(XmlName::new("row")));
        }
        if close_root {
            events.push(XmlEvent::end_element(XmlName::new("rows")));
        }
        let mut records = Records::<_, u32>::new(ManualEvents(events.into()));
        if close_record {
            assert_eq!(records.next().unwrap().unwrap(), 7);
        }
        assert!(records.next().unwrap().is_err());
        assert!(records.next().is_none());
    }
}

#[cfg(feature = "std")]
#[test]
fn constructors_are_lazy_and_limits_are_per_record() {
    let records = Records::<_, u32>::from_reader(UnreachableIo);
    let _source = records.into_inner();
    let options =
        ReadOptions::new().with_limits(Limits::default().with_scalar_bytes(1).with_depth(1));
    let records = Records::<_, u32>::from_reader_with_options(UnreachableIo, &options).unwrap();
    let _source = records.into_inner();
    let xml = b"<records><n>7</n><n>9</n><n>12</n></records>";
    let mut records =
        Records::<_, u32>::from_reader_with_options(xml.as_slice(), &options).unwrap();
    assert_eq!(records.next().unwrap().unwrap(), 7);
    assert_eq!(records.next().unwrap().unwrap(), 9);
    assert!(records.next().unwrap().is_err());
    assert!(records.next().is_none());
    assert!(records.next().is_none());
    assert!(records.finish().is_err());
}

#[test]
fn accept_arrays_maps_scalars_options_and_validate_after_early_selection() {
    let mut records = Records::<_, [u32; 2]>::new(StringEventReader::from_str(
        "<rows><row><item>1</item><item>2</item></row><row><item>3</item><item>4</item></row></rows>",
    ));
    assert_eq!(records.next().unwrap().unwrap(), [1, 2]);
    assert_eq!(records.next().unwrap().unwrap(), [3, 4]);
    assert!(records.next().is_none());
    records.finish().unwrap();
    let mut records = Records::<_, BTreeMap<String, u32>>::new(StringEventReader::from_str(
        "<rows><row><entry><key>x</key><value>1</value></entry></row></rows>",
    ));
    assert_eq!(
        records.next().unwrap().unwrap(),
        BTreeMap::from([("x".into(), 1)])
    );
    records.finish().unwrap();
    let mut records = Records::<_, Option<u32>>::new(StringEventReader::from_str(
        "<rows xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'><row>3</row><row xsi:nil='true'/></rows>",
    ));
    assert_eq!(records.next().unwrap().unwrap(), Some(3));
    assert_eq!(records.next().unwrap().unwrap(), None);
    records.finish().unwrap();
    for xml in [
        "<rows><row>1</row><row>bad</row></rows>",
        "<rows><row>1</row></rows><!--",
    ] {
        let mut records = Records::<_, u32>::new(StringEventReader::from_str(xml));
        assert_eq!(records.next().unwrap().unwrap(), 1);
        assert!(records.finish().is_err());
    }
    let mut records =
        Records::<_, u32>::new(StringEventReader::from_str("<rows><row>bad</row></rows>"));
    assert!(records.next().unwrap().is_err());
    assert!(records.next().is_none());
    assert!(records.finish().is_err());
}

#[test]
fn early_record_abandonment_does_not_consume_unrequested_records() {
    let mut records = Records::<_, u32>::new(StringEventReader::from_str(
        "<rows><row>1</row><row>2</row></rows>",
    ));
    assert_eq!(records.next().unwrap().unwrap(), 1);
    let mut reader = records.into_inner();
    assert_eq!(
        <u32 as serialization::FromXmlEvents>::read_element(&mut reader).unwrap(),
        2
    );
}

#[test]
fn record_mapping_failure_does_not_consume_following_records() {
    let mut records = Records::<_, u32>::new(StringEventReader::from_str(
        "<rows><row>bad</row><row>2</row></rows>",
    ));
    assert!(matches!(
        records.next().unwrap().unwrap_err().cause(),
        serialization::Error::InvalidValue { .. }
    ));
    assert!(records.next().is_none());
    assert!(records.next().is_none());
    let mut reader = records.into_inner();
    assert_eq!(
        <u32 as serialization::FromXmlEvents>::read_element(&mut reader).unwrap(),
        2
    );
}

#[test]
fn reader_failure_inside_a_record_is_terminal() {
    for input in ["<rows><row>7</wrong>", "<rows><row>&unknown;</row></rows>"] {
        let mut records = Records::<_, u32>::new(StringEventReader::from_str(input));
        assert!(matches!(
            records.next().unwrap().unwrap_err().cause(),
            serialization::Error::Parse(_)
        ));
        assert!(records.next().is_none());
        assert!(records.next().is_none());
    }
}

#[test]
fn non_record_content_reports_its_exact_cause_and_stops() {
    for input in [
        "<rows>unexpected<row>2</row></rows>",
        "<rows><![CDATA[unexpected]]><row>2</row></rows>",
        "<rows>\u{00A0}<row>2</row></rows>",
        "<rows>\u{2003}<row>2</row></rows>",
        "<rows><![CDATA[\u{00A0}]]><row>2</row></rows>",
    ] {
        let mut records = Records::<_, u32>::new(StringEventReader::from_str(input));
        assert_eq!(
            records.next().unwrap().unwrap_err().to_string(),
            "unexpected XML content between records",
            "input: {input:?}"
        );
        assert!(records.next().is_none());
        assert!(records.next().is_none());
    }
}

#[test]
fn records_ignore_xml_whitespace_in_text_and_cdata() {
    let input = "<rows> \t\r\n<row>1</row><![CDATA[ \t\r\n ]]><row>2</row><![CDATA[]]></rows>";
    let values: Vec<u32> = Records::<_, u32>::new(StringEventReader::from_str(input))
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(values, [1, 2]);
}

#[test]
fn custom_record_source_eof_before_root_end_reports_document_incompletion() {
    use crate::support::ManualEvents;
    use exemel::model::{EventKind, XmlEvent, XmlName};
    for delivered in [false, true] {
        let mut events = vec![
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("rows")),
        ];
        if delivered {
            events.extend([
                XmlEvent::start_element(XmlName::new("row")),
                XmlEvent::text("7"),
                XmlEvent::end_element(XmlName::new("row")),
            ]);
        }
        let mut records = Records::<_, u32>::new(ManualEvents(events.into()));
        if delivered {
            assert_eq!(records.next().unwrap().unwrap(), 7);
        }
        assert_eq!(
            records.next().unwrap().unwrap_err().to_string(),
            "unexpected end of XML document"
        );
        assert!(records.next().is_none());
        assert!(records.next().is_none());
    }
}

#[cfg(all(feature = "dom", feature = "derive"))]
#[test]
fn reset_mapping_budgets_and_stop_after_failure() {
    let limits = Limits::default().with_depth(1).with_scalar_bytes(3);
    let mut records = Records::<_, String>::with_limits(
        StringEventReader::from_str("<records><v>one</v><v>two</v><v>long</v><v>end</v></records>"),
        limits,
    );
    assert_eq!(records.next().unwrap().unwrap(), "one");
    assert_eq!(records.next().unwrap().unwrap(), "two");
    assert_limit_with_maximum(&records.next().unwrap().unwrap_err(), Limit::ScalarBytes, 3);
    assert!(records.next().is_none());
    let error = <String as exemel::serialization::FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str("<v>long</v>"),
        limits,
    )
    .unwrap_err();
    assert_limit_with_maximum(&error, Limit::ScalarBytes, 3);
}

#[test]
fn records_accept_borrowed_strings_custom_sources_and_parser_configuration() {
    use crate::support::record_reader::{Custom, Record};
    use exemel::ErrorCategory;
    use exemel::serialization::Records;
    use exemel::stream::ReaderOptions;

    let input = "<records><record>first</record><record>second</record></records>";
    let expected = vec![Record("first".into()), Record("second".into())];
    let values = Records::<_, Record>::new(StringEventReader::from_str(input))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(values, expected);
    let values = Records::<_, Record>::new(Custom::new(input))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(values, expected);
    let mut records = Records::<_, Record>::new(StringEventReader::from_str_with_options(
        input,
        &ReaderOptions::default().with_max_depth(1),
    ));
    assert_eq!(
        records.next().unwrap().unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    assert!(records.next().is_none());
}

#[test]
fn records_check_fields_trailing_input_and_custom_exhaustion_once() {
    use crate::support::record_reader::{Custom, Record};
    use exemel::ErrorCategory;
    use exemel::model::XmlEvent;
    use exemel::serialization::Records;
    use exemel::stream::adapters::EventReader;

    use exemel::serialization::Error as MappingError;

    struct Empty;
    impl<'a> EventReader<'a> for Empty {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            None
        }
    }
    for input in [
        "<records><record/></records>",
        "<records><record>ok</record></records><trailing/>",
        "<records><record>ok</record>",
    ] {
        let mut records = Records::<_, Record>::new(Custom::new(input));
        let mut error = None;
        for item in records.by_ref() {
            if let Err(cause) = item {
                error = Some(cause);
                break;
            }
        }
        assert_eq!(error.unwrap().category(), ErrorCategory::InvalidInput);
        assert!(records.next().is_none());
        assert!(records.next().is_none());
    }
    let mut records = Records::<_, Record>::new(Empty);
    assert!(matches!(
        records.next().unwrap(),
        Err(MappingError::Mapping(message)) if message == "no document element"
    ));
    assert!(records.next().is_none());
}

#[cfg(feature = "std")]
#[test]
fn io_sources_support_pull_iteration_and_explicit_record_options() {
    use crate::support::record_reader::Record;
    use exemel::ErrorCategory;
    use exemel::serialization::Records;

    use exemel::model::EventKind;
    use exemel::stream::ReaderOptions;

    use exemel::stream::adapters::IoEventReader;
    struct Failure;
    impl io::Read for Failure {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::PermissionDenied.into())
        }
    }
    let input = b"<records><record>first</record></records>";
    let mut text = String::new();
    let mut reader = IoEventReader::from_reader(input.as_slice());
    while let Some(event) = reader.next_event() {
        if let EventKind::Text(value) | EventKind::CData(value) = event.unwrap().kind() {
            text.push_str(value);
        }
    }
    assert_eq!(text, "first");
    let values = Records::<_, Record>::new(IoEventReader::from_reader(input.as_slice()))
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(values, [Record("first".into())]);
    let mut records = Records::<_, Record>::from_reader_with_options(
        input.as_slice(),
        &serialization::ReadOptions::new()
            .with_reader_options(ReaderOptions::default().with_max_document_size(1)),
    )
    .unwrap();
    assert_eq!(
        records.next().unwrap().unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    assert!(records.next().is_none());

    let error = IoEventReader::from_reader(Failure)
        .next_event()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
}

#[test]
fn custom_reader_failures_remain_typed() {
    use crate::support::record_reader::Record;
    use exemel::ErrorCategory;
    use exemel::model::XmlEvent;
    use exemel::serialization::Records;
    use exemel::stream::adapters::EventReader;
    use exemel::{Error, Position};

    struct Failure;
    impl<'a> EventReader<'a> for Failure {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            Some(Err(Error::resource_limit(Position::new(7, 2, 3))))
        }
    }
    let mut reader = Failure;
    let error = reader.next_event().unwrap().unwrap_err();
    assert_eq!(error.position(), Position::new(7, 2, 3));
    let mut records = Records::<_, Record>::new(reader);
    assert_eq!(
        records.next().unwrap().unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    assert!(records.next().is_none());
}
