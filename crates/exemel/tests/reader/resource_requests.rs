//! Resource requests, replies, cancellation, and source metadata for byte and pull readers.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "reader request regressions"
)]

use crate::owned_events::OwnedEvent;
use core::fmt;
use core::mem;

use core::error;
use core::ptr;
use exemel::model::{DeclaredIdAttribute, EventKind, XmlEvent};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions, ResourceRequest};
use exemel::{Error, ErrorCategory, Position};

const XML: &[u8] = b"<!DOCTYPE r SYSTEM 'main.dtd'><r>&external;&external;</r>";

#[test]
fn entity_origins_survive_byte_operations_and_erased_pull_readers() {
    const URI: &str = "https://example.test/entities/part.xml";
    const INPUT: &str = "<!DOCTYPE r [<!ENTITY part SYSTEM \
        'https://example.test/entities/part.xml'>]><r>&part;<tail/></r>";
    const CONTENT: &str = "<external/><?inside data?>";

    fn drain_origins<B: AsRef<[u8]>>(
        operation: &mut ReaderItems<'_, B>,
        origins: &mut Vec<(String, Option<String>)>,
    ) {
        while let Some(item) = operation.next_item() {
            let name = match item.unwrap() {
                ReaderItem::Event(event) => match event.kind() {
                    EventKind::StartElement { name, .. } => Some(name.local.to_owned()),
                    EventKind::ProcessingInstruction { target, .. } => Some((*target).to_owned()),
                    _ => None,
                },
                ReaderItem::Resource(request) => {
                    assert_eq!(request.system_id(), URI);
                    request.provide(CONTENT);
                    None
                }
            };
            if let Some(name) = name {
                origins.push((
                    name,
                    operation
                        .event_origin()
                        .map(|origin| origin.base_uri().to_owned()),
                ));
            }
        }
    }

    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut origins = Vec::new();
    drain_origins(&mut reader.push(INPUT.as_bytes()).unwrap(), &mut origins);
    drain_origins(&mut reader.finish().unwrap(), &mut origins);
    assert_eq!(
        origins,
        [
            ("r".into(), None),
            ("external".into(), Some(URI.into())),
            ("inside".into(), Some(URI.into())),
            ("tail".into(), None),
        ]
    );

    #[cfg(feature = "std")]
    {
        fn pull_origins<'a>(mut reader: impl EventReader<'a>) -> Vec<(String, Option<String>)> {
            let mut origins = Vec::new();
            loop {
                let Some(event) = reader.next_event_with_resources(None, &mut |request| {
                    assert_eq!(request.system_id(), URI);
                    request.provide(CONTENT);
                    Ok(())
                }) else {
                    break;
                };
                let event = event.unwrap();
                let name = match event.kind() {
                    EventKind::StartElement { name, .. } => Some(name.local.to_owned()),
                    EventKind::ProcessingInstruction { target, .. } => Some((*target).to_owned()),
                    _ => None,
                };
                drop(event);
                if let Some(name) = name {
                    origins.push((
                        name,
                        reader
                            .event_origin()
                            .map(|origin| origin.base_uri().to_owned()),
                    ));
                }
            }
            origins
        }

        let mut reader = IoEventReader::from_reader(INPUT.as_bytes());
        let reader: &mut dyn EventReader<'_> = &mut reader;
        assert_eq!(pull_origins(reader), origins);
    }
}

fn drain<B: AsRef<[u8]>>(
    operation: &mut ReaderItems<'_, B>,
    requests: &mut Vec<String>,
    text: &mut String,
) {
    while let Some(step) = operation.next_item() {
        match step.unwrap() {
            ReaderItem::Event(event) => {
                if let EventKind::Text(value) = event.kind() {
                    text.push_str(value);
                }
            }
            ReaderItem::Resource(request) => {
                requests.push(request.system_id().to_string());
                assert!(request.public_id().is_none());
                match request.system_id() {
                    "main.dtd" => request.provide("<!ENTITY % nested SYSTEM 'nested.dtd'>%nested;"),
                    "nested.dtd" => request.provide("<!ENTITY external SYSTEM 'text.ent'>"),
                    "text.ent" => request.provide("resolved"),
                    other => panic!("unexpected resource {other}"),
                }
            }
        }
    }
}

