//! Event cursors over documents and subtrees of both stores.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
#[cfg(feature = "readonly-dom")]
use core::num::NonZero;
use exemel::ErrorCategory;
#[cfg(feature = "readonly-dom")]
use exemel::dom::DocumentLoadOptions;
use exemel::dom::ElementHandle;
use exemel::dom::EventParser;
#[cfg(feature = "readonly-dom")]
use exemel::dom::LoadRequest;
use exemel::dom::ParserItem;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyEventParser;
use exemel::dom::{Document, Events, Navigator};
#[cfg(feature = "readonly-dom")]
use exemel::dom::{ReadOnlyByteParser, ReadOnlyDocument};
use exemel::model::EventKind;
#[cfg(feature = "readonly-dom")]
use exemel::stream::adapters::BytesWriter;
use exemel::stream::adapters::EventReader;
use exemel::stream::adapters::StringEventReader;
use std::borrow::Cow;

fn element_events(doc: &Document) -> Events<'_, Document> {
    doc.document_element().unwrap().events()
}

#[test]
fn whole_document_replay_preserves_only_dtd_metadata() {
    let xml = r#"<!DOCTYPE r [
        <!ATTLIST p:item p:code ID #IMPLIED>
        <!NOTATION png SYSTEM "image/png">
        <!ENTITY logo SYSTEM "logo.png" NDATA png>
    ]><r xmlns:p="urn:items" manual="app"><p:item p:code="chosen"/><other p:code="other"/></r>"#;
    let mut doc = Document::parse_str(xml).unwrap();
    doc.declare_id_attribute(None, "manual").unwrap();
    assert!(doc.element_by_id("app").is_some());
    let check = |source: &dyn Navigator| {
        let root = source.root();
        assert_eq!(root.element_by_id("chosen").unwrap().local_name(), "item");
        assert!(root.element_by_id("other").is_none());
        assert_eq!(source.unparsed_entity_uri("logo"), Some("logo.png"));
    };
    check(&doc);
    let replay = Document::parse(doc.events()).unwrap();
    check(&replay);
    assert!(replay.element_by_id("app").is_none());
    let subtree = element_events(&doc);
    assert_eq!(subtree.declared_id_attributes(), []);
    let mut entities = 0;
    subtree.for_each_unparsed_entity(&mut |_, _| entities += 1);
    assert_eq!(entities, 0);

    #[cfg(feature = "readonly-dom")]
    {
        let readonly = ReadOnlyDocument::parse(doc.events()).unwrap();
        check(&readonly);
        check(&Document::parse(readonly.events()).unwrap());
        check(&ReadOnlyDocument::parse(readonly.events()).unwrap());
    }
}

#[test]
fn closing_a_sibling_restores_the_enclosing_namespace_scope() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:outer'><a xmlns:p='urn:inner'/><p:b/></r>",
    ))
    .unwrap();
    let mut events = doc.events();
    let mut found = false;
    while let Some(event) = events.next() {
        let event = event.unwrap();
        if let EventKind::StartElement {
            name, namespaces, ..
        } = event.kind()
            && name.local == "b"
        {
            assert_eq!(name.namespace, Some("urn:outer"));
            assert_eq!(namespaces.iter().count(), 0);
            found = true;
        }
    }
    assert!(found);
}

fn snapshot<S: Navigator + ?Sized>(mut events: Events<'_, S>) -> Vec<String> {
    let mut result = Vec::new();
    while let Some(event) = events.next() {
        let event = event.unwrap();
        result.push(match event.kind() {
            EventKind::StartElement {
                name,
                attributes,
                namespaces,
                empty,
            } => format!(
                "{name:?} {:?} {:?} {empty}",
                attributes.iter().collect::<Vec<_>>(),
                namespaces.iter().collect::<Vec<_>>()
            ),
            kind => format!("{kind:?}"),
        });
    }
    assert!(events.next().is_none());
    assert!(events.next().is_none());
    result
}

#[test]
fn document_and_borrowed_root_events_remain_exhausted() {
    let doc = Document::parse(StringEventReader::from_str(
        "<?xml version='1.0'?><r>text</r>",
    ))
    .unwrap();
    let collected = snapshot(doc.events());
    assert_eq!(collected, snapshot(doc.root().events()));
    assert!(collected[0].starts_with("StartDocument { declaration: Some("));
    assert_eq!(collected.last().unwrap(), "EndDocument");
    assert_eq!(collected.len(), 5);
}

