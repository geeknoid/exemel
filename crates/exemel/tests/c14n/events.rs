#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::drain_operation;
use core::fmt;
use core::iter;
#[cfg(feature = "std")]
use exemel::ErrorCategory;
use exemel::Position;
use exemel::c14n::{
    CanonicalizationEngine, CanonicalizationMode, CanonicalizerError, CanonicalizerErrorKind,
    EventCanonicalizer,
};
use exemel::dom::Document;
use exemel::dom::Navigator;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::stream::adapters::{EventReader, StringEventReader};
use std::error::Error;
#[cfg(feature = "std")]
use std::io;
use std::num::NonZeroUsize;

fn drain_document(source: &impl Navigator, options: &CanonicalizationEngine) -> Vec<u8> {
    let mut output = Vec::new();
    let mut reader = source.root().as_document().unwrap().events();
    let mut canonicalizer = options.canonicalize_events(crate::support::memory());
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut operation = canonicalizer.push(&event).unwrap();
        let step = drain_operation(&mut operation, &mut output);
        assert_eq!(step, None);
    }
    canonicalizer.finish().unwrap();
    output
}

#[test]
fn queued_event_views_outlive_input_handles_and_sessions() {
    use bytesbuf::mem::testing::FixedBlockMemory;
    use std::num::NonZero;

    let views = {
        let memory = FixedBlockMemory::new(NonZero::new(1).unwrap());
        let mut reader = StringEventReader::from_str("<r a='&quot;'>é&amp;</r>");
        let mut session = CanonicalizationEngine::builder()
            .build()
            .canonicalize_events(&memory);
        let mut views = Vec::new();
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let mut operation = session.push(&event).unwrap();
            while let Some(view) = operation.next().transpose().unwrap() {
                views.push(view);
            }
        }
        session.finish().unwrap();
        views
    };
    let mut bytes = Vec::new();
    for mut view in views {
        view.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    assert_eq!(bytes, "<r a=\"&quot;\">é&amp;</r>".as_bytes());
}

#[cfg(feature = "std")]
#[test]
fn queued_byte_views_survive_decoder_reuse_and_finalization() {
    use bytesbuf::mem::testing::FixedBlockMemory;
    use exemel::stream::ReaderOptions;
    use std::num::NonZero;

    let input = format!("<r>{}</r>", "é&amp;🦀".repeat(1000));
    let views = {
        let memory = FixedBlockMemory::new(NonZero::new(3).unwrap());
        let mut session = CanonicalizationEngine::builder()
            .build()
            .canonicalize_bytes_with_options(&ReaderOptions::default(), &memory)
            .expect("compatible reader options");
        let mut views = Vec::new();
        for bytes in input.as_bytes().chunks(1) {
            let operation = session.push(bytes).unwrap();
            for view in operation {
                views.push(view.unwrap());
            }
        }
        let mut operation = session.finish().unwrap();
        while let Some(view) = operation.next().transpose().unwrap() {
            views.push(view);
        }
        views
    };
    let mut bytes = Vec::new();
    for mut view in views {
        view.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    assert_eq!(bytes, input.as_bytes());
}

#[test]
fn resumable_document_output_matches_tree_canonicalization() {
    let input = format!(
        "<?pi data?><r xmlns=\"urn:d\" xmlns:p=\"urn:p\" attr=\"{}\"><p:e xmlns=\"\">{}</p:e></r><!--end-->",
        "&amp;".repeat(2500),
        "α&lt;&amp;".repeat(5000)
    );
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder()
                .mode(mode)
                .comments(comments)
                .inclusive_prefixes(["#default", "p"])
                .build();
            assert_eq!(
                drain_document(&document, &options),
                options.collect_document(&document).as_bytes()
            );
            #[cfg(feature = "readonly-dom")]
            {
                let read_only =
                    ReadOnlyDocument::parse(StringEventReader::from_str(&input)).unwrap();
                assert_eq!(
                    drain_document(&read_only, &options),
                    options.collect_document(&read_only).as_bytes()
                );
            }
        }
    }
}

