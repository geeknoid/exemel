//! `ToXmlEvents` output helpers: root names, encodings, chunks, and writers.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "contract assertions and local fixtures"
)]
#![allow(
    clippy::items_after_statements,
    reason = "the lint fires only with some Cargo features"
)]

use core::convert::Infallible;
use std::cell::Cell;

use std::num::{NonZero, NonZeroUsize};

use bytesbuf::mem::GlobalPool;
use bytesbuf::mem::testing::FixedBlockMemory;
use core::error;
#[cfg(feature = "std")]
use exemel::ErrorCategory;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::model::XmlName;
use exemel::serialization;
use exemel::serialization::{
    Error, EventSource, FromXmlEvents, Limits, StreamWriteError, ToXmlEvents, WriteOptions,
};
#[cfg(feature = "readwrite-dom")]
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{OutputEncoding, WriterOptions};
#[cfg(feature = "std")]
use std::fmt;
#[cfg(feature = "derive")]
use std::str;

#[cfg(feature = "std")]
use crate::support::UnreachableIo;

struct Observed<'a>(&'a Cell<usize>);

impl ToXmlEvents for Observed<'_> {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        self.0.set(self.0.get() + 1);
        7_u32.element_source(name)
    }
}

#[cfg(feature = "derive")]
fn direct_sample(calls: &Cell<usize>) -> impl ToXmlEvents + '_ {
    #[derive(serialization::ToXmlEvents)]
    struct Row {
        value: String,
    }
    #[derive(serialization::ToXmlEvents)]
    #[xml(rename = "wrapper", namespace = "urn:outer")]
    struct Sample<'a> {
        #[xml(attribute, namespace = "urn:attributes", prefix = "a")]
        label: String,
        #[xml(nested)]
        manual: Observed<'a>,
        #[xml(nested)]
        rows: Vec<Row>,
    }
    Sample {
        label: "<&\"\t\n\r".into(),
        manual: Observed(calls),
        rows: vec![
            Row {
                value: "<&>\r\n中文".into(),
            },
            Row {
                value: "second".into(),
            },
        ],
    }
}

#[test]
#[cfg(feature = "derive")]
fn generated_direct_output_matches_independent_chunks_and_io() {
    let calls = Cell::new(0);
    let value = direct_sample(&calls);
    let root = XmlName::new("ignored");
    let memory = GlobalPool::new();
    for encoding in [
        OutputEncoding::Utf8,
        OutputEncoding::Utf16Le,
        OutputEncoding::Utf16Be,
    ] {
        let options = WriteOptions::new().with_writer_options(
            WriterOptions::new()
                .with_encoding(encoding)
                .with_write_bom(true),
        );
        let direct = value.to_bytes_with_options(root, &options).unwrap();
        let mut chunks = Vec::new();
        value
            .to_chunks_with_options(root, &options, &memory, |mut chunk| {
                chunk.consume_all_slices(|slice| chunks.extend_from_slice(slice));
                Ok::<_, ()>(())
            })
            .unwrap();
        assert_eq!(direct, chunks);
        if encoding == OutputEncoding::Utf8 {
            let xml = str::from_utf8(&direct).unwrap();
            assert!(xml.contains("xmlns=\"urn:outer\""));
            assert!(xml.contains("xmlns=\"\""));
            assert!(xml.contains("&lt;&amp;&quot;&#9;&#10;&#13;"));
        }
        #[cfg(feature = "std")]
        {
            let mut io = Vec::new();
            value
                .to_writer_with_options(root, &mut io, &options)
                .unwrap();
            assert_eq!(direct, io);
        }
    }
    assert_eq!(calls.get(), if cfg!(feature = "std") { 9 } else { 6 });
}