#[test]
fn subtree_reader_outlives_the_view_and_retains_borrowed_text() {
    let doc = Document::parse(StringEventReader::from_str(
        "<r><item>borrowed</item><sibling/></r>",
    ))
    .unwrap();
    let mut events = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .events();
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::StartElement { empty: false, .. }
    ));
    let text = events.next().unwrap().unwrap().text_cow().unwrap();
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::EndElement { .. }
    ));
    assert!(events.next().is_none());
    assert!(events.next().is_none());
    drop(events);
    assert!(matches!(text, Cow::Borrowed("borrowed")));
    assert_eq!(snapshot(element_events(&doc)).len(), 7);
}

#[test]
fn reader_supplies_synthesized_names_without_mutating_the_document() {
    let mut doc = Document::new().unwrap();
    doc.append_element("r")
        .unwrap()
        .set_attribute_ns(Some("urn:attribute"), None, "id", "7")
        .unwrap();
    let mut events = element_events(&doc);
    let event = events.next().unwrap().unwrap();
    let EventKind::StartElement {
        attributes,
        namespaces,
        ..
    } = event.kind()
    else {
        unreachable!("an element starts with its opening event");
    };
    let attribute = attributes.iter().next().unwrap();
    let prefix = attribute.name.prefix.unwrap();
    assert_ne!(prefix, "");
    assert_eq!(attribute.name.local, "id");
    assert_eq!(attribute.name.namespace, Some("urn:attribute"));
    assert_eq!(attribute.value, "7");
    assert!(
        namespaces
            .iter()
            .any(|binding| { binding.prefix == Some(prefix) && binding.uri == "urn:attribute" })
    );
    drop(event);
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::EndElement { .. }
    ));
    assert!(events.next().is_none());
    assert_eq!(
        doc.document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .qname()
            .prefix,
        None
    );
}

#[test]
fn a_renamed_element_fails_when_every_generated_prefix_is_bound() {
    use std::fmt::Write as _;

    let mut xml = String::from("<r");
    for n in 0..64 {
        write!(&mut xml, r#" xmlns:ns{n}="urn:taken{n}""#).unwrap();
    }
    xml.push_str(r#"><p:e xmlns:p="urn:b"/></r>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let element = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap()
        .handle();
    doc.edit_element(element)
        .unwrap()
        .rename(Some("urn:a"), Some("p"), "e")
        .unwrap();
    let mut events = element_events(&doc);
    events.next().unwrap().unwrap();
    let error = events.next().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn typed_views_support_unsized_navigators() {
    let doc = Document::parse(StringEventReader::from_str("<r><child/></r>")).unwrap();
    let source: &dyn Navigator = &doc;
    let mut events: Events<'_, dyn Navigator> = source.root().as_document().unwrap().events();
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::StartDocument { .. }
    ));
    let mut events: Events<'_, dyn Navigator> =
        source.root().child_elements().next().unwrap().events();
    assert!(matches!(
        events.next().unwrap().unwrap().kind(),
        EventKind::StartElement { .. }
    ));
    assert_eq!(snapshot(events).len(), 3);
}

#[test]
#[cfg(feature = "readonly-dom")]
fn compact_documents_expose_the_same_event_entry_points() {
    use exemel::dom::ReadOnlyDocument;

    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r>packed</r>")).unwrap();
    let events: Events<'_, ReadOnlyDocument> = doc.events();
    let collected = snapshot(events);
    assert_eq!(collected, snapshot(doc.root().events()));
    assert_eq!(collected[2], "Text(\"packed\")");
    assert_eq!(
        snapshot(doc.document_element().unwrap().events()),
        collected[1..4]
    );
}

#[test]
fn document_events_round_trip_through_an_event_sink() {
    let doc = Document::parse(StringEventReader::from_str("<?xml version='1.0'?><!--before--><!DOCTYPE r><r xmlns:p='urn:p' p:id='7'><p:child><![CDATA[a<b]]></p:child><?go now?></r>"))
    .unwrap();
    let mut reader = doc.events();
    let mut kinds = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        kinds.push(match event.kind() {
            EventKind::StartDocument { .. } => "document",
            EventKind::EndDocument => "/document",
            EventKind::Doctype(_) => "doctype",
            EventKind::Comment(_) => "comment",
            EventKind::StartElement { .. } => "element",
            EventKind::EndElement { .. } => "/element",
            EventKind::CData(_) => "cdata",
            EventKind::ProcessingInstruction { .. } => "pi",
            _ => "other",
        });
    }

    assert_eq!(
        kinds,
        [
            "document",
            "comment",
            "doctype",
            "element",
            "element",
            "cdata",
            "/element",
            "pi",
            "/element",
            "/document"
        ]
    );
    assert!(reader.next_event().is_none());
    let mut reader = doc.events();
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(rebuilt) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    assert_eq!(
        rebuilt.to_xml_string().unwrap(),
        doc.to_xml_string().unwrap()
    );
}

