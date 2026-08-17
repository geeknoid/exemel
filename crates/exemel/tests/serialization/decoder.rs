//! Push decoder sessions, document checks, and sticky failures.
#![expect(clippy::unwrap_used, reason = "contract assertions and local fixtures")]
#![allow(clippy::panic, reason = "the lint fires only with some Cargo features")]

#[cfg(feature = "derive")]
use core::ptr;
use exemel::Position;
use exemel::model::XmlName;
#[cfg(feature = "derive")]
use exemel::model::{EventKind, XmlEvent};
use exemel::serialization;
#[cfg(feature = "derive")]
use exemel::serialization::{Context, FromXmlEvents, ToXmlEvents};
use exemel::serialization::{Error, Limits};
#[cfg(feature = "derive")]
use exemel::stream::ReaderOptions;
#[cfg(feature = "derive")]
use exemel::stream::{ByteReader, ReaderItem};

#[cfg(feature = "derive")]
use crate::support::{Child, Namespaced, encode, end, feed, start};

#[test]
fn typed_sessions_accept_parser_and_application_failures_and_keep_the_first() {
    use serialization::{
        FromXmlEvents, FromXmlEventsBorrowed,
        projection::{Options, Projection},
    };
    let limits = Limits::default();
    let path = [XmlName::new("root")];
    let options = Options::default();
    let parser =
        exemel::Error::unexpected_eof(Position::START).with_context("original parser failure");
    macro_rules! check {
        ($session:expr) => {
            let mut session = $session;
            session.fail(parser.clone());
            session.fail(Error::mapping("later application failure"));
            assert!(matches!(session.finish().unwrap_err().cause(), Error::Parse(error) if error == &parser));
            let mut session = $session;
            session.fail(Error::mapping("original application failure"));
            session.fail(parser.clone());
            assert!(matches!(session.finish().unwrap_err().cause(), Error::Mapping(message) if message == "original application failure"));
        };
    }
    check!(u32::decoder());
    check!(u32::element_decoder());
    check!(<&str>::borrowed_decoder(limits));
    check!(Projection::<u32>::new(&path).events(&options));
}

#[cfg(feature = "derive")]
#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
#[xml(rename = "person", deny_unknown)]
struct Person {
    #[xml(attribute)]
    id: u32,
    name: String,
    child: Vec<Child>,
    note: Option<String>,
}

#[cfg(feature = "derive")]
#[test]
fn every_byte_split_empty_chunks_and_nested_state_round_trip() {
    let xml = b"<person id='4'><name>A<![CDATA[da]]>&amp;B</name><child>x</child><child>y</child><note>z</note></person>";
    for split in 0..=xml.len() {
        let mut reader = ByteReader::new();
        let mut decoder = Person::decoder();
        for chunk in [&xml[..split], &[], &xml[split..]] {
            feed(&mut reader.push(chunk).unwrap(), &mut decoder);
        }
        assert!(!decoder.is_complete(), "root end is not source EOF");
        feed(&mut reader.finish().unwrap(), &mut decoder);
        let value = decoder.finish().unwrap();
        assert_eq!(value.id, 4);
        assert_eq!(value.name, "Ada&B");
        assert_eq!(
            value.child,
            vec![Child { text: "x".into() }, Child { text: "y".into() }]
        );
        assert_eq!(value.note.as_deref(), Some("z"));
        let output = encode(&value, XmlName::new("ignored"));
        let mut reader = ByteReader::new();
        let mut decoder = Person::decoder();
        feed(&mut reader.push(&output).unwrap(), &mut decoder);
        feed(&mut reader.finish().unwrap(), &mut decoder);
        assert_eq!(decoder.finish().unwrap(), value);
    }
}