#[test]
fn event_reader_matches_document_canonicalization() {
    let documents = [
        r#"<?xml version="1.0"?><!--before--><?p data?><r xmlns="urn:d" xmlns:p="urn:p" z="a&#xD;b" p:a="&amp;"><p:e xmlns=""><![CDATA[<>&]]>tail</p:e><e/></r><?after value?><!--after-->"#,
        r#"<r xmlns="urn:outer" xmlns:p="urn:p"><p:e xmlns=""/><e xmlns:p="urn:new" p:a="x"/><e>text&amp;&#xD;more</e></r>"#,
        "<r><e a=\"\t\n\r&amp;&quot;\">a\r\nb&amp;&lt;&gt;</e></r>",
        "<r><!--comment--><?pi?><e/></r>",
    ];
    for input in documents {
        let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            for comments in [false, true] {
                for prefixes in [Vec::new(), vec!["#default".to_string(), "p".to_string()]] {
                    let options = CanonicalizationEngine::builder()
                        .mode(mode)
                        .comments(comments)
                        .inclusive_prefixes(prefixes)
                        .build();
                    let expected = options.collect_document(&doc);
                    let actual = options
                        .collect_reader(&mut StringEventReader::from_str(input))
                        .unwrap();
                    assert_eq!(actual, expected, "{input:?}, {mode:?}, comments={comments}");
                }
            }
        }
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn dom_event_reader_matches_both_stores() {
    let input = r#"<r xmlns="urn:default" xmlns:p="urn:p"><p:e xmlns="" p:a="&amp;"/></r>"#;
    let mutable = Document::parse(StringEventReader::from_str(input)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(input)).unwrap();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let options = CanonicalizationEngine::builder().mode(mode).build();
        let expected = options.collect_document(&mutable);
        assert_eq!(options.collect_document(&read_only), expected);
        assert_eq!(
            options.collect_reader(&mut mutable.events()).unwrap(),
            expected
        );
        assert_eq!(
            options.collect_reader(&mut read_only.events()).unwrap(),
            expected
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn read_reader_and_writer_match_document() {
    use exemel::stream::adapters::IoEventReader;
    use std::io::{self, Cursor, Write};

    struct PartialWriter(Vec<u8>);
    impl Write for PartialWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let count = buf.len().min(3);
            self.0.extend_from_slice(&buf[..count]);
            Ok(count)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let input = format!(
        "<r xmlns=\"urn:a\" attr=\"{}\"><e xmlns=\"\">{}{}</e></r>",
        "&amp;".repeat(3000),
        "α&lt;&amp;".repeat(5000),
        "z".repeat(4096)
    );
    let options = CanonicalizationEngine::builder().build();
    let expected =
        options.collect_document(&Document::parse(StringEventReader::from_str(&input)).unwrap());
    let mut writer = PartialWriter(Vec::new());
    options
        .write_reader(
            &mut IoEventReader::from_reader(Cursor::new(input.as_bytes())),
            &mut writer,
        )
        .unwrap();
    assert_eq!(writer.0, expected.as_bytes());

    let error = options
        .write_reader(
            &mut StringEventReader::from_str("<r/>"),
            &mut crate::io_failure::FailingWrite::new(io::ErrorKind::Other, "write failed"),
        )
        .unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::Write);
    assert_eq!(error.write_error().unwrap().to_string(), "write failed");
    assert_eq!(Error::source(&error).unwrap().to_string(), "write failed");
    let converted = exemel::Error::from(error);
    assert_eq!(
        converted.context(),
        Some("canonical output failed: write failed")
    );
}

#[test]
fn owned_output_can_be_delivered_partially_before_advancing() {
    let input = format!("<r>{}</r>", "α&lt;&amp;".repeat(8000));
    let options = CanonicalizationEngine::builder().build();
    let expected =
        options.collect_document(&Document::parse(StringEventReader::from_str(&input)).unwrap());
    let mut output = Vec::new();
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    let mut operation = options.canonicalize(&document, crate::support::memory());
    assert_eq!(drain_operation(&mut operation, &mut output), None);
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn canonicalizer_owned_output_supports_caller_partial_writes() {
    use std::io::{self, Write};

    struct PartialWriter(Vec<u8>);
    impl Write for PartialWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let count = buf.len().min(2);
            self.0.extend_from_slice(&buf[..count]);
            Ok(count)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let input = format!("<r>{}</r>", "α&lt;&amp;".repeat(1000));
    let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
    let mut canonicalizer = CanonicalizationEngine::builder()
        .build()
        .canonicalize(&doc, crate::support::memory());
    let mut writer = PartialWriter(Vec::new());
    while let Some(mut bytes) = canonicalizer.next().transpose().unwrap() {
        while !bytes.is_empty() {
            let count = writer.write(bytes.first_slice()).unwrap();
            assert!(count > 0 && count <= 2);
            bytes.advance(count);
        }
    }
    assert_eq!(
        writer.0,
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc)
            .as_bytes()
    );
}

#[test]
fn dropping_an_unfinished_event_guard_is_terminal() {
    let input = format!("<r>{}</r>", "a".repeat(6000));
    let mut reader = StringEventReader::from_str(&input);
    let mut engine = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(crate::support::memory());
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::Text(_)) {
            let mut guard = engine.push(&event).unwrap();
            assert!(matches!(
                guard.next().transpose().unwrap(),
                Some(bytes) if !bytes.is_empty()
            ));
            drop(guard);
            let replacement = XmlEvent::text("other");
            engine.push(&replacement).unwrap_err();
            assert!(engine.finish().is_err());
            return;
        }
        append_event(&mut engine, &event, &mut Vec::new());
    }
    panic!("reader did not yield the text event");
}

