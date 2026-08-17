//! Copying trees between documents with `from_nav`, `clone_deep`, and `append_document`.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt as _};
use core::cmp::Ordering;
use exemel::dom::Document;
use exemel::dom::DocumentHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::DocumentLoadOptions;
use exemel::dom::ElementHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::LoadRequest;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;

#[test]
fn from_nav_replays_comment_nodes() {
    // `from_document` rebuilds a Document by replaying a source tree through the append sink; the
    // Comment match arm must emit comment nodes (deleting it silently drops them).
    let src = Document::parse(StringEventReader::from_str("<r><!--hello--><c/></r>")).unwrap();
    let copy = Document::from_document(&src).unwrap();
    let r = copy
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let comment = copy
        .cursor_children(r)
        .find(|&n| copy.kind(n) == NodeKind::Comment)
        .expect("comment node should be replayed");
    assert_eq!(copy.string_value(comment), "hello");
}

#[test]
fn from_nav_replays_cdata_nodes() {
    // The CData match arm must emit CDATA nodes (deleting it silently drops them, or would
    // wrongly fall through to `_ => {}`).
    let src = Document::parse(StringEventReader::from_str(
        "<r><![CDATA[raw & unescaped]]><c/></r>",
    ))
    .unwrap();
    let copy = Document::from_document(&src).unwrap();
    let r = copy
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let cdata = copy
        .cursor_children(r)
        .find(|&n| copy.kind(n) == NodeKind::CData)
        .expect("CDATA node should be replayed");
    assert_eq!(copy.string_value(cdata), "raw & unescaped");
}

