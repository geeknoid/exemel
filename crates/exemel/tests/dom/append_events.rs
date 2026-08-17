#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt as _};
use std::ptr;

use exemel::dom::Document;
use exemel::dom::ElementHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::NodeKind;
use exemel::model::{Attributes, EventKind, Namespaces, XmlEvent, XmlName};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::{Error, Position};
use std::vec;

struct TestEvents {
    events: vec::IntoIter<exemel::Result<EventKind<'static>>>,
    calls: usize,
}

impl TestEvents {
    fn new(events: Vec<exemel::Result<EventKind<'static>>>) -> Self {
        Self {
            events: events.into_iter(),
            calls: 0,
        }
    }
}

impl EventReader<'static> for TestEvents {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.calls += 1;
        self.events.next().map(|event| event.map(XmlEvent::new))
    }
}

#[test]
fn all_parent_views_append_events_and_return_the_same_parent() {
    let source = Document::parse(StringEventReader::from_str("<item>value</item>")).unwrap();
    let mut doc = Document::new().unwrap();
    let address = ptr::from_ref(&doc);
    assert_eq!(
        ptr::from_ref(&*doc.append_events(source.events()).unwrap()),
        address
    );
    assert_eq!(doc.to_xml_string().unwrap(), "<item>value</item>");

    let mut doc = Document::new().unwrap();
    {
        let mut root = doc.root_mut();
        let address = ptr::from_ref(&root);
        assert_eq!(
            ptr::from_ref(&*root.append_events(source.root().events()).unwrap()),
            address
        );
    };
    assert_eq!(doc.to_xml_string().unwrap(), "<item>value</item>");

    let mut doc = Document::new().unwrap();
    {
        let mut root = doc.root_mut().into_node();
        let address = ptr::from_ref(&root);
        assert_eq!(
            ptr::from_ref(
                &*root
                    .append_events(source.document_element().unwrap().events())
                    .unwrap()
            ),
            address
        );
    };
    assert_eq!(doc.to_xml_string().unwrap(), "<item>value</item>");

    let mut doc = Document::new().unwrap();
    doc.append_element("items")
        .unwrap()
        .append_events(source.events())
        .unwrap()
        .set_attribute("count", "1")
        .unwrap()
        .append_text("tail")
        .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<items count=\"1\"><item>value</item>tail</items>"
    );
}

#[test]
fn borrowed_sources_are_copied_and_pull_iterators_are_supported() {
    let mut doc = Document::new().unwrap();
    {
        let xml = String::from("<item id='7'>borrowed</item>");
        let mut source = StringEventReader::from_str(&xml);
        doc.append_events(&mut source).unwrap();
        assert!(source.next_event().is_none());
    };
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<item id=\"7\">borrowed</item>"
    );

    let mut doc = Document::new().unwrap();
    let source = Document::parse(StringEventReader::from_str("<item>owned</item>")).unwrap();
    doc.append_events(source.events()).unwrap();
    drop(source);
    assert_eq!(doc.to_xml_string().unwrap(), "<item>owned</item>");

    #[cfg(feature = "std")]
    {
        let mut doc = Document::new().unwrap();
        doc.append_events(IoEventReader::from_reader(
            b"<item>reader</item>".as_slice(),
        ))
        .unwrap();
        assert_eq!(doc.to_xml_string().unwrap(), "<item>reader</item>");
    }
}

#[test]
fn source_interner_includes_synthesized_namespace_prefixes() {
    let mut source = Document::new().unwrap();
    source
        .append_element("item")
        .unwrap()
        .set_attribute_ns(Some("urn:attribute"), None, "id", "7")
        .unwrap();
    let before = source
        .document_element()
        .unwrap()
        .attributes()
        .next()
        .unwrap()
        .qname();
    let mut doc =
        Document::parse(StringEventReader::from_str("<items xmlns:p='urn:other'/>")).unwrap();
    let parent = doc.document_element().unwrap().handle();
    doc.edit_element(parent)
        .unwrap()
        .append_events(source.document_element().unwrap().events())
        .unwrap();
    let item = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let attribute = item.attributes().next().unwrap();
    assert_eq!(attribute.namespace_uri(), Some("urn:attribute"));
    assert_eq!(attribute.local_name(), "id");
    assert_eq!(attribute.value(), "7");
    assert!(attribute.qname().prefix.is_some());
    assert_eq!(
        source
            .document_element()
            .unwrap()
            .attributes()
            .next()
            .unwrap()
            .qname(),
        before
    );
}

