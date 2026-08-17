//! The compact `ReadOnlyDocument` store: parsing, navigation, serialization, conversion, and
//! parity with the mutable `Document`.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use core::cmp::Ordering;
use core::ptr;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::LoadRequest;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeAccessError;
use exemel::dom::NodeRef;
use exemel::dom::{Document, Navigator, NodeHandle};
use exemel::dom::{ParserItem, ReadOnlyByteParser, ReadOnlyDocument};
use exemel::model::NodeKind;
use exemel::stream::ReaderOptions;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use std::borrow::Cow;
#[cfg(feature = "std")]
use std::fs;
#[cfg(feature = "std")]
use std::path::Path;
use std::thread;

#[test]
fn navigator_copy_preserves_dtd_metadata_through_stores_and_views() {
    let xml = "<?xml version='1.0'?><!DOCTYPE r PUBLIC 'public-id' 'urn:dtd' [<!ATTLIST item key ID #IMPLIED><!NOTATION png SYSTEM 'image/png'><!ENTITY logo SYSTEM 'urn:logo' NDATA png>]><r><item key='declared'/><item xml:id='builtin'/><![CDATA[a<b]]><!--keep--><?pi data?></r>";
    let mut doc = {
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
    let detached = doc
        .create_element("not-copied")
        .unwrap()
        .into_handle()
        .as_node();
    let view = doc.namespace_axis_view().unwrap();
    let compact = ReadOnlyDocument::from_document(&doc as &dyn Navigator).unwrap();
    let from_view = ReadOnlyDocument::from_document(&view).unwrap();
    let from_compact = ReadOnlyDocument::from_document(&compact).unwrap();
    let via_trait: ReadOnlyDocument = (&doc).try_into().unwrap();
    for copy in [&compact, &from_view, &from_compact, &via_trait] {
        assert_eq!(copy.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
        assert_eq!(copy.declaration(), doc.declaration());
        let doctype = copy
            .cursor_first_child(copy.root_handle().as_node())
            .unwrap();
        assert_eq!(
            copy.doctype_info(doctype),
            Some(("r", Some("public-id"), Some("urn:dtd")))
        );
        let declared = copy
            .element_by_id("declared")
            .map(|element| element.as_node().handle())
            .unwrap();
        assert_eq!(
            copy.resolve(declared)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute("key")
                .as_deref(),
            Some("declared")
        );
        assert!(
            copy.element_by_id("builtin")
                .map(|element| element.as_node().handle())
                .is_some()
        );
        assert_eq!(copy.unparsed_entity_uri("logo"), Some("urn:logo"));
        let mut entities = Vec::new();
        copy.for_each_unparsed_entity(&mut |name, uri| {
            entities.push((name.to_owned(), uri.to_owned()));
        });
        assert_eq!(entities, [("logo".to_owned(), "urn:logo".to_owned())]);
        assert_eq!(copy.resolve(detached), Err(NodeAccessError::InvalidHandle));
        assert!(!copy.to_xml_string().unwrap().contains("not-copied"));
    }
}

#[test]
fn read_only_convenience_getters_match_mutable_document() {
    let xml = r#"<r xmlns="urn:r" xmlns:p="urn:p" id="7" xml:lang="en"><p:x>42</p:x><y/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let left = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let right = ro
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = ro
        .resolve(right)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    assert_eq!(ro.declaration(), doc.declaration());
    assert_eq!(ro.kind(right), doc.kind(left));
    assert_eq!(
        ro.qname(right).map(|name| name.to_string()),
        doc.qname(left).map(|name| name.to_string())
    );
    assert_eq!(ro.local_name(right), doc.local_name(left));
    assert_eq!(ro.namespace_uri(right), doc.namespace_uri(left));
    assert_eq!(ro.display_name(right), doc.display_name(left));
    let borrowed = ro
        .resolve(right)
        .unwrap()
        .as_element()
        .unwrap()
        .attribute("id");
    assert!(matches!(borrowed, Some(Cow::Borrowed(_))));
    assert_eq!(
        borrowed.as_deref(),
        doc.resolve(left)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("id")
            .as_deref()
    );
    assert_eq!(
        ro.resolve(right)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        doc.resolve(left)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref()
    );
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .as_element()
            .unwrap()
            .default_namespace(),
        Some("urn:r")
    );
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:p"),
        Some("p")
    );
    assert_eq!(
        ro.cursor_namespaces_in_scope(child).len(),
        doc.cursor_namespaces_in_scope(
            doc.resolve(left)
                .unwrap()
                .child_elements()
                .map(|element| element.as_node().handle())
                .next()
                .unwrap()
        )
        .len()
    );
    assert_eq!(ro.resolve(child).unwrap().value_as::<u32>().unwrap(), 42);
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .as_element()
            .unwrap()
            .direct_text(),
        doc.resolve(left)
            .unwrap()
            .child_elements()
            .next()
            .unwrap()
            .direct_text()
    );
    assert_eq!(
        ro.element_by_id("absent")
            .map(|element| element.as_node().handle()),
        None
    );
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .ancestors_and_self()
            .map(NodeRef::handle)
            .next(),
        Some(child)
    );
    assert_eq!(
        ro.resolve(right)
            .unwrap()
            .descendants_and_self()
            .map(NodeRef::handle)
            .next(),
        Some(right)
    );
    let second = ro
        .resolve(right)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    assert_eq!(
        ro.resolve(second)
            .unwrap()
            .preceding_sibling_elements()
            .map(|element| element.as_node().handle())
            .next(),
        Some(child)
    );
    assert_eq!(
        ro.resolve(child)
            .unwrap()
            .following_sibling_elements()
            .map(|element| element.as_node().handle())
            .next(),
        Some(second)
    );
    assert_eq!(
        ro.resolve(right)
            .unwrap()
            .child_elements_expanded(ro.expanded_name(child).unwrap())
            .count(),
        1
    );
    let attr = ro
        .cursor_attributes(right)
        .find(|&id| ro.local_name(id) == Some("id"))
        .unwrap();
    assert_eq!(ro.node_text(attr).as_deref(), Some("7"));
}