#[test]
fn nested_resources_are_cached_across_every_input_split() {
    for split in 0..=XML.len() {
        let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
        let mut requests = Vec::new();
        let mut text = String::new();
        drain(
            &mut reader.push(&XML[..split]).unwrap(),
            &mut requests,
            &mut text,
        );
        drain(
            &mut reader.push(&XML[split..]).unwrap(),
            &mut requests,
            &mut text,
        );
        drain(&mut reader.finish().unwrap(), &mut requests, &mut text);
        assert_eq!(
            requests,
            ["main.dtd", "nested.dtd", "text.ent"],
            "split {split}"
        );
        assert_eq!(text, "resolvedresolved");
    }
}

#[test]
fn unavailable_resource_resumes_once_without_repeating_the_request() {
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut requests = 0;
    {
        let mut operation = reader.push(XML).unwrap();
        while let Some(step) = operation.next_item() {
            if let ReaderItem::Resource(request) = step.unwrap() {
                assert_eq!(request.system_id(), "main.dtd");
                request.unavailable();
                requests += 1;
            }
        }
    }
    let mut operation = reader.finish().unwrap();
    while let Some(step) = operation.next_item() {
        assert!(matches!(step.unwrap(), ReaderItem::Event(_)));
    }
    assert_eq!(requests, 1);
}

#[test]
fn system_ids_are_normalized_before_the_request() {
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut requests = Vec::new();
    let mut operation = reader
        .push(b"<!DOCTYPE r SYSTEM 'HTTP://Example.ORG/%7emain.dtd'><r/>")
        .unwrap();
    while let Some(step) = operation.next_item() {
        if let ReaderItem::Resource(request) = step.unwrap() {
            requests.push(request.system_id().to_owned());
            request.provide("");
        }
    }
    drop(operation);
    let mut operation = reader.finish().unwrap();
    while let Some(step) = operation.next_item() {
        assert!(matches!(step.unwrap(), ReaderItem::Event(_)));
    }
    assert_eq!(requests, ["http://example.org/~main.dtd"]);
}

/// The public and system identifiers of the requests that reading `xml` yields, answering
/// `main.dtd` with `subset` and every other request with empty text, and whether the read fails.
fn requests_and_failure(xml: &[u8], subset: &str) -> (Vec<(Option<String>, String)>, bool) {
    fn drain<B: AsRef<[u8]>>(
        operation: &mut ReaderItems<'_, B>,
        subset: &str,
        requests: &mut Vec<(Option<String>, String)>,
    ) -> bool {
        while let Some(step) = operation.next_item() {
            match step {
                Ok(ReaderItem::Resource(request)) => {
                    let system_id = request.system_id().to_owned();
                    requests.push((request.public_id().map(str::to_owned), system_id.clone()));
                    request.provide(if system_id == "main.dtd" { subset } else { "" });
                }
                Ok(ReaderItem::Event(_)) => {}
                Err(_) => return true,
            }
        }
        false
    }
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut requests = Vec::new();
    let mut operation = reader.push(xml).unwrap();
    if drain(&mut operation, subset, &mut requests) {
        return (requests, true);
    }
    drop(operation);
    let mut operation = reader.finish().unwrap();
    let failed = drain(&mut operation, subset, &mut requests);
    (requests, failed)
}

#[test]
fn public_ids_are_normalized_before_the_request() {
    let (requests, failed) = requests_and_failure(
        b"<!DOCTYPE r PUBLIC ' -//A//DTD\r\n   Doc//EN  ' 'main.dtd'><r/>",
        "",
    );
    assert!(!failed);
    assert_eq!(
        requests,
        [(Some("-//A//DTD Doc//EN".to_owned()), "main.dtd".to_owned())]
    );
}