#[test]
#[cfg(feature = "derive")]
fn generated_direct_limit_errors_keep_encoder_paths() {
    let calls = Cell::new(0);
    let value = direct_sample(&calls);
    let root = XmlName::new("ignored");
    let memory = GlobalPool::new();
    for limits in [
        Limits::default().with_depth(1),
        Limits::default().with_collection_entries(1),
        Limits::default().with_scalar_bytes(1),
        Limits::default().with_name_entries(6),
        Limits::default().with_name_bytes(30),
    ] {
        let options = WriteOptions::new().with_limits(limits);
        let direct = value.to_bytes_with_options(root, &options).unwrap_err();
        let StreamWriteError::Encode(encoder) = value
            .to_chunks_with_options(root, &options, &memory, |_| Ok::<_, ()>(()))
            .unwrap_err()
        else {
            panic!("encoding failed, not the destination");
        };
        assert_eq!(direct.to_string(), encoder.to_string());
        assert_eq!(
            direct.path().collect::<Vec<_>>(),
            encoder.path().collect::<Vec<_>>()
        );
    }
}

#[test]
#[cfg(feature = "derive")]
fn handwritten_nested_observation_errors_do_not_gain_field_paths() {
    struct Pieces;
    impl ToXmlEvents for Pieces {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut phase = 0;
            serialization::PublicSource::new(move |events: &mut serialization::EventContext<'_>| {
                let event = match phase {
                    0 => events.start(name, Vec::new())?,
                    1 | 2 => events.text(&"12")?,
                    3 => events.end(name)?,
                    _ => return Ok(None),
                };
                phase += 1;
                Ok(Some(event))
            })
        }
    }
    #[derive(serialization::ToXmlEvents)]
    struct Wrapper {
        #[xml(nested)]
        pieces: Vec<Pieces>,
    }
    let value = Wrapper {
        pieces: vec![Pieces],
    };
    let root = XmlName::new("wrapper");
    let options = WriteOptions::new().with_limits(Limits::default().with_scalar_bytes(3));
    let direct = value.to_bytes_with_options(root, &options).unwrap_err();
    let memory = GlobalPool::new();
    let StreamWriteError::Encode(encoder) = value
        .to_chunks_with_options(root, &options, &memory, |_| Ok::<_, ()>(()))
        .unwrap_err()
    else {
        panic!("encoding failed, not the destination");
    };
    assert_eq!(direct.to_string(), encoder.to_string());
    assert_eq!(direct.path().next(), None);
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn event_and_element_string_methods_do_not_conflict_with_display() {
    use serialization::ToXmlElement;

    let value = "a & b";
    let root = XmlName::new("text");
    let options =
        WriteOptions::new().with_writer_options(WriterOptions::new().with_write_declaration(false));
    let element = value.to_xml_element_string(root).unwrap();
    assert_eq!(element, "<text>a &amp; b</text>");
    assert_eq!(
        value.to_xml_string_with_options(root, &options).unwrap(),
        element
    );
    assert_eq!(value.to_string(), "a & b");
}

#[test]
fn all_document_outputs_reject_fragments_before_constructing_the_source() {
    let calls = Cell::new(0);
    let value = Observed(&calls);
    let root = XmlName::new("n");
    let options = WriteOptions::new().with_writer_options(
        WriterOptions::new()
            .with_fragments(true)
            .with_write_bom(true),
    );
    assert!(matches!(
        serialization::ToXmlEvents::to_bytes_with_options(&value, root, &options),
        Err(Error::Mapping(_))
    ));
    assert!(matches!(
        serialization::ToXmlEvents::to_xml_string_with_options(&value, root, &options),
        Err(Error::Mapping(_))
    ));
    let memory = GlobalPool::new();
    assert!(matches!(
        serialization::ToXmlEvents::to_chunks_with_options(&value, root, &options, &memory, |_| {
            panic!("invalid configuration called the destination")
        }),
        Err(StreamWriteError::<()>::Encode(Error::Mapping(_)))
    ));
    #[cfg(feature = "std")]
    {
        let mut output = Vec::new();
        assert!(
            serialization::ToXmlEvents::to_writer_with_options(&value, root, &mut output, &options)
                .is_err()
        );
        assert_eq!(output, [] as [u8; 0]);
        let _ = serialization::ToXmlEvents::to_writer_with_options(
            &value,
            root,
            UnreachableIo,
            &options,
        )
        .unwrap_err();
    }
    assert_eq!(calls.get(), 0);
}