#[test]
fn read_only_leaf_serialization_and_namespace_fallbacks() {
    let ro = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                "<!DOCTYPE r SYSTEM 'urn:system'><r><![CDATA[a<b]]><?target data?><!--note--></r>",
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
    let doctype = ro.cursor_first_child(ro.root_handle().as_node()).unwrap();
    let root = ro
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(ro.kind(doctype), NodeKind::DocumentType);
    assert_eq!(LegacyNavigator::doctype_info(&ro, root), None);
    assert_eq!(
        LegacyNavigator::doctype_info(&ro, doctype),
        Some(("r", None, Some("urn:system")))
    );
    assert_eq!(ro.node_text(doctype).as_deref(), None);
    assert_eq!(ro.node_text(root).as_deref(), None);
    assert!(ro.resolve(root).unwrap().value_as::<u32>().is_err());
    assert_eq!(
        ro.resolve(doctype).unwrap().to_xml_string().unwrap(),
        "\n<!DOCTYPE r SYSTEM \"urn:system\">"
    );
    let cdata = ro.cursor_first_child(root).unwrap();
    let pi = ro.cursor_next_sibling(cdata).unwrap();
    let comment = ro.cursor_next_sibling(pi).unwrap();
    assert_eq!(ro.kind(cdata), NodeKind::CData);
    assert_eq!(ro.node_text(cdata).as_deref(), Some("a<b"));
    assert_eq!(
        ro.resolve(cdata).unwrap().to_xml_string().unwrap(),
        "<![CDATA[a<b]]>"
    );
    assert_eq!(ro.node_text(pi).as_deref(), Some("data"));
    assert_eq!(ro.pi_target(pi), Some("target"));
    assert_eq!(
        ro.resolve(pi).unwrap().to_xml_string().unwrap(),
        "<?target data?>"
    );
    assert_eq!(ro.node_text(comment).as_deref(), Some("note"));
    assert_eq!(
        ro.resolve(comment).unwrap().to_xml_string().unwrap(),
        "<!--note-->"
    );
    assert_eq!(
        ro.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("http://www.w3.org/XML/1998/namespace"),
        Some("xml")
    );
    assert_eq!(
        ro.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:unknown"),
        None
    );
}

#[test]
fn read_only_document_order_and_processing_instruction_errors() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let root = ro
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = ro
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let b = ro
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    assert_eq!(ro.document_order(a, b), Ordering::Less);
    assert_eq!(ro.document_order(b, a), Ordering::Greater);
    assert_eq!(ro.document_order(a, a), Ordering::Equal);

    let mut doc = Document::new().unwrap();
    let root = doc.create_element("r").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let pi = doc.create_pi("bad target", "data").unwrap().into_handle();
    doc.edit(root).unwrap().append_child(pi).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).unwrap();
    let ro_pi = ro
        .cursor_first_child(
            ro.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap();
    assert!(ro.resolve(ro_pi).unwrap().to_xml_string().is_err());
}