#[test]
fn push_canonicalizer_preserves_code_point_split_at_chunk_boundary() {
    let text = format!("{}é{}", "x".repeat(1023), "y".repeat(5000));
    let input = format!("<r>{text}</r>");
    let expected = format!("<r>{text}</r>");
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    let output = drain_document(&document, &CanonicalizationEngine::builder().build());
    assert_eq!(output, expected.as_bytes());
}

fn append_event(engine: &mut EventCanonicalizer, event: &XmlEvent<'_, '_>, output: &mut Vec<u8>) {
    let mut operation = engine.push(event).unwrap();
    assert_eq!(drain_operation(&mut operation, output), None);
}

#[test]
fn push_canonicalizer_handles_misc_markup_and_whitespace_around_root() {
    let mut reader = StringEventReader::from_str("<r/>");
    let mut engine = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .canonicalize_events(crate::support::memory());
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::StartElement { .. }) {
            append_event(&mut engine, &XmlEvent::text(" \n"), &mut output);
            append_event(
                &mut engine,
                &XmlEvent::new(EventKind::Comment("before")),
                &mut output,
            );
            append_event(
                &mut engine,
                &XmlEvent::new(EventKind::ProcessingInstruction {
                    target: "pre",
                    data: "",
                }),
                &mut output,
            );
        } else if matches!(event.kind(), EventKind::EndDocument) {
            append_event(&mut engine, &XmlEvent::text("\n "), &mut output);
            append_event(
                &mut engine,
                &XmlEvent::new(EventKind::Comment("after")),
                &mut output,
            );
            append_event(
                &mut engine,
                &XmlEvent::new(EventKind::ProcessingInstruction {
                    target: "post",
                    data: "data",
                }),
                &mut output,
            );
        }
        append_event(&mut engine, &event, &mut output);
    }
    engine.finish().unwrap();
    assert_eq!(
        output,
        b"<!--before-->\n<?pre?>\n<r></r>\n<!--after-->\n<?post data?>"
    );
}

#[test]
fn push_canonicalizer_rejects_mismatched_end_element() {
    let mut reader = StringEventReader::from_str("<r><child/></r>");
    let mut engine = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(crate::support::memory());
    let mut seen_root = false;
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if let EventKind::StartElement { name, .. } = event.kind() {
            if seen_root {
                let mismatched = XmlEvent::end_element(name);
                let mut operation = engine.push(&mismatched).unwrap();
                let error = operation.next().transpose().unwrap_err();
                assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
                assert!(Error::source(&error).is_none());
                assert_eq!(
                    error.invalid_event_message(),
                    Some("mismatched end element")
                );
                assert!(operation.next().is_none());
                drop(operation);
                assert_eq!(
                    engine.push(&mismatched).unwrap_err().to_string(),
                    error.to_string()
                );
                assert_eq!(
                    engine
                        .push_many(iter::once(&mismatched))
                        .unwrap_err()
                        .to_string(),
                    error.to_string()
                );
                assert_eq!(engine.finish().unwrap_err().to_string(), error.to_string());
                return;
            }
            seen_root = true;
        }
        append_event(&mut engine, &XmlEvent::new(event.kind()), &mut output);
    }
    panic!("a child end event should be rejected at the parent frame");
}