#[test]
fn event_replay_preserves_an_unresolved_attribute_prefix() {
    let mut source = Document::new().unwrap();
    source
        .append_element("r")
        .unwrap()
        .set_attribute_ns(None, Some("p"), "code", "value")
        .unwrap();
    let mut events = source.events();
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = events.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(replayed) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    let root = replayed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attribute = replayed.cursor_first_attribute(root).unwrap();
    let name = replayed.qname(attribute).unwrap();
    assert_eq!(name.prefix, Some("p"));
    assert_eq!(replayed.namespace_uri(attribute), None);
    assert_eq!(replayed.node_text(attribute).as_deref(), Some("value"));
}

#[test]
#[cfg(feature = "readonly-dom")]
fn both_stores_construct_directly_from_event_reader() {
    let source = Document::parse(StringEventReader::from_str("<?xml version='1.0'?><!DOCTYPE root><root xmlns:p='urn:p' p:id='a'><p:item>text</p:item></root>"))
    .unwrap();
    let mut mutable_events = source.events();
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = mutable_events.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(mutable) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    let mut packed_events = source.events();
    let mut parser = ReadOnlyEventParser::new().unwrap();
    while let Some(event) = packed_events.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(packed) = completion.next_item().unwrap().unwrap() else {
        unreachable!("inclusion loading is disabled");
    };
    assert_eq!(
        mutable.to_xml_string().unwrap(),
        source.to_xml_string().unwrap()
    );
    assert_eq!(serialized_events(&packed), serialized_events(&source));
    assert!(Navigator::declaration(&packed).is_some());
}

#[cfg(feature = "readonly-dom")]
fn serialized_events<S: Navigator + ?Sized>(source: &S) -> String {
    let mut reader = source.root().as_document().unwrap().events();
    let memory = bytesbuf::mem::testing::FixedBlockMemory::new(NonZero::new(17).unwrap());
    let mut writer = BytesWriter::new(&memory);
    while let Some(event) = reader.next_event() {
        writer.push(&event.unwrap()).unwrap();
    }
    writer.finish_string().unwrap()
}

#[test]
#[cfg(feature = "readonly-dom")]
#[expect(
    clippy::panic,
    reason = "unexpected parser requests must fail the test"
)]
fn read_only_document_events_match_mutable_document_without_a_tree_copy() {
    let xml = "<?xml version='1.0'?><!DOCTYPE r SYSTEM 'r.dtd'><r xmlns:p='urn:p' p:id='7'><p:child><![CDATA[a<b]]></p:child><?go now?></r>";
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut |request| {
                match request {
                    LoadRequest::Resource(request) => request.unavailable(),
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => {
                        unreachable!("inclusion loading is disabled")
                    }
                    _ => panic!("unexpected future API variant"),
                }
                Ok(())
            }),
        )
    }
    .unwrap();
    let direct = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut |request| {
                match request {
                    LoadRequest::Resource(request) => request.unavailable(),
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => {
                        unreachable!("inclusion loading is disabled")
                    }
                    _ => panic!("unexpected future API variant"),
                }
                Ok(())
            }),
        )
    }
    .unwrap();
    let copied = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let mut parser = ReadOnlyByteParser::new().unwrap();
    assert!(parser.push(xml).unwrap().next_item().is_none());
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(pushed) = completion.next_item().unwrap().unwrap() else {
        unreachable!("no resources requested");
    };
    assert!(Navigator::declaration(&direct).is_some());
    let sources = [&direct, &copied, &pushed];
    for read_only in sources {
        let doctype = read_only
            .cursor_first_child(read_only.root_handle().as_node())
            .unwrap();
        assert_eq!(
            read_only.doctype_info(doctype),
            Some(("r", None, Some("r.dtd")))
        );
        assert_eq!(serialized_events(read_only), serialized_events(&doc));
    }
}

#[test]
#[cfg(feature = "readonly-dom")]
fn read_only_subtree_replays_ancestor_namespaces() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:p'><p:item p:id='7'/></r>",
    ))
    .unwrap();
    let root = doc.cursor_first_child(doc.root_handle().as_node()).unwrap();
    let item = doc.cursor_first_child(root).unwrap();
    let mut reader = doc.resolve(item).unwrap().as_element().unwrap().events();
    let mut rebuilt = Document::new().unwrap();
    rebuilt
        .root_mut()
        .into_node()
        .append_events(&mut reader)
        .unwrap();
    assert!(
        rebuilt
            .to_xml_string()
            .unwrap()
            .contains("xmlns:p=\"urn:p\"")
    );
    let item = rebuilt
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(rebuilt.namespace_uri(item), Some("urn:p"));
    assert_eq!(
        rebuilt.namespace_uri(rebuilt.cursor_attributes(item).next().unwrap()),
        Some("urn:p")
    );
}

