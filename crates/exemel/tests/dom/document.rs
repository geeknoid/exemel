//! Document-level accessors, metadata, structural invariants, and debug output.
#![expect(
    clippy::bool_assert_comparison,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use std::borrow::Cow;

use crate::support::rich_document;
use crate::support::tree_invariants::{INVARIANT_SAMPLES, assert_tree_invariants};
use exemel::dom::Document;
use exemel::dom::DocumentHandle;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::ElementHandle;
use exemel::dom::ElementRef;
use exemel::dom::LoadRequest;
use exemel::dom::Navigator;
use exemel::dom::NodeHandle;
use exemel::dom::NodeRef;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "std")]
use std::thread;

#[test]
fn documents_keep_send_and_sync_with_either_cache_backend() {
    fn require<T: Send + Sync>() {}
    require::<Document>();
}

#[test]
fn owned_strings_work_in_public_dom_queries() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:p' id='a'><item/></r>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let name = String::from("id");
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute(&name)
            .as_deref(),
        Some("a")
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute(name)
            .as_deref(),
        Some("a")
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .child_elements_named(String::from("item"))
            .count(),
        1
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace(String::from("urn:p")),
        Some("p")
    );
    assert_eq!(
        doc.element_by_id(String::from("a"))
            .map(|element| element.as_node().handle()),
        None
    );
    doc.edit(root)
        .unwrap()
        .append_events(StringEventReader::from_str("<more/>"))
        .unwrap();
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .children()
            .last()
            .unwrap()
            .local_name(),
        Some("more")
    );
}

#[test]
fn adjacent_character_data_forms_one_text_node() {
    // XPath §5.7 / XML data model: character data split across entity/char-reference boundaries is a
    // single text node, so `xxx&a;&b;yyy` yields one text node "xxxabyyy", not four.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<!DOCTYPE d [<!ENTITY a "a"><!ENTITY b "b">]><d><e>xxx&a;&b;yyy</e></d>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let e = doc
        .cursor_children(root)
        .find(|&c| doc.local_name(c) == Some("e"))
        .unwrap();
    let texts: Vec<_> = doc
        .cursor_children(e)
        .filter(|&c| doc.kind(c) == NodeKind::Text)
        .collect();
    assert_eq!(
        texts.len(),
        1,
        "entity-split text must coalesce into one node"
    );
    assert_eq!(doc.node_text(texts[0]).as_deref(), Some("xxxabyyy"));
}

#[test]
fn xml_lang_is_a_direct_accessor_and_scope_is_the_caller_s_ancestor_walk() {
    // XML §2.12 gives `xml:lang` a *scope*: it applies to the element carrying it and to every
    // descendant, until overridden by a nearer declaration. `Document::xml_lang` deliberately does
    // not implement that -- it reports only the attribute actually present on the element -- and
    // the distinction matters, because a caller that treats it as the in-scope language will read
    // `None` for most of a document that is entirely in one language.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:lang="en"><c><g/></c><d xml:lang="fr"><h/></d><e lang="de"/></r>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let undeclared = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let undeclared_child = doc
        .child_elements(undeclared)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let redeclared = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let redeclared_child = doc
        .child_elements(redeclared)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let no_namespace_lang = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(2)
        .unwrap();

    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        Some("en")
    );
    assert_eq!(
        doc.resolve(redeclared)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        Some("fr")
    );
    assert_eq!(
        doc.resolve(undeclared)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        None
    );
    assert_eq!(
        doc.resolve(undeclared_child)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        None
    );
    assert_eq!(
        doc.resolve(redeclared_child)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        None
    );
    // A no-namespace `lang` attribute is a different attribute and must not be picked up.
    assert_eq!(
        doc.resolve(no_namespace_lang)
            .unwrap()
            .as_element()
            .and_then(ElementRef::xml_lang)
            .as_deref(),
        None
    );

    // Scope is therefore composed by the caller, as the nearest `xml:lang` on the
    // ancestor-or-self axis. Spelling that out here pins both halves of the contract: what the
    // accessor returns, and what the standard behaviour built on it has to look like.
    let in_scope = |node| {
        doc.resolve(node)
            .unwrap()
            .ancestors_and_self()
            .map(NodeRef::handle)
            .find_map(|ancestor| {
                doc.resolve(ancestor)
                    .unwrap()
                    .as_element()
                    .and_then(ElementRef::xml_lang)
            })
            .map(Cow::into_owned)
    };
    assert_eq!(in_scope(root).as_deref(), Some("en"));
    assert_eq!(in_scope(undeclared).as_deref(), Some("en"));
    // Inherited through more than one level...
    assert_eq!(in_scope(undeclared_child).as_deref(), Some("en"));
    // ...and overridden by the nearest declaration rather than the outermost one.
    assert_eq!(in_scope(redeclared).as_deref(), Some("fr"));
    assert_eq!(in_scope(redeclared_child).as_deref(), Some("fr"));

    // With no declaration anywhere on the axis there is no in-scope language.
    let plain = Document::parse(StringEventReader::from_str("<r><c/></r>")).unwrap();
    let plain_root = plain
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let plain_child = plain
        .child_elements(plain_root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert!(
        plain
            .resolve(plain_child)
            .unwrap()
            .ancestors_and_self()
            .map(NodeRef::handle)
            .find_map(|ancestor| plain
                .resolve(ancestor)
                .unwrap()
                .as_element()
                .and_then(ElementRef::xml_lang))
            .is_none()
    );
}