#[test]
fn read_only_resource_parsing_matches_mutable_document() {
    use exemel::dom::LoadRequest;
    let mut handler = |request: LoadRequest<'_>| {
        match request {
            LoadRequest::Resource(request) => {
                assert_eq!(request.system_id(), "world.txt");
                request.provide("world");
            }
            #[cfg(feature = "xinclude")]
            LoadRequest::Include(_) => panic!("unexpected inclusion"),
            _ => panic!("unexpected future API variant"),
        }
        Ok(())
    };

    let xml = r#"<!DOCTYPE doc [<!ENTITY ext SYSTEM "world.txt">]><doc>hello &ext;</doc>"#;
    let parsed = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let plain = {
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
    assert!(
        !plain
            .string_value(
                plain
                    .document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            )
            .contains("world")
    );
    assert_eq!(
        parsed.root().as_node().string_value(),
        plain.root().as_node().string_value()
    );
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut handler),
        )
    }
    .unwrap();
    let ro = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut handler),
        )
    }
    .unwrap();
    assert_eq!(
        ro.string_value(
            ro.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        doc.string_value(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
    );
}

#[test]
fn read_only_string_serializers_match_writer_and_subtree_output() {
    let xml = "<?xml version=\"1.0\"?><!DOCTYPE r><r xmlns:p=\"urn:p\" id=\"7\"><p:x>t&amp;u</p:x><!--note--><?pi value?></r>";
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(ro.to_xml_string().unwrap(), doc.to_xml_string().unwrap());

    let root = ro
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let doc_root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = ro
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let doc_elem = doc
        .resolve(doc_root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        ro.resolve(elem).unwrap().to_xml_string().unwrap(),
        doc.resolve(doc_elem).unwrap().to_xml_string().unwrap()
    );
    let text = ro.cursor_first_child(elem).unwrap();
    assert_eq!(
        ro.resolve(text).unwrap().to_xml_string().unwrap(),
        "t&amp;u"
    );
    let comment = ro.cursor_next_sibling(elem).unwrap();
    assert_eq!(
        ro.resolve(comment).unwrap().to_xml_string().unwrap(),
        "<!--note-->"
    );
    let pi = ro.cursor_next_sibling(comment).unwrap();
    assert_eq!(
        ro.resolve(pi).unwrap().to_xml_string().unwrap(),
        "<?pi value?>"
    );
    let doctype = ro.cursor_first_child(ro.root_handle().as_node()).unwrap();
    assert_eq!(
        ro.resolve(doctype).unwrap().to_xml_string().unwrap(),
        doc.resolve(doc.cursor_first_child(doc.root_handle().as_node()).unwrap())
            .unwrap()
            .to_xml_string()
            .unwrap()
    );
    let attr = ro.cursor_first_attribute(root).unwrap();
    assert_eq!(ro.resolve(attr).unwrap().to_xml_string().unwrap(), "");
    let namespace = ro.cursor_first_namespace(root).unwrap();
    assert_eq!(ro.resolve(namespace).unwrap().to_xml_string().unwrap(), "");
    assert_eq!(
        ro.resolve(ro.root_handle())
            .unwrap()
            .to_xml_string()
            .unwrap(),
        doc.resolve(doc.root_handle())
            .unwrap()
            .to_xml_string()
            .unwrap()
    );
}

#[cfg(feature = "std")]
#[test]
fn read_only_write_file_streams_xml() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<r><x/></r>")).unwrap();
    let scratch = crate::scratch_dir::ScratchDir::new();
    let path = scratch.path().join("read-only.xml");
    ro.write_file(&path).unwrap();
    let xml = fs::read_to_string(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(xml, ro.to_xml_string().unwrap());
}

#[test]
fn read_only_store_matches_mutable_document_navigation() {
    for xml in [
        r#"<r a="1"><x>t</x><y><![CDATA[c]]></y></r>"#,
        r#"<r xmlns="u" xmlns:p="p"><p:x p:a="v"/><z><!--c--><?p d?></z></r>"#,
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
        let mut doc_nodes = Vec::new();
        let mut ro_nodes = Vec::new();
        collect(&doc, LegacyNavigator::root_handle(&doc), &mut doc_nodes);
        collect(&ro, LegacyNavigator::root_handle(&ro), &mut ro_nodes);
        assert_eq!(doc_nodes.len(), ro_nodes.len());

        for (&doc_node, &ro_node) in doc_nodes.iter().zip(&ro_nodes) {
            assert_eq!(
                LegacyNavigator::kind(&doc, doc_node),
                LegacyNavigator::kind(&ro, ro_node)
            );
            assert_eq!(doc_name(&doc, doc_node), ro_name(&ro, ro_node));
            assert_eq!(
                LegacyNavigator::string_value(&doc, doc_node),
                LegacyNavigator::string_value(&ro, ro_node)
            );
        }

        for (i, &doc_left) in doc_nodes.iter().enumerate() {
            for (j, &doc_right) in doc_nodes.iter().enumerate() {
                let ro_left = ro_nodes[i];
                let ro_right = ro_nodes[j];
                assert_eq!(
                    LegacyNavigator::document_order(&doc, doc_left, doc_right),
                    LegacyNavigator::document_order(&ro, ro_left, ro_right),
                );
            }
        }
    }
}

#[test]
fn same_node_distinguishes_distinct_cursors() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<r><a/></r>"))
        .expect("valid XML parses");
    let root = LegacyNavigator::root_handle(&ro);
    let top = LegacyNavigator::cursor_first_child(&ro, root).expect("document element");
    assert!(LegacyNavigator::same_node(&ro, root, root));
    // Distinct nodes must NOT compare equal (a constant `true` would break identity/`is`).
    assert!(!LegacyNavigator::same_node(&ro, root, top));
}

#[test]
fn namespace_prefixes_resolve_on_declaring_and_ancestor_elements() {
    // `a:top` declares and uses prefix `a` (the current-element resolution path); `a:child`
    // inherits it (the ancestor ns-stack path). Both must resolve to the same non-empty URI —
    // covering the `==` prefix comparisons and the `!uri.is_empty()` guards in both loops.
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<a:top xmlns:a="urn:a"><a:child/></a:top>"#,
    ))
    .expect("valid XML parses");
    let root = LegacyNavigator::root_handle(&ro);
    let top = LegacyNavigator::cursor_first_child(&ro, root).expect("top element");
    let child = LegacyNavigator::cursor_first_child(&ro, top).expect("child element");
    let top_ns = LegacyNavigator::expanded_name(&ro, top)
        .expect("top name")
        .namespace;
    let child_ns = LegacyNavigator::expanded_name(&ro, child)
        .expect("child name")
        .namespace;
    assert!(top_ns.is_some(), "declaring element lost its namespace");
    assert_eq!(top_ns, child_ns, "inherited namespace must match");
}