#[test]
fn element_cursor_stops_at_subtree_boundary_and_borrows_text() {
    let doc = Document::parse(StringEventReader::from_str("<r><a>borrowed</a><b/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let mut reader = doc.resolve(a).unwrap().as_element().unwrap().events();
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::StartElement { empty: false, .. }
    ));
    assert!(matches!(
        reader.next_event().unwrap().unwrap().text_cow().unwrap(),
        Cow::Borrowed("borrowed")
    ));
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::EndElement { .. }
    ));
    assert!(reader.next_event().is_none());
}

#[cfg(feature = "derive")]
#[derive(Debug, PartialEq, Eq, exemel::serialization::FromXmlEvents)]
#[xml(rename = "item")]
struct Item {
    #[xml(attribute)]
    id: u32,
    #[xml(text)]
    text: String,
}

#[test]
#[cfg(feature = "derive")]
fn derived_stream_model_reads_selected_dom_subtree() {
    use exemel::serialization::FromXmlEvents as _;

    fn decode<'a>(reader: &mut impl EventReader<'a>) -> Item {
        let mut decoder = Item::element_decoder();
        while let Some(event) = reader.next_event() {
            decoder.push(&event.unwrap()).unwrap();
        }
        decoder.finish().unwrap()
    }

    let doc = Document::parse(StringEventReader::from_str(
        "<root><item id='1'>one</item><item id='2'>two</item></root>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let second = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let mut reader = doc.resolve(second).unwrap().as_element().unwrap().events();
    assert_eq!(
        decode(&mut reader),
        Item {
            id: 2,
            text: "two".into()
        }
    );
    #[cfg(feature = "readonly-dom")]
    {
        let packed = ReadOnlyDocument::from_document(&doc).unwrap();
        let selected = packed
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .nth(1)
            .unwrap();
        assert_eq!(
            decode(&mut selected.events()),
            Item {
                id: 2,
                text: "two".into()
            }
        );
    }
}

#[test]
fn cursor_synthesizes_missing_namespace_bindings() {
    let mut doc = Document::new().unwrap();
    let root = doc
        .create_element_ns(Some("urn:root"), Some("p"), "root")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:attr"), None, "code", "7")
        .unwrap();
    let child = doc
        .create_element_ns(None, None, "plain")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(child).unwrap();

    let mut reader = doc.resolve(root).unwrap().as_element().unwrap().events();
    let mut rebuilt = Document::new().unwrap();
    rebuilt
        .root_mut()
        .into_node()
        .append_events(&mut reader)
        .unwrap();
    assert_eq!(
        rebuilt.to_xml_string().unwrap(),
        doc.resolve(root).unwrap().to_xml_string().unwrap()
    );
    let new_root = rebuilt
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(rebuilt.namespace_uri(new_root), Some("urn:root"));
    let attr = rebuilt.cursor_attributes(new_root).next().unwrap();
    assert_eq!(rebuilt.namespace_uri(attr), Some("urn:attr"));
    assert_eq!(
        rebuilt.namespace_uri(
            rebuilt
                .resolve(new_root)
                .unwrap()
                .child_elements()
                .map(|element| element.as_node().handle())
                .next()
                .unwrap()
        ),
        None
    );
}

#[test]
fn selected_subtree_brings_in_ancestor_namespace_bindings() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root xmlns:p='urn:p'><p:item p:id='7'/></root>",
    ))
    .unwrap();
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let item = doc
        .resolve(parent)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let mut reader = doc.resolve(item).unwrap().as_element().unwrap().events();
    let mut rebuilt = Document::new().unwrap();
    rebuilt
        .root_mut()
        .into_node()
        .append_events(&mut reader)
        .unwrap();
    let new_item = rebuilt
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(rebuilt.namespace_uri(new_item), Some("urn:p"));
    assert_eq!(
        rebuilt.namespace_uri(rebuilt.cursor_attributes(new_item).next().unwrap()),
        Some("urn:p")
    );
}

#[test]
fn events_debug_displays_open_and_close_work_items() {
    let doc = Document::parse_str("<a><b/></a>").expect("valid XML");
    let mut events = doc.events();
    assert!(matches!(
        events.next().expect("start document").expect("ok").kind(),
        EventKind::StartDocument { .. }
    ));
    assert!(matches!(
        events.next().expect("start a").expect("ok").kind(),
        EventKind::StartElement { .. }
    ));
    let debug = format!("{events:?}");
    assert!(debug.contains("Events"), "{debug}");
    assert!(debug.contains("CloseDocument"), "{debug}");
    assert!(debug.contains("CloseElement"), "{debug}");
    assert!(debug.contains("Open"), "{debug}");
}