#[test]
fn an_external_subset_public_id_outside_pubid_char_is_not_requested() {
    let (requests, failed) = requests_and_failure(
        b"<!DOCTYPE r SYSTEM 'main.dtd'><r/>",
        "<!ENTITY % p PUBLIC 'x\u{202E}y' 'p.ent'>%p;",
    );
    assert!(failed);
    assert_eq!(requests, [(None, "main.dtd".to_owned())]);
}

#[test]
fn absolute_system_ids_lose_their_dot_segments_without_a_base_uri() {
    let (requests, failed) = requests_and_failure(
        b"<!DOCTYPE r SYSTEM 'http://good.example/dtds/../internal/x'><r/>",
        "",
    );
    assert!(!failed);
    assert_eq!(
        requests,
        [(None, "http://good.example/internal/x".to_owned())]
    );
}

#[derive(Debug)]
struct LoadingFailure;

impl fmt::Display for LoadingFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("loading failed")
    }
}

impl error::Error for LoadingFailure {}

#[test]
fn loading_failure_survives_later_push_finish_and_operation_drop() {
    use core::error::Error as _;
    let original = Error::unsupported_feature(Position::new(9, 3, 1)).with_source(LoadingFailure);
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    {
        let mut operation = reader.push(XML).unwrap();
        loop {
            match operation.next_item().unwrap().unwrap() {
                ReaderItem::Event(_) => {}
                ReaderItem::Resource(request) => {
                    assert_eq!(request.fail(original.clone()).unwrap_err(), original);
                    break;
                }
            }
        }
        assert_eq!(operation.next_item().unwrap().unwrap_err(), original);
        assert!(operation.next_item().is_none());
    };
    let saved = reader.failure().unwrap();
    assert_eq!(saved, &original);
    assert!(
        saved
            .source()
            .unwrap()
            .downcast_ref::<LoadingFailure>()
            .is_some()
    );
    assert!(ptr::eq(saved.source().unwrap(), original.source().unwrap()));
    assert_eq!(reader.push([]).unwrap_err(), original);
    assert_eq!(reader.finish().unwrap_err(), original);
}

#[test]
fn undrained_failed_request_keeps_its_cause_when_the_operation_is_dropped() {
    let original = Error::resource_limit(Position::new(17, 3, 8)).with_source(LoadingFailure);
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    {
        let mut operation = reader.push(XML).unwrap();
        loop {
            match operation.next_item().unwrap().unwrap() {
                ReaderItem::Event(_) => {}
                ReaderItem::Resource(request) => {
                    assert_eq!(request.fail(original.clone()).unwrap_err(), original);
                    break;
                }
            }
        }
    }
    assert_eq!(reader.failure(), Some(&original));
    assert_eq!(reader.finish().unwrap_err(), original);
}

#[test]
fn dropped_and_forgotten_requests_cancel_the_session() {
    for forget in [false, true] {
        let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
        {
            let mut operation = reader.push(XML).unwrap();
            loop {
                match operation.next_item().unwrap().unwrap() {
                    ReaderItem::Event(_) => {}
                    ReaderItem::Resource(request) => {
                        if forget {
                            mem::forget(request);
                        } else {
                            drop(request);
                        }
                        break;
                    }
                }
            }
            assert_eq!(
                operation.failure().unwrap().category(),
                ErrorCategory::Cancelled
            );
            assert_eq!(
                operation.next_item().unwrap().unwrap_err().category(),
                ErrorCategory::Cancelled
            );
            assert!(operation.next_item().is_none());
        };
        assert_eq!(
            reader.finish().unwrap_err().category(),
            ErrorCategory::Cancelled
        );
    }
}

const DOCUMENT: &str = "<!DOCTYPE r SYSTEM 'dtd/main.dtd'><r key='one'>&message;&message;</r>";