fn collect<N: Navigator>(nav: &N, node: NodeHandle, out: &mut Vec<NodeHandle>) {
    out.push(node);
    let mut ns = nav.cursor_first_namespace(node);
    while let Some(node) = ns {
        collect(nav, node, out);
        ns = nav.cursor_next_namespace(node);
    }
    let mut attr = nav.cursor_first_attribute(node);
    while let Some(node) = attr {
        collect(nav, node, out);
        attr = nav.cursor_next_attribute(node);
    }
    let mut child = nav.cursor_first_child(node);
    while let Some(node) = child {
        collect(nav, node, out);
        child = nav.cursor_next_sibling(node);
    }
}

#[test]
fn from_document_preserves_expanded_attribute_and_element_namespaces() {
    let mut source = Document::new().unwrap();
    let root = source
        .append_element_ns(Some("urn:element"), None, "root")
        .unwrap()
        .into_handle();
    {
        let mut edit = source.edit_element(root).unwrap();
        edit.set_attribute_ns(Some("urn:attribute"), None, "id", "7")
            .unwrap();
        edit.set_attribute_ns(Some("urn:other"), None, "id", "8")
            .unwrap();
        edit.set_attribute("id", "plain").unwrap()
    };

    let check = |doc: &Document| {
        let el = doc.document_element().expect("root element");
        assert_eq!(el.namespace_uri(), Some("urn:element"));
        assert_eq!(el.local_name(), "root");
        assert_eq!(
            el.attribute_ns(Some("urn:attribute"), "id").as_deref(),
            Some("7")
        );
        assert_eq!(
            el.attribute_ns(Some("urn:other"), "id").as_deref(),
            Some("8")
        );
        assert_eq!(el.attribute_ns(None, "id").as_deref(), Some("plain"));
        let attrs: Vec<_> = el
            .attributes()
            .map(|a| (a.namespace_uri(), a.local_name(), a.value().into_owned()))
            .collect();
        assert_eq!(
            attrs,
            vec![
                (Some("urn:attribute"), "id", "7".to_string()),
                (Some("urn:other"), "id", "8".to_string()),
                (None, "id", "plain".to_string()),
            ]
        );
    };

    let direct = Document::from_document(&source).unwrap();
    check(&direct);

    let ro = ReadOnlyDocument::from_document(&source).unwrap();
    let round_trip = Document::from_document(&ro).unwrap();
    check(&round_trip);
}

fn doc_name(doc: &Document, node: NodeHandle) -> Option<(Option<String>, String)> {
    doc.qname(node)
        .map(|name| (name.prefix.map(ToString::to_string), name.local.to_string()))
}

fn ro_name(ro: &ReadOnlyDocument, node: NodeHandle) -> Option<(Option<String>, String)> {
    ro.qname(node)
        .map(|name| (name.prefix.map(ToString::to_string), name.local.to_string()))
}

#[test]
fn read_only_navigator_all_axes() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:a="urn:a" xmlns:b="urn:b" p="1" q="2"><x/><y/></r>"#,
    ))
    .unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let root = LegacyNavigator::root_handle(&ro);
    let r = ro.cursor_first_child(root).unwrap();
    let ns1 = ro.cursor_first_namespace(r).unwrap();
    let ns2 = ro.cursor_next_namespace(ns1).unwrap();
    assert!(ro.cursor_next_namespace(ns2).is_none());
    let a1 = ro.cursor_first_attribute(r).unwrap();
    let a2 = ro.cursor_next_attribute(a1).unwrap();
    assert!(ro.cursor_next_attribute(a2).is_none());
    assert!(ro.expanded_name(a1).is_some());
    let x = ro.cursor_first_child(r).unwrap();
    let y = ro.cursor_next_sibling(x).unwrap();
    assert_eq!(ro.cursor_prev_sibling(y), Some(x));
    assert!(ro.cursor_prev_sibling(x).is_none());
    assert_eq!(ro.cursor_parent(x), Some(r));
    assert_eq!(ro.cursor_parent(root), None);
    assert!(ro.same_node(x, x));
    assert_ne!(ro.document_order(x, y), Ordering::Greater);
}

#[test]
fn read_only_element_by_id_matches_document_semantics() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r><plain id="plain"/><xml xml:id="xml"/><decl code="decl"/></r>"#,
    ))
    .unwrap();
    doc.declare_id_attribute(None, "code").unwrap();

    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    assert!(
        ro.element_by_id("plain")
            .map(|element| element.as_node().handle())
            .is_none()
    );
    let xml = ro
        .element_by_id("xml")
        .map(|element| element.as_node().handle())
        .unwrap();
    assert_eq!(ro_name(&ro, xml), Some((None, "xml".to_string())));
    let decl = ro
        .element_by_id("decl")
        .map(|element| element.as_node().handle())
        .unwrap();
    assert_eq!(ro_name(&ro, decl), Some((None, "decl".to_string())));

    let direct = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<r><plain id="plain"/><xml xml:id="xml"/></r>"#,
    ))
    .unwrap();
    assert!(
        direct
            .element_by_id("plain")
            .map(|element| element.as_node().handle())
            .is_none()
    );
    let xml = direct
        .element_by_id("xml")
        .map(|element| element.as_node().handle())
        .unwrap();
    assert_eq!(ro_name(&direct, xml), Some((None, "xml".to_string())));
}