#[test]
fn string_configuration_is_strict_and_mapping_limits_apply() {
    let calls = Cell::new(0);
    for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
        let options =
            WriteOptions::new().with_writer_options(WriterOptions::new().with_encoding(encoding));
        assert!(matches!(
            serialization::ToXmlEvents::to_xml_string_with_options(
                &Observed(&calls),
                XmlName::new("n"),
                &options
            ),
            Err(Error::Mapping(_))
        ));
    }
    assert_eq!(calls.get(), 0);
    let options = WriteOptions::new()
        .with_writer_options(WriterOptions::new().with_write_declaration(false))
        .with_limits(Limits::default().with_scalar_bytes(1));
    assert_eq!(options.limits().scalar_bytes(), 1);
    assert!(!options.writer_options().write_declaration());
    assert_eq!(
        serialization::ToXmlEvents::to_xml_string_with_options(&7, XmlName::new("n"), &options)
            .unwrap(),
        "<n>7</n>"
    );
    assert!(
        serialization::ToXmlEvents::to_xml_string_with_options(&17, XmlName::new("n"), &options)
            .is_err()
    );
}

fn assert_output_root<T: ToXmlEvents + ?Sized>(value: &T, supplied: XmlName<'_>, expected: &str) {
    let text = value.to_xml_string(supplied).unwrap();
    assert!(text.contains(expected), "{text}");
    let expected = text.as_bytes();
    assert_eq!(value.to_bytes(supplied).unwrap(), expected);
    let options = WriteOptions::default();
    assert_eq!(
        value
            .to_xml_string_with_options(supplied, &options)
            .unwrap(),
        text
    );
    assert_eq!(
        value.to_bytes_with_options(supplied, &options).unwrap(),
        expected
    );
    let memory = GlobalPool::new();
    let mut retained = Vec::new();
    value
        .to_chunks(supplied, &memory, |chunk| {
            retained.push(chunk);
            Ok::<_, ()>(())
        })
        .unwrap();
    let mut configured = Vec::new();
    value
        .to_chunks_with_options(supplied, &options, &memory, |chunk| {
            configured.push(chunk);
            Ok::<_, ()>(())
        })
        .unwrap();
    for chunks in [retained, configured] {
        let mut bytes = Vec::new();
        for mut chunk in chunks {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
        assert_eq!(bytes, expected);
    }
    #[cfg(feature = "std")]
    {
        let mut output = Vec::new();
        value.to_writer(supplied, &mut output).unwrap();
        assert_eq!(output, expected);
        output.clear();
        value
            .to_writer_with_options(supplied, &mut output, &options)
            .unwrap();
        assert_eq!(output, expected);
    }
}

#[test]
fn runtime_namespaces_and_prefixes_work_across_all_output_paths() {
    let local = String::from("number");
    let namespace = String::from("urn:runtime");
    let prefix = String::from("p");
    let root = XmlName {
        local: &local,
        namespace: Some(&namespace),
        prefix: Some(&prefix),
    };
    assert_output_root(&7, root, "<p:number xmlns:p=\"urn:runtime\">7</p:number>");
    #[cfg(feature = "readwrite-dom")]
    assert_dom_output_root(&7, root, "<p:number xmlns:p=\"urn:runtime\">7</p:number>");
}

#[cfg(feature = "readwrite-dom")]
fn assert_dom_output_root(
    value: &impl serialization::ToXmlElement,
    root: XmlName<'_>,
    expected: &str,
) {
    let limits = Limits::default();
    assert_eq!(value.to_xml_element_string(root).unwrap(), expected);
    assert_eq!(
        value
            .to_xml_element_string_with_limits(root, limits)
            .unwrap(),
        expected
    );
    for document in [
        value.to_xml_document(root).unwrap(),
        value.to_xml_document_with_limits(root, limits).unwrap(),
    ] {
        let element = document.document_element().unwrap();
        let expected = Document::parse(StringEventReader::from_str(expected)).unwrap();
        let expected = expected.document_element().unwrap();
        assert_eq!(element.local_name(), expected.local_name());
        assert_eq!(element.namespace_uri(), expected.namespace_uri());
        assert_eq!(element.display_name(), expected.display_name());
        assert_eq!(
            element.as_node().string_value(),
            expected.as_node().string_value()
        );
    }
}

#[cfg(feature = "derive")]
#[derive(ToXmlEvents)]
#[cfg_attr(feature = "readwrite-dom", derive(serialization::ToXmlElement))]
#[xml(rename = "fixed")]
struct Local(u32);

#[cfg(feature = "derive")]
#[derive(ToXmlEvents)]
#[cfg_attr(feature = "readwrite-dom", derive(serialization::ToXmlElement))]
#[xml(rename = "fixed", namespace = "urn:fixed", prefix = "f")]
struct All(u32);

#[cfg(feature = "derive")]
#[test]
fn derived_root_components_override_only_the_supplied_components() {
    let root = XmlName {
        local: "runtime",
        namespace: Some("urn:runtime"),
        prefix: Some("p"),
    };
    assert_output_root(
        &Local(7),
        root,
        "<p:fixed xmlns:p=\"urn:runtime\">7</p:fixed>",
    );
    assert_output_root(&All(7), root, "<f:fixed xmlns:f=\"urn:fixed\">7</f:fixed>");
    #[cfg(feature = "readwrite-dom")]
    {
        assert_dom_output_root(
            &Local(7),
            root,
            "<p:fixed xmlns:p=\"urn:runtime\">7</p:fixed>",
        );
        assert_dom_output_root(&All(7), root, "<f:fixed xmlns:f=\"urn:fixed\">7</f:fixed>");
    }
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(serialization::ToXmlElement)]
struct RuntimeNamed {
    #[xml(text)]
    value: u32,
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(serialization::ToXmlElement)]
#[xml(rename = "fixed")]
struct LocalNamed {
    #[xml(text)]
    value: u32,
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[derive(serialization::ToXmlElement)]
#[xml(rename = "fixed", namespace = "urn:fixed", prefix = "f")]
struct AllNamed {
    #[xml(text)]
    value: u32,
}

#[cfg(all(feature = "derive", feature = "readwrite-dom"))]
#[test]
fn generated_complete_output_overrides_keep_runtime_name_components() {
    let local = String::from("runtime");
    let namespace = String::from("urn:runtime");
    let prefix = String::from("p");
    let root = XmlName {
        local: &local,
        namespace: Some(&namespace),
        prefix: Some(&prefix),
    };
    assert_dom_output_root(
        &RuntimeNamed { value: 7 },
        root,
        "<p:runtime xmlns:p=\"urn:runtime\">7</p:runtime>",
    );
    assert_dom_output_root(
        &LocalNamed { value: 7 },
        root,
        "<p:fixed xmlns:p=\"urn:runtime\">7</p:fixed>",
    );
    assert_dom_output_root(
        &AllNamed { value: 7 },
        root,
        "<f:fixed xmlns:f=\"urn:fixed\">7</f:fixed>",
    );
}

#[test]
fn final_partial_chunk_preserves_callback_failures() {
    let mut calls = 0;
    let error = serialization::ToXmlEvents::to_chunks(
        &7,
        XmlName::new("n"),
        &GlobalPool::new(),
        |mut chunk| {
            calls += 1;
            let mut bytes = Vec::new();
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            assert_eq!(bytes, b"<?xml version=\"1.0\"?><n>7</n>");
            Err("final output stopped")
        },
    )
    .unwrap_err();
    assert_eq!(calls, 1);
    assert!(matches!(
        error,
        StreamWriteError::Sink("final output stopped")
    ));
}

#[test]
fn xml_writer_failures_are_not_callback_failures() {
    struct InvalidText;
    impl ToXmlEvents for InvalidText {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            "\0".element_source(name)
        }
    }
    let root = XmlName::new("n");
    assert!(matches!(
        serialization::ToXmlEvents::to_bytes(&InvalidText, root),
        Err(Error::Parse(_) | Error::Mapping(_))
    ));
    assert!(matches!(
        serialization::ToXmlEvents::to_xml_string(&InvalidText, root),
        Err(Error::Parse(_) | Error::Mapping(_))
    ));
    assert!(matches!(
        serialization::ToXmlEvents::to_chunks(&InvalidText, root, &GlobalPool::new(), |_| Ok::<
            _,
            (),
        >(
            ()
        )),
        Err(StreamWriteError::Encode(
            Error::Parse(_) | Error::Mapping(_)
        ))
    ));
    #[cfg(feature = "std")]
    assert!(matches!(
        serialization::ToXmlEvents::to_writer(&InvalidText, root, Vec::new()),
        Err(Error::Parse(_) | Error::Mapping(_))
    ));
}

#[cfg(feature = "std")]
#[test]
fn one_shot_writer_flushes_only_on_success_and_keeps_native_io_causes() {
    use std::{
        error::Error as _,
        io::{self, Write},
    };
    #[derive(Default)]
    struct Destination {
        bytes: Vec<u8>,
        flushes: usize,
        fail: bool,
    }
    impl Write for Destination {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.fail {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "native write failure",
                ));
            }
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }
    let mut output = Destination::default();
    serialization::ToXmlEvents::to_writer(&7, XmlName::new("n"), &mut output).unwrap();
    assert_eq!(output.flushes, 1);
    output.bytes.clear();
    let options = WriteOptions::new().with_limits(Limits::default().with_scalar_bytes(1));
    assert!(
        serialization::ToXmlEvents::to_writer_with_options(
            &17,
            XmlName::new("n"),
            &mut output,
            &options
        )
        .is_err()
    );
    assert_eq!(output.flushes, 1);
    assert_eq!(output.bytes, [] as [u8; 0]);
    output.fail = true;
    let error =
        serialization::ToXmlEvents::to_writer(&7, XmlName::new("n"), &mut output).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
    assert!(matches!(
        error.cause(),
        Error::Parse(source) if source.io_error_kind() == Some(io::ErrorKind::BrokenPipe)
    ));
    let source = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert_eq!(source.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(source.to_string(), "native write failure");
    assert_eq!(output.flushes, 1);
}