#[test]
fn namespace_overrides_do_not_leak_into_later_insertions() {
    let mut doc =
        Document::parse(StringEventReader::from_str("<items xmlns='urn:parent'/>")).unwrap();
    let source = Document::parse(StringEventReader::from_str("<item/>")).unwrap();
    let parent = doc.document_element().unwrap().handle();
    doc.edit_element(parent)
        .unwrap()
        .append_events(StringEventReader::from_str("<item xmlns='urn:child'/>"))
        .unwrap()
        .append_events(source.events())
        .unwrap();
    let children = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .collect::<Vec<_>>();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].namespace_uri(), Some("urn:child"));
    assert_eq!(children[1].namespace_uri(), Some("urn:parent"));
}

#[test]
fn source_declaration_and_declared_id_metadata_are_not_imported() {
    let source = Document::parse(StringEventReader::from_str("<?xml version='1.0'?><!DOCTYPE item [<!ATTLIST item key ID #REQUIRED>]><item key='named'/>"))
    .unwrap();
    assert!(source.declaration().is_some());
    assert!(source.element_by_id("named").is_some());
    let mut doc = Document::new().unwrap();
    doc.append_events(source.events()).unwrap();
    assert!(doc.declaration().is_none());
    assert!(doc.element_by_id("named").is_none());
    assert_eq!(
        doc.document_element().unwrap().attribute("key").as_deref(),
        Some("named")
    );
}

#[test]
#[cfg(feature = "readonly-dom")]
fn compact_document_and_subtree_sources_are_supported() {
    let source =
        ReadOnlyDocument::parse(StringEventReader::from_str("<item>packed</item>")).unwrap();
    let mut doc = Document::new().unwrap();
    doc.append_element("items")
        .unwrap()
        .append_events(source.events())
        .unwrap()
        .append_events(source.document_element().unwrap().events())
        .unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "<items><item>packed</item><item>packed</item></items>"
    );
}

#[test]
fn source_errors_preserve_prior_insertions_and_stop_reading() {
    let position = Position::new(17, 2, 4);
    let mut source = TestEvents::new(vec![
        Ok(EventKind::Comment("kept")),
        Err(Error::malformed_tag(position).with_context("source failed")),
        Ok(EventKind::Comment("not read")),
    ]);
    let mut doc = Document::new().unwrap();
    let reader: &mut dyn EventReader<'static> = &mut source;
    let error = doc.append_events(reader).unwrap_err();
    assert!(error.is_malformed_tag());
    assert_eq!(error.position(), position);
    assert_eq!(error.context(), Some("source failed"));
    assert_eq!(source.calls, 2);
    assert_eq!(doc.root().as_node().children().count(), 1);
    assert_eq!(
        doc.root().as_node().first_child().unwrap().string_value(),
        "kept"
    );
    assert!(matches!(
        source.next_event().unwrap().unwrap().kind(),
        EventKind::Comment("not read")
    ));
}

