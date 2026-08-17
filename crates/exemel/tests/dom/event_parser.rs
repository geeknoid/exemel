//! Building documents from pushed events with `EventParser`.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt as _};
use crate::support::RICH;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::EventParser;
use exemel::dom::ParserItem;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyEventParser;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::stream::adapters::EventReader;
use exemel::stream::adapters::StringEventReader;
use std::vec;

#[test]
fn finished_event_parser_preserves_the_declaration() {
    let mut reader = StringEventReader::from_str(RICH);
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    assert!(doc.declaration().is_some());
    assert_eq!(
        doc.local_name(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        Some("root")
    );
}

#[test]
fn builder_preserves_an_unresolved_attribute_prefix_lexically() {
    let mut doc = Document::new().unwrap();
    let mut source = Document::new().unwrap();
    source
        .append_element("item")
        .unwrap()
        .set_attribute_ns(None, Some("p"), "code", "7")
        .unwrap();
    doc.append_events(source.events()).unwrap();
    let item = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = doc.cursor_attributes(item).next().unwrap();
    assert_eq!(doc.display_name(attr).as_deref(), Some("p:code"));
    assert_eq!(doc.namespace_uri(attr), None);
    assert_eq!(doc.node_text(attr).as_deref(), Some("7"));
}

#[test]
fn builds_from_reader_events() {
    let mut reader = StringEventReader::from_str("<root><child/></root>");
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(doc.child_elements(root).count(), 1);
}

#[test]
fn event_parsers_accept_constructed_string_events() {
    use exemel::dom::{EventParser, ParserItem};
    use exemel::model::{Attribute, XmlEvent, XmlName};

    let attributes = [Attribute {
        name: XmlName::new("code"),
        value: "7",
    }];
    let events = [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(XmlName::new("root"))
            .with_attributes(&attributes)
            .unwrap(),
        XmlEvent::text("value"),
        XmlEvent::end_element(XmlName::new("root")),
        XmlEvent::new(EventKind::EndDocument),
    ];
    let mut parser = EventParser::new().unwrap();
    parser.push_many(&events).unwrap();
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(document) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion is disabled");
    };
    assert_eq!(
        document.to_xml_string().unwrap(),
        "<root code=\"7\">value</root>"
    );
    #[cfg(feature = "readonly-dom")]
    {
        let mut parser = ReadOnlyEventParser::new().unwrap();
        parser.push_many(&events).unwrap();
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(compact) = completion.next_item().unwrap().unwrap() else {
            unreachable!("inclusion is disabled");
        };
        assert_eq!(
            compact.to_xml_string().unwrap(),
            document.to_xml_string().unwrap()
        );
    }
}

struct Replay<'a>(vec::IntoIter<EventKind<'a>>);

impl<'a> EventReader<'a> for Replay<'a> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        self.0.next().map(|kind| Ok(XmlEvent::new(kind)))
    }
}

fn injected_documents() -> Vec<(&'static str, Vec<EventKind<'static>>)> {
    use exemel::model::{Attributes, DoctypeInfo, Namespaces, XmlName};

    let wrap = |before_root: Option<EventKind<'static>>, inside: Option<EventKind<'static>>| {
        let mut events = vec![EventKind::StartDocument { declaration: None }];
        events.extend(before_root);
        events.push(EventKind::StartElement {
            name: XmlName::new("r"),
            attributes: Attributes::new(&[]),
            namespaces: Namespaces::new(&[]),
            empty: false,
        });
        events.extend(inside);
        events.push(EventKind::EndElement {
            name: XmlName::new("r"),
        });
        events.push(EventKind::EndDocument);
        events
    };
    vec![
        ("comment", wrap(None, Some(EventKind::Comment("a-->b")))),
        (
            "processing instruction",
            wrap(
                None,
                Some(EventKind::ProcessingInstruction {
                    target: "pi",
                    data: "?><x/>",
                }),
            ),
        ),
        (
            "doctype",
            wrap(
                Some(EventKind::Doctype(DoctypeInfo {
                    name: r#"r [<!ENTITY % p SYSTEM "http://attacker/x"> %p;]"#.into(),
                    public_id: None,
                    system_id: None,
                })),
                None,
            ),
        ),
    ]
}

/// Content that no parser checked must take the checked writer, which rejects injected markup.
#[test]
fn event_built_documents_reject_injected_markup() {
    use exemel::dom::{EventParser, ParserItem};

    for (case, kinds) in injected_documents() {
        let mut parser = EventParser::new().unwrap();
        for kind in kinds.clone() {
            parser.push(&XmlEvent::new(kind)).unwrap();
        }
        let ParserItem::Complete(pushed) = parser.finish().unwrap().next_item().unwrap().unwrap()
        else {
            unreachable!("inclusion is disabled");
        };
        let pulled = Document::parse(Replay(kinds.into_iter())).unwrap();
        for (source, doc) in [("EventParser", &pushed), ("EventReader", &pulled)] {
            assert!(
                doc.to_xml_string().is_err(),
                "{case} via {source}: {:?}",
                doc.to_xml_string()
            );
            assert!(doc.to_bytes().is_err(), "{case} via {source}");
        }
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn event_batches_return_and_preserve_the_first_structural_input_error() {
    let mut parser = ReadOnlyEventParser::new().expect("parser");
    let mut reader = StringEventReader::from_str("<r/>");
    let first = reader
        .next_event()
        .expect("start event")
        .expect("valid event");
    let error = parser
        .push_many([first.clone(), first.clone()])
        .expect_err("duplicate document start");
    assert_eq!(parser.failure(), Some(&error));
    assert_eq!(
        parser.push_many([first]).expect_err("sticky failure"),
        error
    );
    assert_eq!(parser.finish().expect_err("failed parser"), error);
}