fn read_resources<'a>(mut reader: impl EventReader<'a>, base: Option<&str>) {
    let mut requests = Vec::new();
    let mut text = String::new();
    let mut ended = false;
    let mut handler = |request: ResourceRequest<'_>| {
        requests.push(request.system_id().to_owned());
        match request.system_id() {
            "https://example.test/docs/dtd/main.dtd" => request
                .provide("<!ENTITY % declarations SYSTEM 'nested/declarations.dtd'>%declarations;"),
            "https://example.test/docs/dtd/nested/declarations.dtd" => request.provide(
                "<!ATTLIST r key ID #REQUIRED>\
                 <!NOTATION jpg SYSTEM 'image/jpeg'>\
                 <!ENTITY logo SYSTEM 'logo.jpg' NDATA jpg>\
                 <!ENTITY message SYSTEM 'message.ent'>",
            ),
            "https://example.test/docs/dtd/nested/message.ent" => request.provide("hello"),
            other => panic!("unexpected resource {other}"),
        }
        Ok(())
    };
    while let Some(event) = reader.next_event_with_resources(base, &mut handler) {
        match event.unwrap().kind() {
            EventKind::Text(value) => text.push_str(value),
            EventKind::EndDocument => ended = true,
            _ => {}
        }
    }
    assert!(ended);
    assert_eq!(text, "hellohello");
    assert_eq!(
        requests,
        [
            "https://example.test/docs/dtd/main.dtd",
            "https://example.test/docs/dtd/nested/declarations.dtd",
            "https://example.test/docs/dtd/nested/message.ent",
        ]
    );
    let ids = reader.declared_id_attributes();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].element(), "r");
    assert_eq!(ids[0].attribute(), "key");
    let mut entities = Vec::new();
    reader.for_each_unparsed_entity(&mut |name, system_id| entities.push((name, system_id)));
    assert_eq!(
        entities,
        [("logo", "https://example.test/docs/dtd/nested/logo.jpg")]
    );
    assert!(reader.next_event().is_none());
}

#[test]
fn borrowed_readers_preserve_resources_metadata_and_source_precedence() {
    read_resources(
        StringEventReader::from_str_with_options(DOCUMENT, &ReaderOptions::default()),
        Some("https://example.test/docs/root.xml"),
    );
    read_resources(
        StringEventReader::from_str(DOCUMENT),
        Some("https://example.test/docs/root.xml"),
    );
    let mut reader =
        StringEventReader::from_str(DOCUMENT).with_base_uri("https://example.test/docs/root.xml");
    let mut erased: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(
        EventReader::base_uri(&erased),
        Some("https://example.test/docs/root.xml")
    );
    read_resources(&mut erased, Some("https://wrong.test/ignored.xml"));
    let mut events =
        StringEventReader::from_str(DOCUMENT).with_base_uri("https://example.test/docs/root.xml");
    let erased: &mut dyn EventReader<'_> = &mut events;
    read_resources(erased, Some("https://wrong.test/ignored.xml"));
}

fn check_failure<'a>(mut reader: impl EventReader<'a>, mode: u8) -> Error {
    let expected = Error::well_formedness(Position::START).with_context("callback failure");
    let mut requests = 0;
    let mut handler = |request: ResourceRequest<'_>| {
        requests += 1;
        match mode {
            0 => Err(expected.clone()),
            1 => request.fail(expected.clone()),
            2 => {
                let _ = request.fail(expected.clone());
                Ok(())
            }
            3 => {
                drop(request);
                Ok(())
            }
            4 => {
                mem::forget(request);
                Ok(())
            }
            _ => {
                request.provide("<!ENTITY message 'ok'>");
                Err(expected.clone())
            }
        }
    };
    let error = loop {
        match reader.next_event_with_resources(None, &mut handler) {
            Some(Ok(_)) => {}
            Some(Err(error)) => break error,
            None => panic!("callback failure must not look like success"),
        }
    };
    if matches!(mode, 3 | 4) {
        assert_eq!(error.category(), ErrorCategory::Cancelled);
    } else {
        assert_eq!(error.to_string(), expected.to_string());
        assert_eq!(error.context(), expected.context());
    }
    assert!(reader.next_event().is_none());
    assert!(
        reader
            .next_event_with_resources(None, &mut handler)
            .is_none()
    );
    assert_eq!(requests, 1);
    error
}