#[test]
fn malformed_structure_is_rejected_without_leaving_the_destination_parent() {
    let start = EventKind::StartElement {
        name: XmlName::new("item"),
        attributes: Attributes::new(&[]),
        namespaces: Namespaces::new(&[]),
        empty: false,
    };
    let end = EventKind::EndElement {
        name: XmlName::new("item"),
    };
    let wrong_end = EventKind::EndElement {
        name: XmlName::new("other"),
    };
    let start_doc = EventKind::StartDocument { declaration: None };
    let cases = [
        vec![],
        vec![end.clone()],
        vec![start.clone()],
        vec![start.clone(), wrong_end],
        vec![start.clone(), end.clone(), start.clone()],
        vec![start_doc.clone(), start_doc.clone()],
        vec![start_doc, start.clone(), end.clone()],
        vec![start, end, EventKind::EndDocument, EventKind::EndDocument],
    ];
    for events in cases {
        let mut source = TestEvents::new(events.into_iter().map(Ok).collect());
        let mut doc =
            Document::parse(StringEventReader::from_str("<outer><parent/></outer>")).unwrap();
        let parent = doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .handle();
        doc.edit_element(parent)
            .unwrap()
            .append_events(&mut source)
            .unwrap_err();
        doc.edit_element(parent)
            .unwrap()
            .append_element("after")
            .unwrap();
        let outer = doc.document_element().unwrap();
        assert_eq!(outer.as_node().child_elements().count(), 1);
        assert_eq!(
            doc.resolve_element(parent)
                .unwrap()
                .as_node()
                .child_elements()
                .last()
                .unwrap()
                .local_name(),
            "after"
        );
    }
}

#[test]
fn non_container_is_rejected_before_reading_input() {
    let mut source = TestEvents::new(vec![Ok(EventKind::Comment("not read"))]);
    let mut doc = Document::new().unwrap();
    let mut text = doc.create_text("unchanged").unwrap().into_node();
    text.append_events(&mut source).unwrap_err();
    assert_eq!(source.calls, 0);
    assert_eq!(text.as_ref().string_value(), "unchanged");
}

#[test]
fn inserts_children_and_reports_parse_errors() {
    let mut doc = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
    let host = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    doc.edit(host)
        .unwrap()
        .append_events(StringEventReader::from_str("<a/>"))
        .unwrap();
    let first = doc.resolve(host).unwrap().first_child().unwrap();
    assert_eq!(first.local_name(), Some("a"));
    assert!(first.next_sibling().is_none());

    let err = doc
        .edit(host)
        .unwrap()
        .append_events(StringEventReader::from_str("<broken>"))
        .unwrap_err();
    assert!(err.is_unexpected_eof());
}

#[test]
fn append_sink_splices_events_into_existing_element() {
    let mut doc = Document::parse(StringEventReader::from_str("<outer><before/></outer>")).unwrap();
    let outer = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut reader = StringEventReader::from_str("<extra><x>1</x></extra>");
    doc.edit(outer).unwrap().append_events(&mut reader).unwrap();

    assert_eq!(
        doc.resolve(outer).unwrap().to_xml_string().unwrap(),
        "<outer><before></before><extra><x>1</x></extra></outer>"
    );
}

#[test]
fn append_sink_handles_all_node_kinds_and_namespaces() {
    let mut doc = Document::parse(StringEventReader::from_str("<outer/>")).unwrap();
    let outer = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut reader = StringEventReader::from_str(
        r#"<p:e xmlns:p="urn:x" xmlns:q="urn:y" a="1" b="2"><![CDATA[cd]]><!--c--><?pi d?>t</p:e>"#,
    );
    doc.edit(outer).unwrap().append_events(&mut reader).unwrap();

    let rendered = doc.resolve(outer).unwrap().to_xml_string().unwrap();
    assert!(rendered.contains("xmlns:p=\"urn:x\""), "{rendered}");
    assert!(rendered.contains("a=\"1\""), "{rendered}");
    assert!(rendered.contains("<![CDATA[cd]]>"), "{rendered}");
    assert!(rendered.contains("<!--c-->"), "{rendered}");
    assert!(rendered.contains("<?pi d?>"), "{rendered}");

    // The appended element resolved its namespace binding correctly.
    let appended = doc
        .child_elements(outer)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(appended), Some("urn:x"));
    assert_eq!(doc.attribute_count(appended), 2);
}

#[test]
fn append_sink_handles_doctype_events() {
    let mut doc = Document::new().unwrap();
    let root = doc.root_handle().as_node();
    let mut reader = StringEventReader::from_str("<!DOCTYPE greeting SYSTEM \"g.dtd\"><greeting/>");
    doc.edit(root).unwrap().append_events(&mut reader).unwrap();
    assert!(
        doc.resolve(root)
            .unwrap()
            .to_xml_string()
            .unwrap()
            .contains("<!DOCTYPE greeting")
    );
}