#[test]
fn push_canonicalizer_rejects_incompatible_element_name_sources() {
    use exemel::model::{EventKind, XmlName};

    for different_native_source in [false, true] {
        let mut root = StringEventReader::from_str("<p:r xmlns:p='urn:r'/>");
        let mut engine = CanonicalizationEngine::builder()
            .build()
            .canonicalize_events(crate::support::memory());
        let mut output = Vec::new();
        for _ in 0..2 {
            let event = root.next_event().unwrap().unwrap();
            append_event(&mut engine, &event, &mut output);
        }
        let close = XmlEvent::end_element(XmlName {
            prefix: Some("p"),
            local: "r",
            namespace: Some("urn:r"),
        });
        let mut child = StringEventReader::from_str("<q:child xmlns:q='urn:q'/>");
        assert!(matches!(
            child.next_event().unwrap().unwrap().kind(),
            EventKind::StartDocument { .. }
        ));
        let child = child.next_event().unwrap().unwrap();
        let event = if different_native_source {
            &child
        } else {
            &close
        };
        let mut operation = engine.push(event).unwrap();
        let error = operation.next().transpose().unwrap_err();
        assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
        assert_eq!(
            error.invalid_event_message(),
            Some("incompatible event name source")
        );
        assert!(operation.next().is_none());
        drop(operation);
        assert_eq!(
            engine.push(&close).unwrap_err().to_string(),
            error.to_string()
        );
        assert_eq!(
            engine
                .push_many(iter::once(&close))
                .unwrap_err()
                .to_string(),
            error.to_string()
        );
        assert_eq!(engine.finish().unwrap_err().to_string(), error.to_string());
    }
}

#[test]
fn push_canonicalizer_allows_constructed_events_without_element_names() {
    use exemel::model::EventKind;

    let mut root = StringEventReader::from_str("<r/>");
    let mut engine = CanonicalizationEngine::builder()
        .comments(true)
        .build()
        .canonicalize_events(crate::support::memory());
    let mut output = Vec::new();
    for _ in 0..2 {
        let event = root.next_event().unwrap().unwrap();
        append_event(&mut engine, &event, &mut output);
    }
    for event in [
        EventKind::Text("value"),
        EventKind::Comment("note"),
        EventKind::ProcessingInstruction {
            target: "pi",
            data: "data",
        },
    ] {
        append_event(&mut engine, &XmlEvent::new(event), &mut output);
    }
    let event = root.next_event().unwrap().unwrap();
    assert!(matches!(event.kind(), EventKind::EndElement { .. }));
    append_event(&mut engine, &event, &mut output);
    append_event(
        &mut engine,
        &XmlEvent::new(EventKind::EndDocument),
        &mut output,
    );
    engine.finish().unwrap();
    assert_eq!(output, b"<r>value<!--note--><?pi data?></r>");
}

#[test]
fn malformed_events_and_incomplete_documents_are_rejected() {
    let options = CanonicalizationEngine::builder().build();
    let engine = options.canonicalize_events(crate::support::memory());
    assert!(engine.finish().is_err());
    for event in [
        XmlEvent::new(EventKind::Comment("too early")),
        XmlEvent::new(EventKind::ProcessingInstruction {
            target: "early",
            data: "",
        }),
        XmlEvent::new(EventKind::EndDocument),
    ] {
        let mut engine = options.canonicalize_events(crate::support::memory());
        let mut operation = engine.push(&event).unwrap();
        let error = operation.next().transpose().unwrap_err();
        assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
        assert_eq!(error.invalid_event_message(), Some("unexpected XML event"));
        assert_eq!(
            error.to_string(),
            "invalid XML event stream: unexpected XML event"
        );
        drop(operation);
        engine.push(&event).unwrap_err();
        assert!(engine.finish().is_err());
    }
    let mut reader = StringEventReader::from_str("<r/>");
    let start = reader.next_event().unwrap().unwrap();
    let mut engine = options.canonicalize_events(crate::support::memory());
    append_event(&mut engine, &start, &mut Vec::new());
    assert!(engine.finish().is_err());
    let error = options
        .collect_reader(&mut StringEventReader::from_str("<r>"))
        .unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
    assert_eq!(error.to_string(), error.read_error().unwrap().to_string());

    let mut reader = StringEventReader::from_str("<r>contents</r>");
    let mut engine = options.canonicalize_events(crate::support::memory());
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(event.kind(), EventKind::EndElement { .. }) {
            let end = XmlEvent::new(EventKind::EndDocument);
            let mut operation = engine.push(&end).unwrap();
            assert_eq!(
                operation.next().transpose().unwrap_err().kind(),
                CanonicalizerErrorKind::InvalidEvent
            );
            break;
        }
        append_event(&mut engine, &event, &mut Vec::new());
    }
    assert!(engine.finish().is_err());
    let mut engine = options.canonicalize_events(crate::support::memory());
    append_event(&mut engine, &start, &mut Vec::new());
    let entity = XmlEvent::new(EventKind::EntityReference("unknown"));
    let mut operation = engine.push(&entity).unwrap();
    assert_eq!(
        operation
            .next()
            .transpose()
            .unwrap_err()
            .invalid_event_message(),
        Some("unexpanded entity reference")
    );
}