#[test]
fn xml_lang_finds_only_the_xml_namespace_lang_attribute() {
    let d1 = Document::parse(StringEventReader::from_str(r#"<r xml:lang="en"/>"#)).unwrap();
    assert_eq!(
        d1.resolve(
            d1.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .as_element()
        .and_then(ElementRef::xml_lang)
        .as_deref(),
        Some("en")
    );
    let d2 = Document::parse(StringEventReader::from_str(
        r#"<r lang="pl" xml:lang="en"/>"#,
    ))
    .unwrap();
    assert_eq!(
        d2.resolve(
            d2.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .as_element()
        .and_then(ElementRef::xml_lang)
        .as_deref(),
        Some("en")
    );
}

#[test]
fn is_unparsed_entity_is_false_for_unknown_names() {
    // A document with no DTD declares no unparsed entities, so the predicate must return false
    // (a constant `true` would make unparsed-entity-uri() lookups spuriously succeed).
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert!(!Navigator::is_unparsed_entity(&doc, "no-such-entity"));
}

#[test]
fn declaration_is_preserved() {
    let doc = rich_document();
    let decl = doc.declaration().unwrap();
    assert_eq!(decl.version.as_deref(), Some("1.0"));
    assert_eq!(decl.standalone, Some(true));
}

#[test]
fn accessors_report_every_node_kind() {
    let doc = rich_document();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(doc.kind(root), NodeKind::Element);
    assert_eq!(doc.local_name(root), Some("root"));

    // doctype node hangs off the document root
    let doctype = doc
        .cursor_children(doc.root_handle().as_node())
        .find(|&c| doc.kind(c) == NodeKind::DocumentType)
        .unwrap();
    assert_eq!(doc.kind(doctype), NodeKind::DocumentType);
    // string-value of a doctype node is empty
    assert_eq!(doc.string_value(doctype), "");

    // first element child is a:child
    let child = doc
        .cursor_children(root)
        .find(|&c| doc.kind(c) == NodeKind::Element)
        .unwrap();
    assert_eq!(doc.local_name(child), Some("child"));
    assert_eq!(doc.namespace_uri(child), Some("urn:a"));
    assert_eq!(doc.display_name(child).as_deref(), Some("a:child"));

    // namespace node accessors
    let ns = doc.cursor_namespaces(root).next().unwrap();
    assert_eq!(doc.kind(ns), NodeKind::Namespace);
    assert!(doc.namespace_binding(ns).is_some());
    assert_ne!(doc.string_value(ns), "");
    // non-namespace node -> None binding
    assert!(doc.namespace_binding(root).is_none());

    // attribute node accessors
    let attr = doc.cursor_attributes(child).next().unwrap();
    assert_eq!(doc.kind(attr), NodeKind::Attribute);
    assert!(doc.node_text(attr).as_deref().is_some());
    assert!(doc.display_name(attr).is_some());

    // per-kind child nodes of a:child
    for c in doc.cursor_children(child) {
        match doc.kind(c) {
            NodeKind::Text => {
                assert_eq!(doc.node_text(c).as_deref(), Some("hello"));
                // text node has no expanded name / qname / pi target
                assert!(doc.expanded_name(c).is_none());
                assert!(doc.qname(c).is_none());
                assert!(doc.pi_target(c).is_none());
                assert_eq!(doc.string_value(c), "hello");
            }
            NodeKind::CData => {
                assert_eq!(doc.node_text(c).as_deref(), Some("cd"));
                assert_eq!(doc.string_value(c), "cd");
            }
            NodeKind::Comment => {
                assert_eq!(doc.node_text(c).as_deref(), Some("cm"));
                assert_eq!(doc.string_value(c), "cm");
            }
            NodeKind::ProcessingInstruction => {
                assert_eq!(doc.pi_target(c), Some("pt"));
                assert_eq!(doc.node_text(c).as_deref(), Some("pd"));
                assert_eq!(doc.string_value(c), "pd");
            }
            _ => {}
        }
    }

    // element node has no direct text
    assert!(doc.node_text(root).as_deref().is_none());
    // string-value of the root concatenates descendant character data
    assert!(doc.string_value(root).contains("hello"));
}

#[test]
fn public_document_methods_have_observable_results() {
    let parse_err = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<r>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap_err();
    assert!(parse_err.is_unexpected_eof());

    let unparsed = Document::parse(StringEventReader::from_str(
        r#"<!DOCTYPE r [
            <!NOTATION img SYSTEM "image/png">
            <!ENTITY logo SYSTEM "logo.png" NDATA img>
        ]><r/>"#,
    ))
    .unwrap();
    assert!(unparsed.is_unparsed_entity("logo"));
    assert_eq!(unparsed.unparsed_entity_uri("logo"), Some("logo.png"));
    assert!(!unparsed.is_unparsed_entity("missing"));

    let mut doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert!(doc.resolve(root).unwrap().node_ordinal() > 0);
    assert_eq!(doc.resolve(root).unwrap().local_name(), Some("r"));
    assert_eq!(doc.root().as_node().kind(), NodeKind::Document);
    let absent = doc.qname(root).unwrap().local;
    assert_eq!(
        doc.descendant_elements_named(root, absent, false)
            .map(|nodes| nodes.len()),
        Some(0)
    );

    let cdata = doc.create_cdata("c").unwrap().into_handle();
    let comment = doc.create_comment("m").unwrap().into_handle();
    let pi = doc.create_pi("p", "d").unwrap().into_handle();
    doc.edit(root).unwrap().append_child(cdata).unwrap();
    doc.edit(root).unwrap().append_child(comment).unwrap();
    doc.edit(root).unwrap().append_child(pi).unwrap();
    let clone = doc.clone_deep().unwrap();
    assert!(clone.to_xml_string().unwrap().contains("<![CDATA[c]]>"));

    let attr = doc.cursor_attributes(root).next();
    assert!(attr.is_none());
    assert!(
        !doc.resolve(root)
            .unwrap()
            .deep_equals(doc.resolve(cdata.as_node()).unwrap())
            .unwrap()
    );
    assert_eq!(
        doc.resolve(cdata.as_node())
            .unwrap()
            .to_xml_string()
            .unwrap(),
        "<![CDATA[c]]>"
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:none"),
        None
    );
    assert_eq!(
        doc.resolve(doc.root_handle())
            .unwrap()
            .to_xml_string()
            .unwrap(),
        doc.to_xml_string().unwrap()
    );

    assert!(Navigator::is_unparsed_entity(&unparsed, "logo"));
    assert_eq!(
        Navigator::unparsed_entity_uri(&unparsed, "logo"),
        Some("logo.png")
    );
    assert_eq!(
        LegacyNavigator::cursor_element_by_id_in(&doc, root, "missing"),
        None
    );

    let mut materialized =
        Document::parse(StringEventReader::from_str(r#"<r xmlns:p="u"><p:a/></r>"#)).unwrap();
    let mr = materialized
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    materialized.materialize_namespace_nodes().unwrap();
    assert_ne!(
        LegacyNavigator::cursor_namespaces_in_scope(&materialized, mr),
        [] as [NodeHandle; 0]
    );
    assert_eq!(
        LegacyNavigator::resolve_prefix(&materialized, mr, Some("p")),
        Some("u")
    );
    assert_eq!(
        LegacyNavigator::resolve_prefix(&materialized, mr, Some("nope")),
        None
    );
    let empty = Document::new().unwrap();
    assert_eq!(LegacyNavigator::document_element_handle(&empty), None);
    assert_eq!(
        crate::legacy_dom::LegacyNavigatorExt::cursor_child_elements(
            &empty,
            empty.root_handle().as_node()
        )
        .next(),
        None
    );
}

#[test]
fn empty_document_has_a_document_root_and_a_debug_form() {
    let doc = Document::new().unwrap();
    assert_eq!(doc.kind(doc.root_handle().as_node()), NodeKind::Document);
    let dbg = format!("{doc:?}");
    assert!(dbg.contains("Document"));
    assert!(dbg.contains("annotation_nodes"));
}

#[test]
fn typed_values_id_lookup_annotations_and_deep_equals() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xml:id="x"><a id="y"> 42 </a><b>true</b></r>"#,
    ))
    .unwrap();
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
    let b = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    doc.declare_id_attribute(None, "id").unwrap();

    assert_eq!(
        doc.element_by_id("x")
            .map(|element| element.as_node().handle()),
        Some(root)
    );
    assert_eq!(
        doc.element_by_id("y")
            .map(|element| element.as_node().handle()),
        Some(a)
    );
    assert_eq!(doc.resolve(a).unwrap().value_as::<i32>().unwrap(), 42);
    assert_eq!(doc.resolve(b).unwrap().value_as::<bool>().unwrap(), true);
    doc.edit(b).unwrap().set_value(false).unwrap();
    assert_eq!(doc.string_value(b), "false");
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("n", "3.5")
        .unwrap();
    let n = doc
        .cursor_attributes(root)
        .find(|&attr| doc.local_name(attr) == Some("n"))
        .unwrap();
    assert_eq!(doc.resolve(n).unwrap().value_as::<f64>().unwrap(), 3.5);

    doc.edit(root)
        .unwrap()
        .add_annotation(String::from("root-note"));
    doc.edit(root).unwrap().add_annotation(7_u32);
    assert_eq!(
        doc.resolve(root).unwrap().annotation::<String>().unwrap(),
        "root-note"
    );
    assert_eq!(*doc.resolve(root).unwrap().annotation::<u32>().unwrap(), 7);
    assert_eq!(doc.edit(root).unwrap().remove_annotation::<u32>(), Some(7));
    assert!(doc.resolve(root).unwrap().annotation::<u32>().is_none());

    let eq = Document::parse(StringEventReader::from_str(
        r#"<r><a k="1">x</a><a k="1">x</a><a>x</a></r>"#,
    ))
    .unwrap();
    let eq_root = eq
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let first = eq
        .resolve(eq_root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let second = eq
        .resolve(eq_root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let third = eq
        .resolve(eq_root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .nth(2)
        .unwrap();
    assert!(
        eq.resolve(first)
            .unwrap()
            .deep_equals(eq.resolve(second).unwrap())
            .unwrap()
    );
    assert!(
        !eq.resolve(first)
            .unwrap()
            .deep_equals(eq.resolve(third).unwrap())
            .unwrap()
    );
}

#[test]
fn text_order_namespace_and_sink_helpers_handle_edge_cases() {
    use core::cmp::Ordering;

    let mut doc = { let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default(); Document::parse_with_options(StringEventReader::from_str_with_options(r#"<!DOCTYPE r SYSTEM "sys"><r xmlns="urn:d" xmlns:p="urn:p"><a p:x="1">t<![CDATA[c]]><b>deep</b></a><?pi data?></r>"#, load_options.document_options().reader_options()), load_options, Some(&mut |request| {
           match request {
               LoadRequest::Resource(request) => request.unavailable(),
               #[cfg(feature = "xinclude")]
               LoadRequest::Include(_) => unreachable!("inclusion loading is disabled"),
               _ => panic!("unexpected future API variant"),
           }
           Ok(())
       })) }
    .unwrap();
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
    let attr = doc.cursor_attributes(a).next().unwrap();
    assert_eq!(
        doc.expanded_name_of_kind(a, NodeKind::Element),
        doc.expanded_name(a)
    );
    assert_eq!(
        doc.expanded_name_of_kind(attr, NodeKind::Attribute),
        doc.expanded_name(attr)
    );
    assert!(doc.expanded_name_of_kind(a, NodeKind::Attribute).is_none());
    assert_eq!(
        doc.resolve(a).unwrap().as_element().unwrap().direct_text(),
        "tc"
    );
    let mut empty_seen = Vec::new();
    let empty = doc.create_element("empty").unwrap().into_handle().as_node();
    doc.cursor_for_each_descendant(empty, &mut |n| empty_seen.push(n));
    assert_eq!(empty_seen, [] as [NodeHandle; 0]);

    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:d"),
        Some("")
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("http://www.w3.org/XML/1998/namespace"),
        Some("xml")
    );
    assert_eq!(
        doc.resolve(root)
            .unwrap()
            .as_element()
            .unwrap()
            .prefix_for_namespace("urn:nope"),
        None
    );

    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("z", "2")
        .unwrap();
    let ns = doc.cursor_first_namespace(root).unwrap();
    let root_attr = doc.cursor_attributes(root).next().unwrap();
    let child = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.document_order(ns, root_attr), Ordering::Less);
    assert_eq!(doc.document_order(root_attr, child), Ordering::Less);
    assert_eq!(doc.document_order(child, ns), Ordering::Greater);

    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("not-interned")
            .is_none()
    );
    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("z")
            .is_some()
    );
    assert!(
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .remove_attribute("z")
            .is_none()
    );

    let pi = doc
        .cursor_children(root)
        .find(|&n| doc.kind(n) == NodeKind::ProcessingInstruction)
        .unwrap();
    doc.edit(pi).unwrap().set_value("changed").unwrap();
    assert_eq!(doc.node_text(pi).as_deref(), Some("changed"));
    let comment = doc.create_comment("old").unwrap().into_handle();
    doc.edit(comment).unwrap().set_value("new").unwrap();
    assert_eq!(doc.node_text(comment.as_node()).as_deref(), Some("new"));

    assert_eq!(LegacyNavigator::pi_target(&doc, pi), Some("pi"));
    assert!(LegacyNavigator::namespace_node_name(&doc, root).is_none());
    assert_eq!(LegacyNavigator::cursor_element_by_id(&doc, "absent"), None);
    assert!(!Navigator::has_element_name_index(&doc));
    assert!(LegacyNavigator::cursor_descendant_elements_named(&doc, root, "a", true,).is_none());

    // Keep coverage of copied document roots as well as native roots.
    let mut unavailable = |request: LoadRequest<'_>| {
        match request {
            LoadRequest::Resource(request) => request.unavailable(),
            #[cfg(feature = "xinclude")]
            LoadRequest::Include(_) => unreachable!("inclusion loading is disabled"),
            _ => panic!("unexpected future API variant"),
        }
        Ok(())
    };
    let mut dtd_a = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                r#"<!DOCTYPE r PUBLIC "pub" "sys"><r/>"#,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut unavailable),
        )
    }
    .unwrap();
    let dtd_b = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                r#"<!DOCTYPE r PUBLIC "pub" "sys"><r/>"#,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut unavailable),
        )
    }
    .unwrap();
    let copied_root = dtd_a
        .append_document(&dtd_b)
        .map(DocumentHandle::as_node)
        .unwrap();
    assert!(
        dtd_a
            .resolve(dtd_a.root_handle())
            .unwrap()
            .deep_equals(dtd_a.resolve(copied_root).unwrap())
            .unwrap()
    );

    let dtd_c = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                r#"<!DOCTYPE r PUBLIC "other" "sys"><r/>"#,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut unavailable),
        )
    }
    .unwrap();
    let other_public_id_root = dtd_a
        .append_document(&dtd_c)
        .map(DocumentHandle::as_node)
        .unwrap();
    assert!(
        !dtd_a
            .resolve(dtd_a.root_handle())
            .unwrap()
            .deep_equals(dtd_a.resolve(other_public_id_root).unwrap())
            .unwrap(),
        "a differing public identifier must not compare equal"
    );
}