#[test]
fn append_sink_coalesces_adjacent_text_and_cdata_events() {
    let mut doc = Document::parse(StringEventReader::from_str("<outer/>")).unwrap();
    let outer = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(outer)
        .unwrap()
        .append_events(StringEventReader::from_str(
            "<joined>a<![CDATA[b]]>c</joined>",
        ))
        .unwrap();

    let joined = doc
        .child_elements(outer)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.string_value(joined), "abc");
    assert_eq!(
        doc.cursor_children(joined).count(),
        1,
        "adjacent character data is one XPath text node"
    );
}

#[test]
fn append_sink_keeps_unprefixed_attributes_out_of_the_default_namespace() {
    let mut doc = Document::new().unwrap();
    let root = doc.root_handle().as_node();
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str(
            "<item xmlns='urn:default' plain='v'/>",
        ))
        .unwrap();

    let item = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = doc.cursor_attributes(item).next().unwrap();
    assert_eq!(doc.namespace_uri(item), Some("urn:default"));
    assert_eq!(doc.namespace_uri(attr), None);
    assert_eq!(doc.attribute_count(item), 1);
}

#[test]
fn append_sink_resolves_prefixes_and_default_reset() {
    let mut doc = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
    let host = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut reader = StringEventReader::from_str(
        r#"<root xmlns="urn:d" xmlns:p="urn:p"><p:c p:a="v" xml:lang="en"/><reset xmlns=""><plain/></reset></root>"#,
    );
    doc.edit(host).unwrap().append_events(&mut reader).unwrap();
    let out = doc.resolve(host).unwrap().to_xml_string().unwrap();
    assert!(out.contains("p:a=\"v\"") || out.contains("urn:p"), "{out}");
    assert!(out.contains("plain"), "{out}");
}

#[test]
fn append_sink_treats_inherited_default_undeclaration_as_no_namespace() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<host xmlns="urn:d"><reset xmlns=""/></host>"#,
    ))
    .unwrap();
    let host = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let reset = doc
        .child_elements(host)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    doc.materialize_namespace_nodes().unwrap();

    let mut reader = StringEventReader::from_str("<plain/>");
    doc.edit(reset).unwrap().append_events(&mut reader).unwrap();

    let plain = doc
        .child_elements(reset)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(plain), None);
}

#[test]
fn preserves_destination_scope_and_fragment_undeclarations() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<outer xmlns="urn:outer"><parent/></outer>"#,
    ))
    .unwrap();
    let outer = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let parent = doc
        .child_elements(outer)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    doc.edit(parent).unwrap().append_events(StringEventReader::from_str(
        r#"<item xmlns:p="urn:p"><p:child p:a="v"/><reset xmlns=""><plain/></reset><after/></item>"#
    )).unwrap();
    let first = doc.resolve(parent).unwrap().first_child().unwrap();
    let mut children = first.child_elements();
    let child = children.next().unwrap();
    let reset = children.next().unwrap();
    let after = children.next().unwrap();
    let plain = reset.as_node().child_elements().next().unwrap();
    let child_attr = child.attributes().next().unwrap();

    assert_eq!(first.namespace_uri(), Some("urn:outer"));
    assert_eq!(child.namespace_uri(), Some("urn:p"));
    assert_eq!(child_attr.namespace_uri(), Some("urn:p"));
    assert_eq!(reset.namespace_uri(), None);
    assert_eq!(plain.namespace_uri(), None);
    assert_eq!(after.namespace_uri(), Some("urn:outer"));
}

#[test]
fn rejects_empty_input_without_changing_the_document_root() {
    let mut doc = Document::new().unwrap();
    let mut root = doc.root_mut().into_node();
    assert_eq!(root.kind(), NodeKind::Document);
    assert!(
        root.append_events(StringEventReader::from_str(""))
            .unwrap_err()
            .is_not_single_root()
    );
    root.append_element("root").unwrap();
    assert_eq!(
        root.as_ref().first_child().unwrap().local_name(),
        Some("root")
    );
}