#[cfg(feature = "derive")]
#[test]
fn element_mode_ignores_container_name_but_document_mode_checks_it() {
    let opening = XmlEvent::new(start("child"));
    let closing = XmlEvent::new(end("child"));
    let mut element = Child::element_decoder();
    element.push(&opening).unwrap();
    element.push(&XmlEvent::text("nested")).unwrap();
    element.push(&closing).unwrap();
    assert!(element.is_complete());
    assert_eq!(element.finish().unwrap().text, "nested");
    let mut document = Child::decoder();
    document
        .push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        }))
        .unwrap();
    assert!(document.push(&opening).is_err());
    document.finish().unwrap_err();

    let wrong_namespace = XmlEvent::start_element(XmlName {
        local: "root",
        namespace: Some("urn:wrong"),
        prefix: None,
    });
    let mut document = Namespaced::decoder();
    document
        .push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        }))
        .unwrap();
    assert!(matches!(
        document.push(&wrong_namespace),
        Err(Error::Mapping(message)) if message == "unexpected root element"
    ));

    // Without a namespace constraint, preserve the mapping's namespace-agnostic root behavior.
    let mut reader = ByteReader::new();
    let mut document = Child::decoder();
    feed(
        &mut reader
            .push("<not-child xmlns='urn:any'>text</not-child>")
            .unwrap(),
        &mut document,
    );
    feed(&mut reader.finish().unwrap(), &mut document);
    assert_eq!(document.finish().unwrap().text, "text");
}

#[cfg(feature = "derive")]
#[test]
fn event_shape_failures_are_sticky_and_incomplete_streams_fail() {
    let opening = start("not-child");
    let closing = end("not-child");
    let wrong = end("wrong");
    let marker = EventKind::StartDocument { declaration: None };
    for events in [
        vec![],
        vec![marker.clone()],
        vec![opening.clone(), closing.clone()],
        vec![marker.clone(), opening.clone()],
        vec![marker.clone(), opening.clone(), closing.clone()],
        vec![marker.clone(), opening.clone(), wrong],
        vec![marker.clone(), marker.clone()],
        vec![
            marker.clone(),
            opening.clone(),
            closing.clone(),
            opening.clone(),
        ],
        vec![
            marker.clone(),
            opening.clone(),
            closing.clone(),
            EventKind::EndDocument,
            EventKind::EndDocument,
        ],
        vec![
            marker.clone(),
            opening.clone(),
            closing.clone(),
            EventKind::Text("stray"),
        ],
        vec![
            marker.clone(),
            opening.clone(),
            closing.clone(),
            EventKind::CData(" "),
        ],
    ] {
        let mut decoder = Child::decoder();
        let mut first = None;
        for event in events {
            if let Err(error) = decoder.push(&XmlEvent::new(event)) {
                let original = *first.get_or_insert_with(|| ptr::from_ref(error));
                assert_eq!(ptr::from_ref(error), original);
            }
        }
        decoder.finish().unwrap_err();
    }
    let mut decoder = Child::decoder();
    for event in [marker, opening, closing, EventKind::EndDocument] {
        decoder.push(&XmlEvent::new(event)).unwrap();
    }
    assert!(decoder.is_complete());
    assert_eq!(decoder.finish().unwrap().text, "");
}

#[cfg(feature = "derive")]
#[derive(FromXmlEvents, Debug)]
#[xml(deny_unknown)]
struct Fallback {
    value: Option<u32>,
}

#[cfg(feature = "derive")]
#[test]
fn fallback_duplicates_unknowns_and_original_scalar_errors() {
    for (xml, expected) in [("<r value='7'/>", Some(7)), ("<r/>", None)] {
        let mut decoder = Fallback::decoder();
        let mut reader = ByteReader::new();
        feed(&mut reader.push(xml).unwrap(), &mut decoder);
        feed(&mut reader.finish().unwrap(), &mut decoder);
        assert_eq!(decoder.finish().unwrap().value, expected);
    }
    for (xml, kind) in [
        ("<r><value>1</value><value>2</value></r>", "duplicate"),
        ("<r value='7'><value>9</value></r>", "duplicate"),
        (
            "<r value='not-an-integer'><value>9</value></r>",
            "duplicate",
        ),
        ("<r other='1'/>", "unknown"),
        ("<r><other/></r>", "unknown"),
        ("<r><value>bad</value></r>", "value"),
    ] {
        let mut decoder = Fallback::decoder();
        let mut reader = ByteReader::new();
        let mut items = reader.push(xml).unwrap();
        while let Some(item) = items.next_item() {
            if let ReaderItem::Event(event) = item.unwrap() {
                let _ = decoder.push(&event);
            }
        }
        let error = decoder.finish().unwrap_err();
        match (kind, error.cause()) {
            ("duplicate", Error::DuplicateField(field)) => assert_eq!(field, "value"),
            ("unknown", Error::Mapping(_) | Error::UnknownField(_)) => {}
            ("value", Error::InvalidValue { source, .. }) => {
                assert!(source.is_invalid_integer());
            }
            (_, error) => panic!("{error}"),
        }
    }
}