#[test]
fn borrowed_callback_failures_and_unanswered_requests_are_terminal() {
    for mode in 0..=5 {
        check_failure(StringEventReader::from_str(DOCUMENT), mode);
        let mut events = StringEventReader::from_str(DOCUMENT);
        check_failure(&mut events, mode);
        assert!(events.next_event().is_none());
    }
}

#[test]
fn unavailable_resources_are_answered_once() {
    let mut reader = StringEventReader::from_str("<!DOCTYPE r SYSTEM 'missing.dtd'><r/>");
    let mut requests = 0;
    while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
        requests += 1;
        assert_eq!(request.system_id(), "missing.dtd");
        request.unavailable();
        Ok(())
    }) {
        event.unwrap();
    }
    assert_eq!(requests, 1);
}

#[test]
fn declarations_in_parameter_literals_resolve_where_they_are_parsed() {
    let mut reader = StringEventReader::from_str(
        "<!DOCTYPE r [<!ENTITY % pe SYSTEM 'a/pe.dtd'>%pe;%included;]><r>&main;&other;</r>",
    );
    let mut requests = Vec::new();
    let mut text = String::new();
    let mut handler = |request: ResourceRequest<'_>| {
        requests.push(request.system_id().to_owned());
        match request.system_id() {
            "https://example.test/docs/a/pe.dtd" => request.provide(
                "<!ENTITY % ext SYSTEM '../b/ext.dtd'>\
                 <!ENTITY % included \"%ext;\">\
                 <!ENTITY % declare \"<!ENTITY other SYSTEM 'other.ent'>\">\
                 <!ENTITY % user SYSTEM '../c/user.dtd'>%user;",
            ),
            "https://example.test/docs/b/ext.dtd" => {
                request.provide("<!ENTITY main SYSTEM 'main.ent'>");
            }
            "https://example.test/docs/c/user.dtd" => request.provide("%declare;"),
            "https://example.test/docs/main.ent" => request.provide("M"),
            "https://example.test/docs/c/other.ent" => request.provide("O"),
            other => panic!("unexpected resource {other}"),
        }
        Ok(())
    };
    while let Some(event) =
        reader.next_event_with_resources(Some("https://example.test/docs/root.xml"), &mut handler)
    {
        if let EventKind::Text(value) = event.unwrap().kind() {
            text.push_str(value);
        }
    }
    assert_eq!(text, "MO");
    assert_eq!(requests.len(), 5);
}

#[test]
fn prepared_resource_iteration_matches_ordinary_events_and_errors() {
    let inputs = [
        "<r><child a='1'>caf\u{e9}&amp;</child></r>",
        "<!DOCTYPE r [<!ENTITY x '<child/>'>]><r>&x;</r>",
        "<r>\n<child",
        "<r>\n</wrong>",
        "<r>\u{1}</r>",
        "<r a='1' b='2'/>",
        "<r/><!DOCTYPE r SYSTEM 'late.dtd'>",
        "<r><child/></r>",
        "<r/><other/>",
        "<?xml version='1.0'?><!--before--><r><![CDATA[c]]><?inside data?><a/>&amp;text</r><!--after-->",
        "<r>one<![CDATA[two]]>three</r>",
        "<r xmlns:p='urn:p'><p:a p:n='value'/></r>",
        "",
    ];
    for options in [
        ReaderOptions::default(),
        ReaderOptions::default().with_max_document_size(8),
        ReaderOptions::default().with_max_depth(1),
        ReaderOptions::default().with_max_name_len(2),
        ReaderOptions::default().with_max_attributes_per_element(1),
        ReaderOptions::default().with_recover(true),
        ReaderOptions::default().with_coalesce_character_data(false),
        ReaderOptions::default().with_entity_references_as_events(true),
    ] {
        for input in inputs {
            let mut ordinary = StringEventReader::from_str_with_options(input, &options);
            let mut expected = Vec::new();
            while let Some(event) = ordinary.next_event() {
                expected.push(event.map(|event| OwnedEvent::capture(&event)));
            }
            let mut reader = StringEventReader::from_str_with_options(input, &options);
            let mut actual = Vec::new();
            while let Some(event) = reader.next_event_with_resources(None, &mut |_| {
                panic!("this input cannot request an external resource")
            }) {
                actual.push(event.map(|event| OwnedEvent::capture(&event)));
            }
            assert_eq!(actual, expected, "input: {input:?}, options: {options:?}");
            assert!(reader.next_event().is_none());
        }
    }
}

