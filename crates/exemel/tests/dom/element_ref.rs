//! `ElementRef` metadata and typed element lookup results.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::DocumentHandle;
use exemel::dom::NamespaceRef;
use exemel::dom::NodeRef;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, ElementHandle, ElementRef, Navigator, NavigatorExt};
use exemel::stream::adapters::StringEventReader;

const XML: &str = "<r xmlns='urn:outer-default' xmlns:p='urn:outer' xml:lang='' empty=''><p:child xmlns:p='urn:inner' xmlns=''><leaf/></p:child></r>";

fn check_metadata<S: Navigator + ?Sized>(source: &S) {
    let root = source.document_element().unwrap();
    assert_eq!(root.attribute_count(), 2);
    assert_eq!(root.first_attribute().unwrap().local_name(), "lang");
    assert_eq!(root.attribute("empty").as_deref(), Some(""));
    assert_eq!(root.attribute("absent"), None);
    assert_eq!(root.xml_lang().as_deref(), Some(""));
    let mut attributes = root.attributes();
    assert_eq!(attributes.size_hint(), (2, Some(2)));
    let first = attributes.next().unwrap();
    assert_eq!(attributes.size_hint(), (1, Some(1)));
    assert_eq!(first.local_name(), "lang");
    assert_eq!(
        first.namespace_uri(),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    let second = attributes.next().unwrap();
    assert_eq!(second.local_name(), "empty");
    assert_eq!(second.value(), "");
    assert_eq!(attributes.size_hint(), (0, Some(0)));
    assert!(attributes.next().is_none());
    assert!(attributes.next().is_none());
    assert_eq!(root.first_namespace().unwrap().prefix(), None);
    assert_eq!(root.namespaces().count(), 2);
    assert_eq!(root.namespaces_in_scope().count(), 3);
    assert_eq!(root.default_namespace(), Some("urn:outer-default"));

    let child = root.as_node().child_elements().next().unwrap();
    assert_eq!(child.first_attribute(), None);
    assert_eq!(child.attribute_count(), 0);
    assert_eq!(child.xml_lang(), None);
    assert_eq!(child.namespace_for_prefix(Some("p")), Some("urn:inner"));
    assert_eq!(child.namespace_for_prefix(Some("missing")), None);
    assert_eq!(
        child.namespace_for_prefix(Some("xml")),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(child.prefix_for_namespace("urn:outer"), None);
    assert_eq!(child.prefix_for_namespace("urn:inner"), Some("p"));
    assert_eq!(
        child.prefix_for_namespace("http://www.w3.org/XML/1998/namespace"),
        Some("xml")
    );
    assert_eq!(child.default_namespace(), Some(""));
    assert_eq!(child.namespaces().count(), 2);
    let mut scope = Vec::new();
    child.for_each_namespace_in_scope(|namespace| {
        scope.push((namespace.prefix(), namespace.uri()));
    });
    assert_eq!(
        scope,
        child
            .namespaces_in_scope()
            .map(|namespace| (namespace.prefix(), namespace.uri()))
            .collect::<Vec<_>>()
    );
    assert!(!scope.iter().any(|(prefix, _)| prefix.is_none()));
    assert!(scope.contains(&(Some("p"), "urn:inner")));
    assert_eq!(
        scope
            .iter()
            .filter(|(prefix, _)| *prefix == Some("xml"))
            .count(),
        1
    );
    let leaf = child.as_node().child_elements().next().unwrap();
    assert_eq!(leaf.first_namespace().map(NamespaceRef::uri), None);
    assert_eq!(leaf.namespaces().count(), 0);
    assert_eq!(leaf.namespaces_in_scope().count(), 2);
    assert_eq!(leaf.namespace_for_prefix(Some("p")), Some("urn:inner"));
}

#[test]
fn mutable_and_trait_object_metadata_are_typed() {
    let doc = Document::parse(StringEventReader::from_str(XML)).unwrap();
    check_metadata(&doc);
    check_metadata(&doc as &dyn Navigator);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn packed_and_trait_object_metadata_are_typed() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(XML)).unwrap();
    check_metadata(&doc);
    check_metadata(&doc as &dyn Navigator);
}

#[test]
fn detached_element_metadata_preserves_absence_and_xml() {
    let mut doc = Document::new().unwrap();
    let handle = doc.create_element("detached").unwrap().into_handle();
    let element: ElementRef<'_, Document> = doc.resolve_element(handle).unwrap();
    assert_eq!(element.attribute_count(), 0);
    assert_eq!(element.first_attribute(), None);
    assert_eq!(element.first_namespace().map(NamespaceRef::uri), None);
    assert_eq!(element.default_namespace(), None);
    assert_eq!(element.prefix_for_namespace("missing"), None);
    assert_eq!(element.xml_lang(), None);
    assert_eq!(element.namespaces().count(), 0);
    let scope = element.namespaces_in_scope().collect::<Vec<_>>();
    assert_eq!(scope.len(), 1);
    assert_eq!(scope[0].prefix(), Some("xml"));
    assert_eq!(scope[0].uri(), "http://www.w3.org/XML/1998/namespace");
}

macro_rules! check_lookups {
    ($doc:expr) => {{
        let doc = $doc;
        let retained: ElementHandle = doc.document_element_handle().unwrap();
        let root = doc.resolve_element(retained).unwrap();
        let first = doc.element_by_id("first").unwrap();
        assert_eq!(first.local_name(), "a");
        assert_eq!(doc.element_by_id_handle("first"), Some(first.handle()));
        assert_eq!(doc.element_by_id("missing"), None);
        assert_eq!(doc.element_by_id_handle("missing"), None);
        assert_eq!(
            doc.resolve(root.as_node().handle())
                .unwrap()
                .child_elements()
                .map(ElementRef::local_name)
                .collect::<Vec<_>>(),
            ["a", "b", "a"]
        );
        assert_eq!(
            doc.resolve(root.as_node().handle())
                .unwrap()
                .child_elements_expanded(first.expanded_name())
                .map(ElementRef::local_name)
                .collect::<Vec<_>>(),
            ["a", "a"]
        );
        assert_eq!(
            doc.resolve(first.as_node().handle())
                .unwrap()
                .following_sibling_elements()
                .map(ElementRef::local_name)
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        let last = doc
            .resolve(root.as_node().handle())
            .unwrap()
            .child_elements()
            .last()
            .unwrap();
        assert_eq!(
            doc.resolve(last.as_node().handle())
                .unwrap()
                .preceding_sibling_elements()
                .map(ElementRef::local_name)
                .collect::<Vec<_>>(),
            ["b", "a"]
        );
        let text = first.as_node().first_child().unwrap();
        assert_eq!(
            doc.resolve(text.handle())
                .unwrap()
                .element_by_id("first")
                .unwrap()
                .handle(),
            first.handle()
        );
        assert_eq!(
            doc.resolve(text.handle())
                .unwrap()
                .element_by_id("first")
                .map(|element| element.handle()),
            Some(first.handle())
        );
    }};
}

const LOOKUP_XML: &str = "<r><a xml:id='first'>text</a><!--comment--><b/><a/></r>";

#[test]
fn mutable_element_results_preserve_kind_and_order() {
    let doc = Document::parse(StringEventReader::from_str(LOOKUP_XML)).unwrap();
    check_lookups!(&doc);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_element_results_preserve_kind_and_order() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(LOOKUP_XML)).unwrap();
    check_lookups!(&doc);
}

#[test]
fn typed_index_and_id_lookup_preserve_detached_and_secondary_contexts() {
    let mut doc = Document::parse(StringEventReader::from_str(LOOKUP_XML)).unwrap();
    let name = "a";
    let mut index = doc
        .descendant_elements_named(doc.root_handle().as_node(), name, false)
        .unwrap();
    assert_eq!(index.len(), 2);
    assert_eq!(
        index
            .next()
            .unwrap()
            .attribute_ns(Some("http://www.w3.org/XML/1998/namespace"), "id")
            .as_deref(),
        Some("first")
    );
    assert_eq!(index.next_back().unwrap().local_name(), "a");
    assert_eq!(index.len(), 0);
    drop(index);

    let element = doc.element_by_id("first").unwrap();
    let attribute = element.attributes().next().unwrap().handle();
    assert_eq!(
        doc.descendant_elements_named(attribute.as_node(), name, true)
            .unwrap()
            .len(),
        0
    );
    let detached = element.handle();
    doc.edit_element(detached).unwrap().detach();
    assert_eq!(doc.element_by_id("first"), None);
    assert_eq!(
        doc.resolve(detached.as_node())
            .unwrap()
            .element_by_id("first")
            .map(ElementRef::handle),
        Some(detached)
    );
    assert!(
        doc.descendant_elements_named(detached.as_node(), name, true)
            .is_none()
    );
    assert_eq!(
        doc.resolve(detached.as_node())
            .unwrap()
            .child_elements()
            .count(),
        0
    );

    let other = Document::parse(StringEventReader::from_str(
        "<secondary><b xml:id='first'>second</b></secondary>",
    ))
    .unwrap();
    let root = doc
        .append_document(&other)
        .map(DocumentHandle::as_node)
        .unwrap();
    let text = LegacyNavigator::cursor_element_by_id_in(&doc, root, "first").unwrap();
    let text = doc.cursor_first_child(text).unwrap();
    let found = doc.resolve(text).unwrap().element_by_id("first").unwrap();
    assert_eq!(found.local_name(), "b");
    assert_ne!(found.handle(), detached);
    assert_eq!(found.as_node().string_value(), "second");
    assert_eq!(doc.element_by_id("first"), None);
}

#[test]
fn empty_document_has_no_element_lookup_results() {
    let doc = Document::new().unwrap();
    assert_eq!(doc.document_element_handle(), None);
    assert_eq!(doc.element_by_id("missing"), None);
    assert_eq!(
        doc.resolve(doc.root_handle())
            .unwrap()
            .child_elements()
            .count(),
        0
    );
}

/// The sorted in-scope bindings of each element, in document order.
fn scopes<S: Navigator + ?Sized>(source: &S) -> Vec<Vec<(Option<String>, String)>> {
    source
        .root()
        .descendants()
        .filter_map(NodeRef::as_element)
        .map(|element| {
            let mut scope: Vec<_> = element
                .namespaces_in_scope()
                .map(|namespace| {
                    (
                        namespace.prefix().map(str::to_owned),
                        namespace.uri().to_owned(),
                    )
                })
                .collect();
            scope.sort();
            scope
        })
        .collect()
}

#[test]
fn materialization_keeps_namespaces_in_scope() {
    let parse = || StringEventReader::from_str(XML);
    let mut doc = Document::parse(parse()).unwrap();
    let before = scopes(&doc);
    assert!(
        before
            .iter()
            .flatten()
            .all(|(prefix, uri)| prefix.is_some() || !uri.is_empty()),
        "{before:?}"
    );
    doc.materialize_namespace_nodes().unwrap();
    assert_eq!(scopes(&doc), before);

    #[cfg(feature = "readonly-dom")]
    {
        let parsed = ReadOnlyDocument::parse(parse()).unwrap();
        assert_eq!(scopes(&parsed), before);
        let copied = ReadOnlyDocument::from_document(&doc).unwrap();
        assert_eq!(scopes(&copied), before);
    }
}