/// The direct-parse paths build the packed store straight from the event stream, so they must
/// absorb the DTD's `ATTLIST ... ID` declarations themselves. Going through `Document` picks them
/// up for free, which is what hid this: only `xml:id` was ever indexed on the direct paths.
#[test]
fn read_only_direct_parse_honours_dtd_declared_id_attributes() {
    const XML: &str = r#"<!DOCTYPE r [<!ATTLIST item key ID #IMPLIED>]><r><item key="k1"/></r>"#;

    let via_document = ReadOnlyDocument::from_document(
        &Document::parse(StringEventReader::from_str(XML)).unwrap(),
    )
    .expect("document fits read-only storage");
    assert!(
        via_document
            .element_by_id("k1")
            .map(|element| element.as_node().handle())
            .is_some(),
        "baseline: the mutable document resolves DTD-declared IDs"
    );

    assert!(
        ReadOnlyDocument::parse(StringEventReader::from_str(XML))
            .unwrap()
            .element_by_id("k1")
            .map(|element| element.as_node().handle())
            .is_some(),
        "parse_str must resolve DTD-declared IDs"
    );
}

#[test]
fn read_only_string_value_over_doctype_and_all_children() {
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<!DOCTYPE r SYSTEM \"s\"><r>hi</r>",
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
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let root = LegacyNavigator::root_handle(&ro);
    let mut child = ro.cursor_first_child(root);
    while let Some(node) = child {
        let _ = LegacyNavigator::string_value(&ro, node);
        child = ro.cursor_next_sibling(node);
    }
    assert!(!LegacyNavigator::string_value(&ro, root).is_empty());
}

const SAMPLES: &[&str] = &[
    r#"<r a="1"><x>t</x><y><![CDATA[c]]></y></r>"#,
    r#"<r xmlns="u" xmlns:p="p"><p:x p:a="v"/><z><!--c--><?p d?></z></r>"#,
    r#"<?xml version="1.0"?><doc><a><b id="x">deep<c/></b></a><?pi data?><!--tail--></doc>"#,
];

/// Assert two read-only stores are structurally identical (kind, name, PI target, namespace name,
/// string-value, and document order) over a full preorder walk.
fn assert_ro_equal(a: &ReadOnlyDocument, b: &ReadOnlyDocument) {
    let mut an = Vec::new();
    let mut bn = Vec::new();
    collect(a, LegacyNavigator::root_handle(a), &mut an);
    collect(b, LegacyNavigator::root_handle(b), &mut bn);
    assert_eq!(an.len(), bn.len(), "node counts differ");
    for (&x, &y) in an.iter().zip(&bn) {
        assert_eq!(LegacyNavigator::kind(a, x), LegacyNavigator::kind(b, y));
        assert_eq!(ro_name(a, x), ro_name(b, y));
        assert_eq!(
            a.pi_target(x).map(str::to_string),
            b.pi_target(y).map(str::to_string)
        );
        assert_eq!(
            a.namespace_node_name(x).map(str::to_string),
            b.namespace_node_name(y).map(str::to_string)
        );
        assert_eq!(
            LegacyNavigator::string_value(a, x),
            LegacyNavigator::string_value(b, y)
        );
    }
    for (i, &al) in an.iter().enumerate() {
        for (j, &ar) in an.iter().enumerate() {
            assert_eq!(
                LegacyNavigator::document_order(a, al, ar),
                LegacyNavigator::document_order(b, bn[i], bn[j]),
            );
        }
    }
}

#[test]
fn direct_parse_matches_from_document() {
    for xml in SAMPLES {
        let from_doc = ReadOnlyDocument::from_document(
            &Document::parse(StringEventReader::from_str(xml)).unwrap(),
        )
        .expect("document fits read-only storage");
        let direct = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_ro_equal(&from_doc, &direct);
    }
}

#[test]
fn parse_options_and_recover() {
    // hardened options parse a DTD-free doc fine.
    let hardened = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::hardened()));
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                SAMPLES[0],
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    assert_eq!(
        LegacyNavigator::kind(&hardened, LegacyNavigator::root_handle(&hardened)),
        NodeKind::Document
    );

    // recover mode tolerates a mismatched end tag.
    let recovered = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(DocumentOptions::from(
            ReaderOptions::default().with_recover(true),
        ));
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                "<a><b></a>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    let expected = ReadOnlyDocument::from_document(
        &{
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::from(ReaderOptions::default().with_recover(true)),
            );
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    "<a><b></a>",
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap(),
    )
    .expect("document fits read-only storage");
    assert_ro_equal(&expected, &recovered);
}

#[test]
#[cfg(feature = "std")]
fn parse_file_reads_a_fixture_and_preserves_open_errors() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest.join("tests/dom/data/read_only_parse_file.xml");
    let ro = IoEventReader::from_file(&fixture)
        .and_then(ReadOnlyDocument::parse)
        .unwrap();
    let root = ro
        .cursor_first_child(LegacyNavigator::root_handle(&ro))
        .unwrap();
    assert_eq!(LegacyNavigator::string_value(&ro, root), "fixture");

    let missing = manifest.join("tests/dom/data/does-not-exist.xml");
    let err = IoEventReader::from_file(missing)
        .and_then(ReadOnlyDocument::parse)
        .unwrap_err();
    assert!(
        err.to_string().contains("No such file") || err.to_string().contains("cannot find"),
        "the filesystem cause should be retained: {err}"
    );
}