#[test]
fn output_helpers_support_unsized_values_encodings_limits_and_owned_chunks() {
    let value = "a & \u{e9}";
    let text = serialization::ToXmlEvents::to_xml_string(value, XmlName::new("n")).unwrap();
    assert_eq!(
        serialization::ToXmlEvents::to_bytes(value, XmlName::new("n")).unwrap(),
        text.as_bytes()
    );
    assert_eq!(
        <String as serialization::FromXmlEvents>::from_xml_str(&text).unwrap(),
        value
    );
    let options = WriterOptions::default()
        .with_encoding(OutputEncoding::Utf16Be)
        .with_write_bom(true);
    let expected = serialization::ToXmlEvents::to_bytes_with_options(
        value,
        XmlName::new("n"),
        &WriteOptions::new().with_writer_options(options.clone()),
    )
    .unwrap();
    assert!(expected.starts_with(&[0xfe, 0xff]));
    assert_eq!(
        <String as serialization::FromXmlEvents>::from_bytes(&expected).unwrap(),
        value
    );
    assert_eq!(
        serialization::ToXmlEvents::to_bytes_with_options(
            value,
            XmlName::new("n"),
            &WriteOptions::new()
                .with_writer_options(options.clone())
                .with_limits(Limits::default())
        )
        .unwrap(),
        expected
    );
    assert!(matches!(
        serialization::ToXmlEvents::to_bytes_with_options(
            value,
            XmlName::new("n"),
            &WriteOptions::new()
                .with_writer_options(options.clone())
                .with_limits(Limits::default().with_scalar_bytes(1))
        ),
        Err(serialization::Error::LimitExceeded { .. })
    ));
    serialization::ToXmlEvents::to_bytes(value, XmlName::new("bad name")).unwrap_err();

    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let mut retained = Vec::new();
    serialization::ToXmlEvents::to_chunks_with_options(
        value,
        XmlName::new("n"),
        &WriteOptions::new()
            .with_writer_options(options.clone())
            .with_limits(Limits::default()),
        &memory,
        |chunk| {
            retained.push(chunk);
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    let mut bytes = Vec::new();
    for mut chunk in retained {
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    assert_eq!(bytes, expected);
    let mut calls = 0;
    let error = serialization::ToXmlEvents::to_chunks_with_options(
        value,
        XmlName::new("n"),
        &WriteOptions::new()
            .with_writer_options(options)
            .with_limits(Limits::default()),
        &memory,
        |_| {
            calls += 1;
            Err("destination stopped")
        },
    )
    .unwrap_err();
    assert_eq!(calls, 1);
    assert!(matches!(
        error,
        StreamWriteError::Sink("destination stopped")
    ));
}

#[cfg(feature = "std")]
#[test]
fn blocking_output_helpers_preserve_configuration_and_mapping_limits() {
    let value = "a & \u{e9}";
    let mut bytes = Vec::new();
    serialization::ToXmlEvents::to_writer(value, XmlName::new("n"), &mut bytes).unwrap();
    assert_eq!(
        bytes,
        serialization::ToXmlEvents::to_bytes(value, XmlName::new("n")).unwrap()
    );
    let options = WriterOptions::default()
        .with_encoding(OutputEncoding::Utf16Le)
        .with_write_bom(true);
    bytes.clear();
    serialization::ToXmlEvents::to_writer_with_options(
        value,
        XmlName::new("n"),
        &mut bytes,
        &WriteOptions::new().with_writer_options(options.clone()),
    )
    .unwrap();
    assert_eq!(
        bytes,
        serialization::ToXmlEvents::to_bytes_with_options(
            value,
            XmlName::new("n"),
            &WriteOptions::new().with_writer_options(options.clone())
        )
        .unwrap()
    );
    bytes.clear();
    serialization::ToXmlEvents::to_writer_with_options(
        value,
        XmlName::new("n"),
        &mut bytes,
        &WriteOptions::new()
            .with_writer_options(options.clone())
            .with_limits(Limits::default()),
    )
    .unwrap();
    assert_eq!(
        bytes,
        serialization::ToXmlEvents::to_bytes_with_options(
            value,
            XmlName::new("n"),
            &WriteOptions::new().with_writer_options(options.clone())
        )
        .unwrap()
    );
    assert!(matches!(
        serialization::ToXmlEvents::to_writer_with_options(
            value,
            XmlName::new("n"),
            &mut bytes,
            &WriteOptions::new()
                .with_writer_options(options)
                .with_limits(Limits::default().with_scalar_bytes(1))
        ),
        Err(serialization::Error::LimitExceeded { .. })
    ));
}

#[test]
fn output_chunks_drain_before_advancing_and_preserve_sink_failures() {
    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let value = [Some("α&😀".to_owned()), None];
    let options = WriterOptions::default().with_output_chunk_size(NonZeroUsize::new(1).unwrap());
    let mut bytes = Vec::new();
    let mut count = 0;
    ToXmlEvents::to_chunks_with_options(
        &value,
        XmlName::new("values"),
        &WriteOptions::new()
            .with_writer_options(options.clone())
            .with_limits(Limits::default()),
        &memory,
        |mut chunk| {
            count += 1;
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    assert!(count > 10);
    assert_eq!(
        <[Option<String>; 2] as FromXmlEvents>::from_bytes(&bytes).unwrap(),
        value
    );
    let calls = Cell::new(0);
    let error = ToXmlEvents::to_chunks_with_options(
        &value,
        XmlName::new("values"),
        &WriteOptions::new()
            .with_writer_options(options.clone())
            .with_limits(Limits::default()),
        &memory,
        |_| {
            calls.set(calls.get() + 1);
            Err("output stopped")
        },
    )
    .unwrap_err();
    assert_eq!(calls.get(), 1);
    assert!(matches!(error, StreamWriteError::Sink("output stopped")));
    assert!(
        serialization::ToXmlEvents::to_bytes_with_options(
            &value,
            XmlName::new("v"),
            &WriteOptions::new()
                .with_writer_options(options)
                .with_limits(Limits::default().with_collection_entries(1))
        )
        .is_err()
    );
}

#[test]
fn chunk_output_stops_encoder_on_destination_failure_and_reports_late_source_failure() {
    use exemel::serialization::{EventContext, EventSource, GeneratedEvent, ToXmlEvents};
    struct LateFailure {
        value: u32,
        calls: Cell<usize>,
    }
    impl ToXmlEvents for LateFailure {
        fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
            let mut source = self.value.element_source(name);
            serialization::PublicSource::new(
                move |context: &mut EventContext<'_>| -> Result<Option<GeneratedEvent>, Error> {
                    self.calls.set(self.calls.get() + 1);
                    match source.next_event(context)? {
                        Some(event) => Ok(Some(event)),
                        None => Err(Error::mapping("late source failure")),
                    }
                },
            )
        }
    }
    let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
    let value = LateFailure {
        value: 42,
        calls: Cell::new(0),
    };
    let options = WriterOptions::default().with_output_chunk_size(NonZeroUsize::new(1).unwrap());
    let error = ToXmlEvents::to_chunks_with_options(
        &value,
        XmlName::new("n"),
        &WriteOptions::new()
            .with_writer_options(options.clone())
            .with_limits(Limits::default()),
        &memory,
        |_| Err("stop"),
    )
    .unwrap_err();
    assert!(matches!(error, StreamWriteError::Sink("stop")));
    assert_eq!(
        value.calls.get(),
        0,
        "source must not advance before declaration output drains"
    );
    let mut bytes = Vec::new();
    let error = ToXmlEvents::to_chunks_with_options(
        &value,
        XmlName::new("n"),
        &WriteOptions::new()
            .with_writer_options(options)
            .with_limits(Limits::default()),
        &memory,
        |mut chunk| {
            chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            Ok::<_, Infallible>(())
        },
    )
    .unwrap_err();
    assert!(matches!(
        error.encoding_error(),
        Some(Error::Mapping(message)) if message == "late source failure"
    ));
    assert!(error::Error::source(&error).is_none());
    assert!(
        matches!(error, StreamWriteError::Encode(Error::Mapping(message)) if message == "late source failure")
    );
    assert!(String::from_utf8(bytes).unwrap().ends_with("<n>42</n>"));
}

#[cfg(feature = "std")]
#[test]
fn blocking_io_preserves_later_read_and_final_flush_failures() {
    use std::io::{self, Read, Write};
    let value = [1_u32, 2, 3];
    let mut output = Vec::new();
    serialization::ToXmlEvents::to_writer(&value, XmlName::new("values"), &mut output).unwrap();
    assert_eq!(
        <[u32; 3] as exemel::serialization::FromXmlEvents>::from_reader(output.as_slice()).unwrap(),
        value
    );
    struct LaterRead {
        first: bool,
    }
    impl Read for LaterRead {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.first {
                self.first = false;
                let xml = b"<n>7</n>";
                buf[..xml.len()].copy_from_slice(xml);
                Ok(xml.len())
            } else {
                Err(io::Error::other("late read failure"))
            }
        }
    }
    assert!(
        <u32 as exemel::serialization::FromXmlEvents>::from_reader(LaterRead { first: true })
            .is_err()
    );
    struct FlushFails;
    impl Write for FlushFails {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush failed"))
        }
    }
    let error = serialization::ToXmlEvents::to_writer(&value, XmlName::new("values"), FlushFails)
        .unwrap_err();
    let Error::Parse(error) = error else {
        panic!("expected a native I/O error");
    };
    assert_eq!(error.io_error_kind(), Some(io::ErrorKind::Other));
    let source = error::Error::source(&error)
        .unwrap()
        .downcast_ref::<io::Error>()
        .unwrap();
    assert_eq!(source.to_string(), "flush failed");
}

struct Value;
impl ToXmlEvents for Value {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl EventSource + 'a {
        let mut stage = 0;
        serialization::PublicSource::new(move |context: &mut serialization::EventContext<'_>| {
            stage += 1;
            match stage {
                1 => context.start(name, Vec::new()).map(Some),
                2 => context.text(&"é&").map(Some),
                3 => context.end(name).map(Some),
                _ => Ok(None),
            }
        })
    }
}