#[test]
fn resource_mode_does_not_restart_an_existing_reader() {
    let mut reader = StringEventReader::from_str(DOCUMENT);
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartDocument { .. })
    ));
    read_resources(reader, Some("https://example.test/docs/root.xml"));
}

#[test]
fn ordinary_native_reader_keeps_skipping_an_external_subset() {
    let mut reader = StringEventReader::from_str("<!DOCTYPE r SYSTEM 'absent.dtd'><r/>");
    while let Some(event) = reader.next_event() {
        event.unwrap();
    }
}

#[test]
fn custom_readers_need_no_resource_protocol() {
    struct CustomReader {
        called: bool,
    }
    impl EventReader<'static> for CustomReader {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.called = true;
            None
        }
    }
    let mut reader = CustomReader { called: false };
    let mut erased: &mut dyn EventReader<'static> = &mut reader;
    assert_eq!(
        EventReader::declared_id_attributes(&erased),
        [] as [DeclaredIdAttribute<'_>; 0]
    );
    EventReader::for_each_unparsed_entity(&erased, &mut |_, _| panic!("no entities"));
    assert_eq!(EventReader::base_uri(&erased), None);
    assert!(!EventReader::is_recovering(&erased));
    assert!(
        EventReader::next_event_with_resources(&mut erased, Some("ignored"), &mut |_| panic!(
            "custom reader cannot request"
        ))
        .is_none()
    );
    assert!(reader.called);
}

#[test]
fn string_adapter_pull_iteration_resumes_and_preserves_resource_failures() {
    let mut reader = StringEventReader::from_str("<r><c/></r>");
    reader.next_event().unwrap().unwrap();
    assert!(matches!(
        reader
            .next_event()
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartElement { .. })
    ));
    while let Some(event) = reader.next_event() {
        event.unwrap();
    }
    assert!(reader.next_event().is_none());

    let mut reader = StringEventReader::from_str(DOCUMENT);
    assert!(matches!(
        reader
            .next_event_with_resources(None, &mut |_| panic!("no requests before the DTD"))
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(EventKind::StartDocument { .. })
    ));
    assert!(
        reader
            .next_event()
            .unwrap()
            .unwrap_err()
            .is_well_formedness()
    );
    assert!(reader.next_event().is_none());
    assert!(
        reader
            .next_event_with_resources(None, &mut |_| panic!("already failed"))
            .is_none()
    );
}

#[test]
fn resource_mode_preserves_reader_limits() {
    let mut reader = StringEventReader::from_str_with_options(
        "<root/>",
        &ReaderOptions::default().with_max_document_size(1),
    );
    let error = reader
        .next_event_with_resources(None, &mut |_| panic!("no resources"))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert!(
        reader
            .next_event_with_resources(None, &mut |_| panic!("failed"))
            .is_none()
    );
}

#[cfg(feature = "std")]
mod io {
    use super::*;
    use std::io::{self, Read};
    use std::path;
    use std::path::Path;