#[test]
#[cfg(feature = "std")]
fn parse_file_options_preserve_read_only_parity() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture = manifest.join("tests/dom/data/read_only_parse_file.xml");
    let xml = include_str!("data/read_only_parse_file.xml");
    let expected = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let doc = {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::default()));
        IoEventReader::from_file_with_options(
            &fixture,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| ReadOnlyDocument::parse_with_options(reader, load_options, None))
    }
    .unwrap();
    assert_ro_equal(&expected, &doc);
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(DocumentOptions::from(
            ReaderOptions::default().with_max_document_size(1),
        ));
        IoEventReader::from_file_with_options(
            &fixture,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| ReadOnlyDocument::parse_with_options(reader, load_options, None))
    }
    .unwrap_err();
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(ReaderOptions::default()));
        IoEventReader::from_file_with_options(
            fixture.with_extension("missing"),
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| ReadOnlyDocument::parse_with_options(reader, load_options, None))
    }
    .unwrap_err();
}

#[test]
fn deep_string_value_does_not_overflow_stack() {
    // Both the mutable Document and the read-only store must compute string_value over a very
    // deep tree without overflowing the native stack (iterative traversal). Run on a small
    // (256 KiB) stack so a recursive implementation would abort here.
    let depth = 4000usize;
    thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut xml = String::new();
            for _ in 0..depth {
                xml.push_str("<a>");
            }
            xml.push('x');
            for _ in 0..depth {
                xml.push_str("</a>");
            }
            // Build a genuinely deep tree by lifting the reader's nesting cap; this test exercises
            // the *traversal* (which must be iterative), not the parser's depth guard.
            let opts = ReaderOptions::default().with_max_depth(usize::MAX);
            let doc = {
                let load_options: &DocumentLoadOptions =
                    &DocumentLoadOptions::from(DocumentOptions::from(opts));
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        &xml,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap();
            let root = doc.root_handle().as_node();
            assert_eq!(LegacyNavigator::string_value(&doc, root), "x");
            let ro =
                ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
            let ro_root = <ReadOnlyDocument as LegacyNavigator>::root_handle(&ro);
            assert_eq!(LegacyNavigator::string_value(&ro, ro_root), "x");
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn read_only_try_from_document() {
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<!DOCTYPE r SYSTEM \"sys\"><r><?pi data?><a/>text</r>",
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
    let ro = ReadOnlyDocument::try_from(&doc).unwrap();
    let root = LegacyNavigator::root_handle(&ro);
    assert_eq!(LegacyNavigator::kind(&ro, root), NodeKind::Document);
}

#[test]
fn read_only_navigator_non_name_nodes_and_namespace_bindings() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:d" xmlns:p="urn:p" p:a="1"><p:c><?pi data?></p:c></r>"#,
    ))
    .unwrap();
    let root = LegacyNavigator::root_handle(&ro);
    assert!(LegacyNavigator::expanded_name(&ro, root).is_none());
    assert!(LegacyNavigator::qname(&ro, root).is_none());
    assert!(LegacyNavigator::pi_target(&ro, root).is_none());
    assert!(LegacyNavigator::namespace_node_name(&ro, root).is_none());
    assert!(LegacyNavigator::namespace_binding(&ro, root).is_none());

    let elem = ro.cursor_first_child(root).unwrap();
    let default_ns = ro.cursor_first_namespace(elem).unwrap();
    let prefixed_ns = ro.cursor_next_namespace(default_ns).unwrap();
    assert_eq!(
        LegacyNavigator::namespace_node_name(&ro, default_ns),
        Some("")
    );
    assert_eq!(
        LegacyNavigator::namespace_node_name(&ro, prefixed_ns),
        Some("p")
    );
    assert_eq!(
        LegacyNavigator::namespace_binding(&ro, default_ns),
        Some((None, "urn:d"))
    );
    assert_eq!(
        LegacyNavigator::namespace_binding(&ro, prefixed_ns),
        Some((Some("p"), "urn:p"))
    );

    let child = ro.cursor_first_child(elem).unwrap();
    let pi = ro.cursor_first_child(child).unwrap();
    assert_eq!(LegacyNavigator::pi_target(&ro, pi), Some("pi"));
    assert_eq!(LegacyNavigator::string_value(&ro, pi), "data");
    let attr = ro.cursor_first_attribute(elem).unwrap();
    assert_eq!(LegacyNavigator::string_value(&ro, attr), "1");
}