#[test]
fn debug_views_name_their_cursor_state() {
    let mut doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .resolve(root)
        .unwrap()
        .child_elements()
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();

    let node = format!("{:?}", doc.resolve(root).unwrap());
    assert!(node.starts_with("NodeRef { position:"), "{node}");
    assert!(node.contains(", kind:"), "{node}");

    let children = format!("{:?}", doc.resolve(root).unwrap().children());
    assert!(children.contains("next"), "{children}");
    let descendants = format!("{:?}", doc.resolve(root).unwrap().descendants());
    assert!(
        descendants.contains("indexed_remaining: Some(1)"),
        "{descendants}"
    );
    doc.edit(root).unwrap().append_text("more").unwrap();
    let descendants = format!("{:?}", doc.resolve(root).unwrap().descendants());
    assert!(
        descendants.contains("indexed_remaining: None"),
        "{descendants}"
    );
    assert!(descendants.contains("root"), "{descendants}");
    assert!(descendants.contains("next"), "{descendants}");
    assert!(format!("{:?}", doc.resolve(child).unwrap().ancestors()).contains("next"));
}

#[test]
fn debug_reports_every_diagnostic_field() {
    let doc = Document::parse(StringEventReader::from_str(r#"<r xml:id="root"><a/></r>"#)).unwrap();
    let debug = format!("{doc:?}");

    for field in [
        "nodes:",
        "interner:",
        "root:",
        "declaration:",
        "id_attributes:",
        "text_values:",
        "text_arena_bytes:",
        "text_garbage_bytes:",
        "parsed_validated:",
        "serialization_capacity:",
        "annotation_nodes:",
        "mutated:",
        "revision:",
        "doc_order_intact:",
        "tag:",
        "child_order_nodes:",
        "child_attribute_counts:",
        "scope_ns_elems:",
        "unparsed_entities:",
        "element_names_indexed:",
        "ids_indexed:",
    ] {
        assert!(debug.contains(field), "missing {field} from {debug}");
    }
}

// ---- Document and ReadOnlyDocument are both Send + Sync --------------------------------

/// A parsed tree must be movable to a worker thread and shareable behind an `Arc`. Annotations are
/// bound to `dyn Any + Send + Sync` precisely to keep this true, so assert it rather than leaving
/// it to be silently lost by a later field addition.
#[cfg(feature = "std")]
#[test]
fn is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Document>();

    let mut doc =
        Document::parse(StringEventReader::from_str("<r><a>x</a></r>")).expect("document parses");
    let root = doc.root_handle().as_node();
    doc.edit(root).unwrap().add_annotation(String::from("note"));
    let joined = thread::spawn(move || doc.resolve(root).unwrap().annotation::<String>().cloned())
        .join()
        .expect("thread completes");
    assert_eq!(joined.as_deref(), Some("note"));
}

#[test]
fn parsed_documents_satisfy_every_structural_invariant() {
    for xml in INVARIANT_SAMPLES {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        assert_tree_invariants(&doc, doc.root_handle().as_node());
    }
}