    struct Chunks<'a> {
        bytes: &'a [u8],
        chunk: usize,
        interrupted: bool,
    }

    impl Read for Chunks<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.interrupted = !self.interrupted;
            if self.interrupted {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let count = self.chunk.min(buf.len()).min(self.bytes.len());
            buf[..count].copy_from_slice(&self.bytes[..count]);
            self.bytes = &self.bytes[count..];
            Ok(count)
        }
    }

    #[test]
    fn readers_resolve_resources_across_chunk_boundaries_and_interruptions() {
        for chunk in [1, 7, DOCUMENT.len()] {
            let source = || Chunks {
                bytes: DOCUMENT.as_bytes(),
                chunk,
                interrupted: false,
            };
            read_resources(
                IoEventReader::from_reader_with_options(source(), &ReaderOptions::default()),
                Some("https://example.test/docs/root.xml"),
            );
            read_resources(
                IoEventReader::from_reader(source()),
                Some("https://example.test/docs/root.xml"),
            );
        }
        let mut reader = IoEventReader::from_reader(DOCUMENT.as_bytes())
            .with_base_uri("https://example.test/docs/root.xml");
        assert!(matches!(
            reader
                .next_event()
                .as_ref()
                .map(|event| event.as_ref().unwrap().kind()),
            Some(EventKind::StartDocument { .. })
        ));
        read_resources(&mut reader, Some("https://wrong.test/ignored.xml"));
        let mut reader = IoEventReader::from_reader(DOCUMENT.as_bytes())
            .with_base_uri("https://example.test/docs/root.xml");
        let erased: &mut dyn EventReader<'static> = &mut reader;
        read_resources(erased, Some("https://wrong.test/ignored.xml"));
    }

    #[test]
    fn failures_are_sticky_and_adapters_remain_fused() {
        for mode in 0..=5 {
            let mut reader = IoEventReader::from_reader(DOCUMENT.as_bytes());
            let error = check_failure(&mut reader, mode);
            assert_eq!(reader.failure().unwrap().to_string(), error.to_string());
            let mut events = IoEventReader::from_reader(DOCUMENT.as_bytes());
            check_failure(&mut events, mode);
            assert!(events.next_event().is_none());
        }
    }

    #[test]
    fn callback_io_error_retains_its_original_source() {
        use std::error::Error as _;
        let mut reader = IoEventReader::from_reader(DOCUMENT.as_bytes());
        let error = loop {
            if let Some(Err(error)) = reader.next_event_with_resources(None, &mut |request| {
                let original = io::Error::new(io::ErrorKind::PermissionDenied, "resource denied");
                request.fail(Error::io(Position::START, &original).with_source(original))
            }) {
                break error;
            }
        };
        assert_eq!(
            error
                .source()
                .unwrap()
                .downcast_ref::<io::Error>()
                .unwrap()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(reader.failure().unwrap().source().is_some());
        assert!(reader.next_event().is_none());
    }

    #[test]
    fn file_constructors_preserve_absolute_encoded_source_uris() {
        let path = Path::new("tests/reader/resource_requests.rs");
        let expected = format!("file://{}", path::absolute(path).unwrap().display());
        assert_eq!(
            IoEventReader::from_file(path).unwrap().base_uri(),
            Some(expected.as_str())
        );
        assert_eq!(
            IoEventReader::from_file_with_options(path, &ReaderOptions::default())
                .unwrap()
                .base_uri(),
            Some(expected.as_str())
        );
        assert_eq!(
            IoEventReader::from_file(path)
                .unwrap()
                .with_base_uri("urn:explicit")
                .base_uri(),
            Some("urn:explicit")
        );
    }
}

#[test]
fn a_recovering_resource_session_ends_after_the_last_event() {
    let mut reader =
        ByteReader::with_resource_requests(&ReaderOptions::default().with_recover(true));
    let mut requests = Vec::new();
    let mut text = String::new();
    drain(&mut reader.push(XML).unwrap(), &mut requests, &mut text);
    let mut operation = reader.finish().unwrap();
    let mut ends = 0;
    while let Some(item) = operation.next_item() {
        match item.unwrap() {
            ReaderItem::Event(event) => {
                if let EventKind::Text(value) = event.kind() {
                    text.push_str(value);
                }
                ends += usize::from(matches!(event.kind(), EventKind::EndDocument));
            }
            ReaderItem::Resource(request) => panic!("unexpected resource {}", request.system_id()),
        }
    }
    assert!(operation.next_item().is_none());
    assert!(operation.failure().is_none());
    assert_eq!(ends, 1);
    assert_eq!(requests, ["main.dtd", "nested.dtd", "text.ent"]);
    assert_eq!(text, "resolvedresolved");
}