#[test]
fn read_only_direct_parse_doctype_errors_and_trait_interner() {
    let ro = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        ReadOnlyDocument::parse_with_options(
            StringEventReader::from_str_with_options(
                "<!DOCTYPE r SYSTEM \"sys\"><r/>",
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
    let root = LegacyNavigator::root_handle(&ro);
    let doctype = ro.cursor_first_child(root).unwrap();
    assert_eq!(LegacyNavigator::kind(&ro, doctype), NodeKind::DocumentType);
    assert_eq!(LegacyNavigator::string_value(&ro, doctype), "");
    assert!(ptr::eq(
        ro.document_element().unwrap().qname().local.as_ptr(),
        NavigatorExt::document_element(&ro)
            .unwrap()
            .qname()
            .local
            .as_ptr()
    ));
    assert!(ReadOnlyDocument::parse(StringEventReader::from_str("<r>")).is_err());
}

#[test]
fn read_only_descendant_iterator_stays_within_the_subtree() {
    let doc = Document::parse(StringEventReader::from_str("<r><a><b/></a><c/></r>")).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let r = LegacyNavigator::document_element_handle(&ro).unwrap();
    let a = LegacyNavigator::cursor_first_child(&ro, r).unwrap();
    let b = LegacyNavigator::cursor_first_child(&ro, a).unwrap();
    // `Descendants` (the NavigatorExt default, used by the read-only store) must not leak into `a`'s
    // following sibling `c`.
    assert_eq!(ro.cursor_descendants(a).collect::<Vec<_>>(), vec![b]);
    assert_eq!(
        LegacyNavigatorExt::cursor_descendants(&ro, a).collect::<Vec<_>>(),
        vec![b]
    );
}

/// The packed store must carry the DTD's unparsed-entity table like the mutable one does.
///
/// The `Navigator` defaults (`false` and `None`) would break XSLT `unparsed-entity-uri()` and
/// `xs:ENTITY` validation. Every construction path is checked because each absorbs DTD state
/// separately and three bypass `Document` entirely.
#[test]
fn read_only_store_carries_the_dtd_unparsed_entity_table() {
    const XML: &str = r#"<!DOCTYPE r [
        <!NOTATION png SYSTEM "image/png">
        <!ENTITY logo SYSTEM "logo.png" NDATA png>
    ]><r ref="logo"/>"#;

    let check = |what: &str, ro: &ReadOnlyDocument| {
        assert!(
            ro.is_unparsed_entity("logo"),
            "{what}: declared NDATA entity must be reported as unparsed"
        );
        assert_eq!(
            ro.unparsed_entity_uri("logo"),
            Some("logo.png"),
            "{what}: unparsed-entity-uri() must return the declared system identifier"
        );
        assert!(
            !ro.is_unparsed_entity("absent"),
            "{what}: an undeclared name must still report false"
        );
        assert_eq!(
            ro.unparsed_entity_uri("absent"),
            None,
            "{what}: an undeclared name must still return None"
        );
    };

    let doc = Document::parse(StringEventReader::from_str(XML)).unwrap();
    assert!(
        doc.is_unparsed_entity("logo"),
        "baseline: the mutable document records the NDATA entity"
    );

    check(
        "from_document",
        &ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage"),
    );
    check(
        "parse_str",
        &ReadOnlyDocument::parse(StringEventReader::from_str(XML)).unwrap(),
    );
    let mut parser = ReadOnlyByteParser::new().unwrap();
    assert!(parser.push(XML).unwrap().next_item().is_none());
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
        unreachable!("no resources requested");
    };
    check("ReadOnlyByteParser", &doc);
}

#[test]
fn read_only_descendant_callbacks_visit_subtrees_and_skip_attributes() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<r a='1'><a x='1'><b/></a><c y='1'/></r>",
    ))
    .unwrap();
    let r = LegacyNavigator::document_element_handle(&ro).unwrap();
    let mut children = ro
        .child_elements(r)
        .map(|element| element.as_node().handle());
    let a = children.next().unwrap();
    let c = children.next().unwrap();
    let b = ro
        .child_elements(a)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attr = ro.cursor_first_attribute(r).unwrap();

    assert_eq!(ro.attribute_count(r), 1);
    assert!(ro.cursor_descendants(attr).next().is_none());
    assert!(ro.cursor_descendants(b).next().is_none());

    let mut descendants = Vec::new();
    ro.cursor_for_each_descendant(a, &mut |node| descendants.push(node));
    assert_eq!(descendants, [b]);
    ro.cursor_for_each_descendant(attr, &mut |_| {
        panic!("an attribute has no child-axis descendants");
    });

    let mut counted = Vec::new();
    ro.cursor_for_each_descendant_with_attribute_count(
        ro.root_handle().as_node(),
        &mut |node, count| {
            counted.push((node, count));
        },
    );
    assert_eq!(counted, [(r, 1), (a, 1), (b, 0), (c, 1)]);
    let mut subtree = Vec::new();
    ro.cursor_for_each_descendant_with_attribute_count(a, &mut |node, count| {
        subtree.push((node, count));
    });
    assert_eq!(subtree, [(b, 0)]);
    ro.cursor_for_each_descendant_with_attribute_count(attr, &mut |_, _| {
        panic!("an attribute has no child-axis descendants");
    });
}

#[test]
fn read_only_conversion_preserves_fluent_edits_and_declaration() {
    let mut mutable = Document::parse(StringEventReader::from_str(
        r#"<?xml version="1.0"?><book/>"#,
    ))
    .unwrap();
    let book = mutable.document_element_handle().unwrap();
    mutable
        .edit(book.as_node())
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("id", "a")
        .unwrap()
        .append_element_with("title", |title| title.set_text("Dune"))
        .unwrap();
    let read_only = ReadOnlyDocument::from_document(&mutable).unwrap();

    assert_eq!(read_only.declaration(), mutable.declaration());
    let book = read_only
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        read_only
            .resolve(book)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("id")
            .as_deref(),
        Some("a")
    );
    let title = read_only.cursor_first_child(book).unwrap();
    assert_eq!(read_only.local_name(title), Some("title"));
    assert_eq!(read_only.string_value(title), "Dune");

    let mut mutable_empty = Document::new().unwrap();
    mutable_empty.append_element("empty").unwrap();
    let empty = ReadOnlyDocument::from_document(&mutable_empty).unwrap();
    assert!(
        empty
            .document_element_handle()
            .map(ElementHandle::as_node)
            .is_some()
    );
    assert_eq!(empty.declaration(), None);
}