#[test]
fn from_nav_preserves_declaration_and_unparsed_entities() {
    let source = Document::parse(StringEventReader::from_str(
        r#"<?xml version="1.0"?><!DOCTYPE r [
            <!NOTATION png SYSTEM "image/png">
            <!ENTITY logo SYSTEM "logo.png" NDATA png>
        ]><r/>"#,
    ))
    .unwrap();
    let copy = Document::from_document(&source).unwrap();
    assert_eq!(copy.declaration(), source.declaration());
    assert_eq!(copy.unparsed_entity_uri("logo"), Some("logo.png"));
    assert!(!copy.is_unparsed_entity("missing"));

    #[cfg(feature = "readonly-dom")]
    {
        let read_only =
            ReadOnlyDocument::from_document(&source).expect("document fits read-only storage");
        let copy = Document::from_document(&read_only).unwrap();
        assert_eq!(copy.declaration(), source.declaration());
        assert_eq!(copy.unparsed_entity_uri("logo"), Some("logo.png"));
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn from_nav_clone_deep_and_append_document_preserve_meaningful_nodes() {
    let source = r#"<?xml version="1.0"?>
<!DOCTYPE r [<!ATTLIST r code ID #IMPLIED>]>
<r xmlns:p="urn:p" p:a="1" code="rid">text<![CDATA[cdata]]><!--comment--><?pi data?></r>"#;
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
    let from_ro = Document::from_document(&ro).unwrap();
    let copied_root = from_ro
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(from_ro.local_name(copied_root), Some("r"));
    assert_eq!(
        from_ro
            .resolve(copied_root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("code")
            .as_deref(),
        Some("rid")
    );
    assert_eq!(
        from_ro
            .resolve(copied_root)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert_eq!(from_ro.string_value(copied_root), "textcdata");
    assert!(from_ro.to_xml_string().unwrap().contains("<?pi data?>"));

    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
    let clone = doc.clone_deep().unwrap();
    assert_eq!(clone.to_xml_string().unwrap(), doc.to_xml_string().unwrap());
    assert_eq!(
        clone
            .element_by_id("rid")
            .map(|element| element.as_node().handle())
            .map(|n| clone.local_name(n)),
        Some(Some("r"))
    );

    let mut arena = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
    let copied_doc_root = arena
        .append_document(&doc)
        .map(DocumentHandle::as_node)
        .unwrap();
    let appended = arena
        .resolve(copied_doc_root)
        .unwrap()
        .element_by_id("rid")
        .map(|element| element.as_node().handle())
        .unwrap();
    assert_eq!(arena.local_name(appended), Some("r"));
    assert_eq!(
        arena.resolve(appended).unwrap().root_of().handle(),
        copied_doc_root
    );
    assert_eq!(
        arena
            .resolve(appended)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert!(
        arena
            .resolve(copied_doc_root)
            .unwrap()
            .to_xml_string()
            .unwrap()
            .contains("<!DOCTYPE r")
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
#[expect(clippy::panic, reason = "reject unexpected resource request variants")]
fn navigator_replay_retains_doctype_and_unparsed_entity_metadata() {
    let source = { let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default(); ReadOnlyDocument::parse_with_options(StringEventReader::from_str_with_options("<?xml version='1.0'?><!DOCTYPE r SYSTEM 'urn:external' [<!NOTATION png SYSTEM 'urn:png'><!ENTITY logo SYSTEM 'logo.png' NDATA png>]><r/>", load_options.document_options().reader_options()), load_options, Some(&mut |request| {
           match request {
               LoadRequest::Resource(request) => request.unavailable(),
               #[cfg(feature = "xinclude")]
               LoadRequest::Include(_) => unreachable!("inclusion loading is disabled"),
               _ => panic!("unexpected future API variant"),
           }
           Ok(())
       })) }
    .unwrap();
    let replayed = Document::from_document(&source).unwrap();
    assert_eq!(replayed.declaration(), source.declaration());
    let doctype = replayed
        .cursor_first_child(replayed.root_handle().as_node())
        .unwrap();
    assert_eq!(replayed.kind(doctype), NodeKind::DocumentType);
    assert_eq!(
        LegacyNavigator::doctype_info(&replayed, doctype),
        Some(("r", None, Some("urn:external")))
    );
    assert_eq!(replayed.unparsed_entity_uri("logo"), Some("logo.png"));
    assert!(
        replayed
            .to_xml_string()
            .unwrap()
            .contains("<!DOCTYPE r SYSTEM \"urn:external\">")
    );
    assert_eq!(
        replayed.document_order(
            doctype,
            replayed
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        Ordering::Less
    );
}

#[test]
fn clone_deep_and_repeated_append_document_reproduce_every_name() {
    use exemel::stream::adapters::StringEventReader;
    let source = Document::parse(StringEventReader::from_str(
        r#"<p:r xmlns:p="urn:p" p:a="1" b="2"><p:c b="3"><d/>t</p:c><d p:a="4"/><?pi x?><!--c--></p:r>"#,
    ))
    .unwrap();
    let expected = source.root().as_node().to_xml_string().unwrap();
    let clone = source.clone_deep().unwrap();
    assert_eq!(clone.root().as_node().to_xml_string().unwrap(), expected);

    // The host interns `d` and `b` before the source's names, so every copied atom moves.
    let mut host = Document::parse(StringEventReader::from_str(
        "<d b='0' xmlns:q='urn:q'><q:zz/></d>",
    ))
    .unwrap();
    let host_xml = host.to_xml_string().unwrap();
    let first = host.append_document(&source).unwrap();
    let second = host.append_document(&clone).unwrap();
    for root in [first, second] {
        let copied = host.resolve(root.as_node()).unwrap();
        assert_eq!(copied.to_xml_string().unwrap(), expected);
    }
    assert_eq!(host.to_xml_string().unwrap(), host_xml);
}

#[test]
fn append_document_preserves_materialized_namespace_axes() {
    let mut secondary = Document::parse(StringEventReader::from_str(
        "<aux xmlns:p='urn:p'><p:child xmlns:q='urn:q'/></aux>",
    ))
    .unwrap();
    secondary.materialize_namespace_nodes().unwrap();
    let secondary_root = secondary
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let secondary_child = secondary.cursor_first_child(secondary_root).unwrap();

    let mut combined = Document::parse(StringEventReader::from_str("<host/>")).unwrap();
    let secondary_doc = combined
        .append_document(&secondary)
        .map(DocumentHandle::as_node)
        .unwrap();
    let copied_root = combined.cursor_first_child(secondary_doc).unwrap();
    let copied_child = combined.cursor_first_child(copied_root).unwrap();
    for (original, copied) in [
        (secondary_root, copied_root),
        (secondary_child, copied_child),
    ] {
        let source_axis = secondary.cursor_namespace_axis_nodes(original).unwrap();
        let copied_axis = combined.cursor_namespace_axis_nodes(copied).unwrap();
        assert_eq!(copied_axis.len(), source_axis.len());
        let names: Vec<_> = copied_axis
            .iter()
            .map(|&ns| {
                assert_eq!(combined.cursor_parent(ns), Some(copied));
                combined.namespace_node_name(ns).unwrap().to_owned()
            })
            .collect();
        assert!(names.contains(&"p".to_owned()));
        assert!(names.contains(&"xml".to_owned()));
    }
    assert_eq!(
        combined.document_order(copied_root, copied_child),
        Ordering::Less
    );
}

#[test]
fn from_nav_preserves_nested_namespace_scope_exactly() {
    let source = Document::parse(StringEventReader::from_str(r#"<s:root xmlns:s="urn:s" xmlns="urn:d" xmlns:p="urn:p"><p:child p:a="1"><reset xmlns=""><plain/></reset><after/></p:child></s:root>"#))
    .unwrap();
    let copy = Document::from_document(&source).unwrap();
    let root = copy
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = copy
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let mut child_children = copy
        .child_elements(child)
        .map(|element| element.as_node().handle());
    let reset = child_children.next().unwrap();
    let after = child_children.next().unwrap();
    let plain = copy
        .child_elements(reset)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let child_attr = copy.cursor_attributes(child).next().unwrap();

    assert_eq!(copy.namespace_uri(root), Some("urn:s"));
    assert_eq!(copy.namespace_uri(child), Some("urn:p"));
    assert_eq!(copy.namespace_uri(child_attr), Some("urn:p"));
    assert_eq!(copy.namespace_uri(reset), None);
    assert_eq!(copy.namespace_uri(plain), None);
    assert_eq!(copy.namespace_uri(after), Some("urn:d"));
    assert_eq!(
        copy.resolve(after)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some("p")),
        Some("urn:p")
    );
    assert!(
        copy.resolve(root)
            .unwrap()
            .to_xml_string()
            .unwrap()
            .contains(r#"xmlns="""#),
        "default namespace undeclaration was lost"
    );
}