#[test]
fn typed_byte_output_preserves_configuration_and_error_categories() {
    use exemel::{Error, ErrorCategory};

    assert_eq!(
        serialization::ToXmlEvents::to_bytes(&Value, XmlName::new("r")).unwrap(),
        "<?xml version=\"1.0\"?><r>é&amp;</r>".as_bytes()
    );
    let options = WriterOptions::new()
        .with_encoding(OutputEncoding::Utf16Be)
        .with_write_bom(true);
    let bytes = serialization::ToXmlEvents::to_bytes_with_options(
        &Value,
        XmlName::new("r"),
        &WriteOptions::new().with_writer_options(options),
    )
    .unwrap();
    assert!(bytes.starts_with(&[0xfe, 0xff]));
    let error = serialization::ToXmlEvents::to_bytes(&Value, XmlName::new("bad name")).unwrap_err();
    assert!(matches!(error, serialization::Error::Mapping(_)));
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    let error = StreamWriteError::<Error>::Encode(serialization::Error::mapping("bad field"));
    assert!(
        matches!(error.encoding_error(), Some(serialization::Error::Mapping(message)) if message == "bad field")
    );
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
}

#[cfg(feature = "std")]
#[test]
fn blocking_finish_flushes_and_retains_original_io_failures() {
    use exemel::model::{EventKind, XmlEvent};
    fn events() -> Vec<XmlEvent<'static, 'static>> {
        let name = XmlName::new("r");
        vec![
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(name),
            XmlEvent::text("hello & é"),
            XmlEvent::end_element(name),
            XmlEvent::new(EventKind::EndDocument),
        ]
    }

    use exemel::stream::adapters::IoEventWriter;
    use std::error::Error as _;
    use std::io::{self, Write};
    #[derive(Debug)]
    struct Cause;
    impl fmt::Display for Cause {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("flush cause")
        }
    }
    impl error::Error for Cause {}
    struct Destination;
    impl Write for Destination {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other(Cause))
        }
    }
    let error =
        serialization::ToXmlEvents::to_writer(&Value, XmlName::new("r"), Destination).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
    assert!(matches!(error.cause(), Error::Parse(_)));
    let cause = error.source().unwrap().downcast_ref::<io::Error>().unwrap();
    assert!(cause.get_ref().unwrap().is::<Cause>());
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::new(Vec::new(), &memory);
    let events = events();
    writer.push(&events[0]).unwrap();
    writer.push(&events[1]).unwrap();
    writer.finish().unwrap_err();
    let options = WriterOptions::new()
        .with_encoding(OutputEncoding::Utf16Be)
        .with_write_bom(true);
    let mut output = Vec::new();
    serialization::ToXmlEvents::to_writer_with_options(
        &Value,
        XmlName::new("r"),
        &mut output,
        &WriteOptions::new().with_writer_options(options.clone()),
    )
    .unwrap();
    assert_eq!(
        output,
        serialization::ToXmlEvents::to_bytes_with_options(
            &Value,
            XmlName::new("r"),
            &WriteOptions::new().with_writer_options(options)
        )
        .unwrap()
    );
}