#[cfg(feature = "derive")]
#[test]
fn handwritten_mapping_cannot_complete_before_the_root_end() {
    struct Early;
    impl FromXmlEvents for Early {
        fn element_state() -> impl serialization::ElementState<Self> {
            serialization::PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(Some(Self)))
        }
    }
    let opening = XmlEvent::new(start("root"));
    let mut decoder = Early::decoder();
    decoder
        .push(&XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        }))
        .unwrap();
    assert!(matches!(
        decoder.push(&opening),
        Err(Error::Mapping(message)) if message == "mapping completed at an invalid depth"
    ));
    assert!(matches!(decoder.finish(), Err(Error::Mapping(_))));
}

#[cfg(feature = "derive")]
#[test]
fn source_error_after_root_end_is_not_mapping_success() {
    let mut reader = ByteReader::new();
    let mut decoder = Child::decoder();
    feed(&mut reader.push("<not-child/>").unwrap(), &mut decoder);
    let mut items = reader.push("<").unwrap();
    while let Some(item) = items.next_item() {
        match item {
            Ok(ReaderItem::Event(event)) => {
                let _ = decoder.push(&event);
            }
            Err(error) => decoder.fail(error),
            Ok(ReaderItem::Resource(_)) => panic!("unexpected resource"),
        }
    }
    drop(items);
    match reader.finish() {
        Ok(mut items) => {
            while let Some(item) = items.next_item() {
                match item {
                    Ok(ReaderItem::Event(event)) => {
                        let _ = decoder.push(&event);
                    }
                    Err(error) => decoder.fail(error),
                    Ok(ReaderItem::Resource(_)) => panic!("unexpected resource"),
                }
            }
        }
        Err(error) => decoder.fail(error),
    }
    assert!(matches!(decoder.finish(), Err(Error::Parse(_))));
}

#[cfg(feature = "derive")]
#[test]
fn resource_pause_resumes_the_same_typed_decoder() {
    let mut reader = ByteReader::with_resource_requests(&ReaderOptions::default());
    let mut decoder = Child::decoder();
    let mut requests = 0;
    let mut items = reader
        .push("<!DOCTYPE not-child SYSTEM 'mapping.dtd'><not-child>before&part;after</not-child>")
        .unwrap();
    while let Some(item) = items.next_item() {
        match item.unwrap() {
            ReaderItem::Event(event) => decoder.push(&event).unwrap(),
            ReaderItem::Resource(request) => {
                assert!(!decoder.is_complete());
                match request.system_id() {
                    "mapping.dtd" => request.provide("<!ENTITY part SYSTEM 'value.ent'>"),
                    "value.ent" => request.provide("middle"),
                    _ => panic!("unexpected request"),
                }
                requests += 1;
            }
        }
    }
    drop(items);
    feed(&mut reader.finish().unwrap(), &mut decoder);
    assert_eq!(requests, 2);
    assert_eq!(decoder.finish().unwrap().text, "beforemiddleafter");
}

#[test]
fn named_decoder_constructors_keep_document_and_subtree_framing_distinct() {
    use exemel::stream::adapters::StringEventReader;

    use exemel::model::EventKind;
    use exemel::serialization::{Decoder, FromXmlEvents, Limits};
    let mut document = Decoder::from_document_state(u32::element_state(), Limits::default());
    let mut subtree = Decoder::from_subtree_state(u32::element_state(), Limits::default());
    let mut missing_markers = Decoder::from_document_state(u32::element_state(), Limits::default());
    let mut reader = StringEventReader::from_str("<number>42</number>");
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        document.push(&event).unwrap();
        if !matches!(
            event.kind(),
            EventKind::StartDocument { .. } | EventKind::EndDocument
        ) {
            subtree.push(&event).unwrap();
            let _ = missing_markers.push(&event);
        }
    }
    assert_eq!(document.finish().unwrap(), 42);
    assert_eq!(subtree.finish().unwrap(), 42);
    missing_markers.finish().unwrap_err();
}