#[test]
fn an_event_too_large_for_the_output_chunk_reports_its_validation_error() {
    let options = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(1).unwrap())
        .build();
    let mut engine = options.canonicalize_events(crate::support::memory());
    let end = XmlEvent::end_element(XmlName::new("r"));
    let mut operation = engine.push(&end).unwrap();
    let error = operation.next().unwrap().unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
    assert_eq!(error.invalid_event_message(), Some("unexpected XML event"));
    assert!(operation.next().is_none());
    drop(operation);
    let again = engine.push(&end).unwrap_err();
    assert_eq!(again.invalid_event_message(), Some("unexpected XML event"));
}

#[test]
fn source_conversions_preserve_causes_and_messages() {
    struct RejectingFormat;

    impl fmt::Write for RejectingFormat {
        fn write_str(&mut self, _: &str) -> fmt::Result {
            Err(fmt::Error)
        }
    }

    let read = exemel::Error::malformed_tag(Position::new(7, 2, 3));
    let expected = read.to_string();
    let error = CanonicalizerError::from(read);
    assert!(fmt::write(&mut RejectingFormat, format_args!("{error}")).is_err());
    assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
    assert_eq!(error.read_error().unwrap().to_string(), expected);
    assert_eq!(error.to_string(), expected);
    assert!(Error::source(&error).is_none());
    assert!(error.utf8_error().is_none());
    assert!(error.invalid_event_message().is_none());
    #[cfg(feature = "std")]
    assert!(error.write_error().is_none());

    let utf8 = String::from_utf8(vec![0xff]).unwrap_err();
    let expected = utf8.to_string();
    let error = CanonicalizerError::from(utf8);
    assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidUtf8);
    assert_eq!(error.utf8_error().unwrap().to_string(), expected);
    assert_eq!(error.to_string(), "invalid canonical UTF-8");
    assert_eq!(Error::source(&error).unwrap().to_string(), expected);
    assert!(error.read_error().is_none());
    assert!(error.invalid_event_message().is_none());

    #[cfg(feature = "std")]
    {
        let write = io::Error::new(io::ErrorKind::BrokenPipe, "closed");
        let error = CanonicalizerError::from(write);
        assert_eq!(error.kind(), CanonicalizerErrorKind::Write);
        assert_eq!(error.category(), ErrorCategory::Io);
        assert_eq!(
            error.write_error().unwrap().kind(),
            io::ErrorKind::BrokenPipe
        );
        assert_eq!(error.to_string(), "canonical output failed");
        assert_eq!(Error::source(&error).unwrap().to_string(), "closed");
    }
}

#[test]
fn w3c_whole_document_cases_match_tree_path() {
    use exemel::dom::{Document, DocumentLoadOptions, LoadRequest};

    for case in exemel_test_corpus::c14n_cases().unwrap() {
        let mode = match case.mode.as_str() {
            "c14n10" => CanonicalizationMode::InclusiveXml10,
            "c14n11" => CanonicalizationMode::InclusiveXml11,
            "exclusive" => CanonicalizationMode::Exclusive,
            _ => continue,
        };
        let options = CanonicalizationEngine::builder()
            .mode(mode)
            .comments(case.comments)
            .build();
        let document = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &case.input,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                Some(&mut |request| match request {
                    LoadRequest::Resource(request) => {
                        request.unavailable();
                        Ok(())
                    }
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => {
                        panic!("inclusion is disabled for canonicalization fixtures")
                    }
                    _ => panic!("unexpected future API variant"),
                }),
            )
        }
        .unwrap();
        let actual = options
            .collect_reader(&mut StringEventReader::from_str(&case.input))
            .unwrap();
        assert_eq!(
            actual,
            options.collect_document(&document),
            "W3C case: {}",
            case.name
        );
        assert_eq!(
            drain_document(&document, &options),
            actual.as_bytes(),
            "resumable W3C case: {}",
            case.name
        );
    }
}

use crate::c14n_collected::CollectCanonicalization as _;

#[cfg(feature = "c14n")]
#[test]
fn canonicalization_events_remain_available_without_byte_adapters() {
    use exemel::c14n::CanonicalizationEngine;

    let engine = CanonicalizationEngine::builder().build();
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut canonicalizer = engine.canonicalize_events(&memory);
    let mut reader = StringEventReader::from_str("<r><item id='é😀'/></r>");
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        for chunk in canonicalizer.push(&event.unwrap()).unwrap() {
            chunk
                .unwrap()
                .consume_all_slices(|slice| output.extend_from_slice(slice));
        }
    }
    canonicalizer.finish().unwrap();
    assert_eq!(output, "<r><item id=\"é😀\"></item></r>".as_bytes());
}