#[test]
fn read_only_conversion_preserves_node_boundaries_and_attributes() {
    let mut mutable = Document::new().unwrap();
    mutable
        .append_element_with("root", |root| {
            root.append_element_with("child", |child| child.set_text("first"))?
                .set_attribute("a", "old")?;
            root.append_text("one")?;
            root.append_text("two")?;
            root.set_attribute("a", "new")
        })
        .unwrap();
    let packed = ReadOnlyDocument::from_document(&mutable).unwrap();
    let m = mutable
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = packed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        packed.qname(p).and_then(|name| name.prefix),
        mutable.qname(m).and_then(|name| name.prefix)
    );
    assert_eq!(packed.namespace_uri(p), mutable.namespace_uri(m));
    assert_eq!(
        packed
            .resolve(p)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("a")
            .as_deref(),
        Some("new")
    );
    assert_eq!(packed.attribute_count(p), mutable.attribute_count(m));
    assert_eq!(packed.attribute_count(p), 1);
    assert_eq!(packed.cursor_children(p).count(), 3);
    assert_eq!(
        packed.cursor_children(p).count(),
        mutable.cursor_children(m).count()
    );
    assert_eq!(
        packed.resolve(p).unwrap().to_xml_string().unwrap(),
        mutable.resolve(m).unwrap().to_xml_string().unwrap()
    );

    let mut mutable_prefixed = Document::new().unwrap();
    mutable_prefixed
        .append_element_ns_with(None, Some("p"), "root", |root| root.set_text("value"))
        .unwrap();
    let prefixed = ReadOnlyDocument::from_document(&mutable_prefixed).unwrap();
    let root = prefixed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(prefixed.qname(root).and_then(|name| name.prefix), Some("p"));
    assert_eq!(prefixed.namespace_uri(root), None);
}

#[test]
fn read_only_conversion_preserves_replaced_attributes_and_mixed_content() {
    let mut mutable = Document::new().unwrap();
    mutable
        .append_element_with("root", |root| {
            root.set_attribute("first", "old")?
                .set_attribute("second", "two")?
                .set_attribute("first", "new")?
                .set_attribute("third", "three")?;
            root.append_text("borrowed")?;
            root.append_text(String::from("owned"))?;
            for value in ["one", "two"] {
                root.append_element_with("item", |item| item.set_text(value))?;
            }
            root.append_element_with("entry", |entry| entry.set_text(String::from("three")))
        })
        .unwrap();
    let packed = ReadOnlyDocument::from_document(&mutable).unwrap();
    let m = mutable
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p = packed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    for (name, expected) in [("first", "new"), ("second", "two"), ("third", "three")] {
        assert_eq!(
            mutable
                .resolve(m)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute(name)
                .as_deref(),
            Some(expected)
        );
        assert_eq!(
            packed
                .resolve(p)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute(name)
                .as_deref(),
            Some(expected)
        );
    }
    assert_eq!(packed.attribute_count(p), 3);
    assert_eq!(
        packed.cursor_children(p).count(),
        mutable.cursor_children(m).count()
    );
    assert_eq!(packed.string_value(p), "borrowedownedonetwothree");
    assert_eq!(
        packed.resolve(p).unwrap().to_xml_string().unwrap(),
        mutable.resolve(m).unwrap().to_xml_string().unwrap()
    );
}

/// [`ReadOnlyDocument`](exemel::dom::ReadOnlyDocument), the compact cross-thread share form, must
/// likewise be `Send + Sync`.
#[test]
fn read_only_document_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ReadOnlyDocument>();

    let doc =
        Document::parse(StringEventReader::from_str("<r><a>x</a></r>")).expect("document parses");
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let joined = thread::spawn(move || {
        LegacyNavigatorExt::cursor_descendants(&ro, ro.root_handle().as_node()).count()
    })
    .join()
    .expect("thread completes");
    assert_eq!(joined, 3);
}

#[test]
fn typed_resolvers_need_only_the_read_only_store() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r a="1">t</r>"#))
        .expect("valid XML");
    let root = doc.document_element().expect("root");
    let attribute = root.attributes().next().expect("attribute").handle();
    assert_eq!(
        doc.resolve_attribute(attribute).expect("attribute").value(),
        "1"
    );
    let text = root
        .as_node()
        .first_child()
        .and_then(NodeRef::as_text)
        .expect("text");
    assert_eq!(
        doc.resolve_text(text.handle())
            .expect("text")
            .as_node()
            .string_value(),
        "t"
    );

    let other = ReadOnlyDocument::parse(StringEventReader::from_str("<o/>")).expect("valid");
    assert_eq!(
        other
            .resolve_attribute(attribute)
            .expect_err("handle of another document"),
        NodeAccessError::InvalidHandle
    );
}
