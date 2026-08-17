//! Serializing documents and subtrees to XML strings and files.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::rich_document;
use core::fmt::Write as _;
use core::iter;
use exemel::ErrorCategory;
use exemel::dom::ElementHandle;
use exemel::dom::NodeHandle;
#[cfg(feature = "xinclude")]
use exemel::dom::XIncludeOptions;
use exemel::dom::{ByteParser, Document, DocumentFinish, DocumentOptions, EventParser, ParserItem};
use exemel::model::{EventKind, XmlEvent};
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::{EventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions, WriterOptions};

#[test]
fn round_trip_serialization() {
    let input = r#"<r xmlns:p="urn:x"><p:a k="v">t&amp;t</p:a><b/></r>"#;
    let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        input.replace("<b/>", "<b></b>")
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn parsed_read_only_serialization_matches_checked_output_for_options_and_deep_trees() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::OutputEncoding;

    let input = "<?xml version='1.0'?><!DOCTYPE r><r xmlns='urn:r' xmlns:p='urn:p' \
        xml:lang='en' a='&quot;&amp;'>before<p:a xmlns:p='urn:inner'><p:b/>\
        <plain xmlns=''>text<![CDATA[x<y]]><!--ok--><?pi data?></plain></p:a>\
        <p:a xmlns:p='urn:p'/></r><!--tail-->";
    for xml in [
        input.to_string(),
        format!("<r>{}text{}</r>", "<n>".repeat(160), "</n>".repeat(160)),
    ] {
        let parsed = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let checked = ReadOnlyDocument::from_document(&parsed).unwrap();
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            for omit in [false, true] {
                for indent in [None, Some("  ".into())] {
                    let options = WriterOptions::new()
                        .with_encoding(encoding)
                        .with_omit_duplicate_namespaces(omit)
                        .with_indent(indent);
                    assert_eq!(
                        parsed.to_bytes_with_options(&options).unwrap(),
                        checked.to_bytes_with_options(&options).unwrap()
                    );
                }
            }
        }
    }
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_serialization_validates_untrusted_events_and_copied_content() {
    use exemel::dom::ReadOnlyDocument;

    for (case, input, options, _) in UNCHECKED_INPUTS {
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str_with_options(input, &options()))
                .unwrap();
        if let Ok(xml) = document.to_xml_string() {
            let reparsed = Document::parse(StringEventReader::from_str(&xml))
                .unwrap_or_else(|error| panic!("{case}: {xml:?}: {error}"));
            assert_eq!(
                document.root().as_node().string_value(),
                reparsed.root().as_node().string_value()
            );
        }
    }
    let spliced = SplicedComment(StringEventReader::from_str("<r><!--ok--></r>"));
    assert!(
        ReadOnlyDocument::parse(spliced)
            .unwrap()
            .to_xml_string()
            .is_err()
    );
    let mut source = Document::new().unwrap();
    source.append_element("r").unwrap();
    let comment = source.create_comment("a-->b").unwrap().into_handle();
    source.root_mut().append_child(comment).unwrap();
    assert!(
        ReadOnlyDocument::from_document(&source)
            .unwrap()
            .to_xml_string()
            .is_err()
    );
}

#[test]
fn xml_declaration_is_serialized() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#,
    ))
    .unwrap();
    assert!(
        doc.to_xml_string()
            .unwrap()
            .starts_with(r#"<?xml version="1.0" encoding="UTF-8"?>"#)
    );
}

#[test]
fn pretty_printing_indents_but_subtree_serialisation_does_not_declare() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<?xml version="1.0"?><r><a/></r>"#,
    ))
    .unwrap();
    assert!(
        doc.to_xml_string_with_options(
            &WriterOptions::default()
                .with_write_declaration(doc.declaration().is_some())
                .with_indent(Some("  ".into())),
        )
        .unwrap()
        .contains('\n')
    );
    let sub = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert!(!sub.contains('\n'));
    // Even serialising the whole document node as a subtree must not re-emit the declaration.
    let whole = doc
        .resolve(LegacyNavigator::root_handle(&doc))
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert!(!whole.contains("<?xml"));
}

#[test]
fn subtree_serialisation_redeclares_inherited_prefixes_per_sibling() {
    // `p:a`/`p:b` inherit `xmlns:p` from `root`, which is outside the serialised subtree, so
    // each sibling must synthesise its own declaration. This only holds if the namespace scope
    // is truncated after each element's children.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root xmlns:p="u"><r><p:a/><p:b/></r></root>"#,
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let r = doc.cursor_children(root).next().unwrap();
    let sub = doc.resolve(r).unwrap().to_xml_string().unwrap();
    assert_eq!(sub.matches("xmlns:p").count(), 2);
}

#[test]
fn wide_serialization_scope_restores_prefixes_after_generated_bindings() {
    let mut xml = String::from("<root");
    for prefix in 0..32 {
        write!(&mut xml, r#" xmlns:p{prefix}="urn:p{prefix}""#).unwrap();
    }
    xml.push_str(r"><p0:before/><p0:after/></root>");
    let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let after = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .nth(1)
        .unwrap();
    let generated = doc
        .create_element_ns(Some("urn:generated"), Some("p0"), "generated")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(after).unwrap().insert_before(generated).unwrap();

    let reparsed =
        Document::parse(StringEventReader::from_str(&(doc.to_xml_string().unwrap()))).unwrap();
    let root = reparsed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut children = reparsed
        .child_elements(root)
        .map(|element| element.as_node().handle());
    let before = children.next().unwrap();
    let generated = children.next().unwrap();
    let after = children.next().unwrap();

    assert_eq!(reparsed.namespace_uri(before), Some("urn:p0"));
    assert_eq!(reparsed.namespace_uri(generated), Some("urn:generated"));
    assert_eq!(reparsed.namespace_uri(after), Some("urn:p0"));
    assert_eq!(reparsed.display_name(after).as_deref(), Some("p0:after"));
}

#[test]
fn explicit_namespace_declaration_survives_inconsistent_attribute_synthesis() {
    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:A" a="v"/>"#)).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attr = doc.cursor_attributes(r).next().unwrap();

    doc.edit(attr)
        .unwrap()
        .into_attribute()
        .unwrap()
        .rename(Some("urn:B"), Some("p"), "a")
        .unwrap();

    let xml = doc.to_xml_string().unwrap();
    assert!(xml.contains(r#"xmlns:p="urn:A""#), "{xml}");

    let reparsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let out_r = reparsed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let p_ns = reparsed
        .cursor_namespaces(out_r)
        .find(|&ns| reparsed.namespace_node_name(ns) == Some("p"))
        .unwrap();
    let (_, p_uri) = reparsed.namespace_binding(p_ns).unwrap();
    assert_eq!(p_uri, "urn:A");

    let out_attr = reparsed.cursor_attributes(out_r).next().unwrap();
    assert_eq!(reparsed.namespace_uri(out_attr), Some("urn:B"));
    let emitted_prefix = reparsed.qname(out_attr).and_then(|q| q.prefix).unwrap();
    assert_ne!(emitted_prefix, "p");
    assert!(
        xml.contains(&format!(r#"xmlns:{emitted_prefix}="urn:B""#)),
        "{xml}"
    );
    assert!(xml.contains(&format!(r#"{emitted_prefix}:a="v""#)), "{xml}");
}

#[test]
fn namespaced_attribute_without_prefix_gets_synthesized_prefix() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:element" a="v" b="w"/>"#,
    ))
    .unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let attrs: Vec<_> = doc.cursor_attributes(r).collect();

    doc.edit(attrs[0])
        .unwrap()
        .into_attribute()
        .unwrap()
        .rename(Some("urn:attr"), None, "a")
        .unwrap();
    doc.edit(attrs[1])
        .unwrap()
        .into_attribute()
        .unwrap()
        .rename(Some("urn:attr"), None, "b")
        .unwrap();

    let xml = doc.to_xml_string().unwrap();
    let reparsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let out_r = reparsed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(reparsed.namespace_uri(out_r), Some("urn:element"));
    assert_eq!(
        reparsed
            .resolve(out_r)
            .unwrap()
            .as_element()
            .unwrap()
            .default_namespace(),
        Some("urn:element")
    );

    let out_attrs: Vec<_> = reparsed.cursor_attributes(out_r).collect();
    assert!(
        out_attrs
            .iter()
            .all(|&attr| reparsed.namespace_uri(attr) == Some("urn:attr"))
    );
    let emitted_prefix = out_attrs
        .iter()
        .map(|&attr| reparsed.qname(attr).and_then(|q| q.prefix).unwrap())
        .reduce(|first, next| {
            assert_eq!(first, next);
            first
        })
        .unwrap();
    let declaration = format!(r#"xmlns:{emitted_prefix}="urn:attr""#);
    assert_eq!(xml.matches(&declaration).count(), 1, "{xml}");
    assert!(xml.contains(&format!(r#"{emitted_prefix}:a="v""#)), "{xml}");
    assert!(xml.contains(&format!(r#"{emitted_prefix}:b="w""#)), "{xml}");
}

#[test]
fn variants_produce_the_expected_output() {
    let doc = rich_document();
    let plain = doc.to_xml_string().unwrap();
    assert!(plain.starts_with("<?xml"));
    assert!(plain.contains("<!DOCTYPE root PUBLIC"));
    assert!(plain.contains("<![CDATA[cd]]>"));
    assert!(plain.contains("<!--cm-->"));
    assert!(plain.contains("<?pt pd?>"));
    assert!(plain.contains("xmlns:a=\"urn:a\""));
    let pretty = doc
        .to_xml_string_with_options(
            &WriterOptions::default()
                .with_write_declaration(doc.declaration().is_some())
                .with_indent(Some("  ".into())),
        )
        .unwrap();
    assert!(pretty.contains('\n'));
    let sub = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert!(sub.contains("a:child"));
}

#[test]
fn does_not_emit_implicit_xml_namespace_and_rewrites_local_decls() {
    let mut doc = Document::new().unwrap();
    let root = doc
        .create_element_ns(
            Some("http://www.w3.org/XML/1998/namespace"),
            Some("xml"),
            "lang",
        )
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    assert_eq!(doc.to_xml_string().unwrap(), "<xml:lang></xml:lang>");

    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:old"/>"#)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .create_element_ns(Some("urn:new"), Some("p"), "c")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(child).unwrap();
    assert!(
        doc.to_xml_string()
            .unwrap()
            .contains(r#"xmlns:p="urn:new""#)
    );
}

#[test]
fn string_serializers_report_invalid_names_after_valid_siblings() {
    let mut doc = Document::new().unwrap();
    let root = doc.create_element("root").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let valid = doc.create_element("valid").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(valid).unwrap();
    let invalid = doc
        .create_element("bad name")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(invalid).unwrap();

    for error in [
        doc.to_xml_string().unwrap_err(),
        doc.to_xml_string_with_options(
            &WriterOptions::default()
                .with_write_declaration(doc.declaration().is_some())
                .with_indent(Some("  ".into())),
        )
        .unwrap_err(),
        doc.resolve(root).unwrap().to_xml_string().unwrap_err(),
    ] {
        assert_eq!(error.context(), Some("local name is not an XML NCName"));
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
    }
}

#[test]
#[cfg(feature = "std")]
fn whole_document_outputs_share_document_and_fragment_rules() {
    let memory = bytesbuf::mem::GlobalPool::new();
    let scratch = crate::scratch_dir::ScratchDir::new();
    let path = scratch.path().join("document.xml");
    for roots in 0..=2 {
        let mut doc = Document::new().unwrap();
        let mut expected = Vec::new();
        for _ in 0..roots {
            let element = doc.create_element("r").unwrap().into_handle();
            doc.root_mut().append_child(element).unwrap();
            expected.extend_from_slice(b"<r></r>");
        }
        for fragments in [false, true] {
            let options = WriterOptions::new()
                .with_write_declaration(false)
                .with_fragments(fragments);
            let check = |result: exemel::Result<Vec<u8>>| {
                if fragments || roots == 1 {
                    assert_eq!(
                        result.unwrap(),
                        expected,
                        "roots={roots}, fragments={fragments}"
                    );
                } else {
                    assert_eq!(result.unwrap_err().category(), ErrorCategory::InvalidInput);
                }
            };
            check(doc.to_bytes_with_options(&options));
            check(doc.root().as_node().to_bytes_with_options(&options));
            let chunks = doc
                .to_chunks_with_options(options.clone(), &memory)
                .try_fold(Vec::new(), |mut output, chunk| {
                    chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
                    Ok(output)
                });
            check(chunks);
            std::fs::write(&path, b"<previous/>").unwrap();
            let result = doc.write_file_with_options(&path, &options);
            if fragments || roots == 1 {
                result.unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), expected);
            } else {
                result.unwrap_err();
            }
            #[cfg(feature = "readonly-dom")]
            {
                let copy = exemel::dom::ReadOnlyDocument::from_document(&doc).unwrap();
                check(copy.to_bytes_with_options(&options));
                check(copy.root().as_node().to_bytes_with_options(&options));
                check(
                    copy.to_chunks_with_options(options.clone(), &memory)
                        .try_fold(Vec::new(), |mut output, chunk| {
                            chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
                            Ok(output)
                        }),
                );
                std::fs::write(&path, b"<previous/>").unwrap();
                let result = copy.write_file_with_options(&path, &options);
                if fragments || roots == 1 {
                    result.unwrap();
                    assert_eq!(std::fs::read(&path).unwrap(), expected);
                } else {
                    result.unwrap_err();
                }
            }
        }
    }
}

#[test]
#[cfg(feature = "std")]
fn failed_file_serialization_returns_error_without_temp_files() {
    let scratch = crate::scratch_dir::ScratchDir::new();
    let path = scratch.path().join("failed-write.xml");
    std::fs::write(&path, b"<previous/>").unwrap();

    let mut doc = Document::parse(StringEventReader::from_str("<root><valid/></root>")).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let invalid = doc
        .create_element("bad name")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(invalid).unwrap();
    let error = doc.write_file(&path).unwrap_err();
    assert!(
        error
            .get_ref()
            .unwrap()
            .downcast_ref::<exemel::Error>()
            .is_some()
    );
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 1);

    std::fs::remove_file(&path).unwrap();
}

#[cfg(all(unix, feature = "std"))]
#[test]
fn file_replacement_keeps_existing_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let scratch = crate::scratch_dir::ScratchDir::new();
    let target = scratch.path().join("target.xml");
    let link = scratch.path().join("link.xml");
    std::fs::write(&target, b"<previous/>").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o640)).unwrap();
    symlink(&target, &link).unwrap();

    Document::parse(StringEventReader::from_str("<replacement/>"))
        .unwrap()
        .write_file(&link)
        .unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"<replacement></replacement>"
    );
    assert_eq!(
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777,
        0o640
    );

    std::fs::remove_file(&link).unwrap();
    std::fs::remove_file(&target).unwrap();
}

#[test]
fn uses_nearest_namespace_binding_and_undeclares_default() {
    let mut doc = Document::new().unwrap();
    let root = doc
        .create_element_ns(Some("urn:a"), None, "root")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(root)
        .unwrap();
    let mid = doc
        .create_element_ns(Some("urn:b"), None, "mid")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(root).unwrap().append_child(mid).unwrap();
    let leaf = doc
        .create_element_ns(Some("urn:a"), None, "leaf")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(mid).unwrap().append_child(leaf).unwrap();
    let plain = doc.create_element("plain").unwrap().into_handle().as_node();
    doc.edit(root).unwrap().append_child(plain).unwrap();

    assert_eq!(
        doc.to_xml_string().unwrap(),
        r#"<root xmlns="urn:a"><mid xmlns="urn:b"><leaf xmlns="urn:a"></leaf></mid><plain xmlns=""></plain></root>"#
    );
}

#[test]
fn pretty_serializers_use_the_exact_two_space_indent() {
    let doc = Document::parse(StringEventReader::from_str("<r><a/></r>")).unwrap();
    assert!(
        doc.to_xml_string_with_options(
            &WriterOptions::default()
                .with_write_declaration(doc.declaration().is_some())
                .with_indent(Some("  ".into())),
        )
        .unwrap()
        .contains("\n  <a"),
        "string serializer must use two spaces per level"
    );
}

#[test]
fn borrowed_subtree_output_preserves_namespaces_and_escaping() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root xmlns:p='urn:p'><p:child a='&amp;'>text&lt;</p:child></root>",
    ))
    .unwrap();
    let child = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let output = child.as_node().to_xml_string().unwrap();
    let copied = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let element = copied.document_element().unwrap();
    assert_eq!(element.local_name(), "child");
    assert_eq!(element.namespace_uri(), Some("urn:p"));
    assert_eq!(element.attribute("a").as_deref(), Some("&"));
    assert_eq!(element.as_node().string_value(), "text<");
}

/// Serialization fails or yields XML that parses back to the same string value.
fn assert_err_or_well_formed(doc: &Document, case: &str) {
    if let Ok(xml) = doc.to_xml_string() {
        let reparsed = Document::parse(StringEventReader::from_str(&xml))
            .unwrap_or_else(|error| panic!("{case}: {xml:?} is not well-formed: {error}"));
        assert_eq!(
            reparsed.root().as_node().string_value(),
            doc.root().as_node().string_value(),
            "{case}: {xml:?}"
        );
    }
}

type ReaderOptionsFn = fn() -> ReaderOptions;

/// Inputs that a reader accepts but the unchecked writer would copy out as ill-formed XML, and
/// whether the input has a single document element.
const UNCHECKED_INPUTS: [(&str, &str, ReaderOptionsFn, bool); 3] = [
    (
        "XML 1.1",
        "<?xml version='1.1'?><r>&#x1;</r>",
        ReaderOptions::default,
        true,
    ),
    (
        "recover",
        "<r><a/></r><c/>",
        || ReaderOptions::default().with_recover(true),
        false,
    ),
    (
        "namespaces off",
        "<a:b:c/>",
        || ReaderOptions::default().with_namespaces(false),
        true,
    ),
];

fn complete(mut finish: DocumentFinish<Document>) -> Document {
    match finish.next_item().unwrap().unwrap() {
        ParserItem::Complete(doc) => doc,
        _ => panic!("the input requests no resources or inclusions"),
    }
}

fn push_reader_items<B: AsRef<[u8]>>(parser: &mut EventParser, mut items: ReaderItems<'_, B>) {
    while let Some(item) = items.next_item() {
        let ReaderItem::Event(event) = item.unwrap() else {
            panic!("the input requests no resources");
        };
        parser.push(&event).unwrap();
    }
}

fn parse_events<'input>(mut reader: impl EventReader<'input>) -> Document {
    let mut parser = EventParser::new().unwrap();
    while let Some(event) = reader.next_event() {
        parser.push(&event.unwrap()).unwrap();
    }
    complete(parser.finish().unwrap())
}

#[test]
fn every_event_source_keeps_unchecked_input_from_the_unchecked_writer() {
    for (case, input, options, single_root) in UNCHECKED_INPUTS {
        let doc =
            Document::parse(StringEventReader::from_str_with_options(input, &options())).unwrap();
        assert_err_or_well_formed(&doc, &format!("{case}, string reader"));

        #[cfg(feature = "std")]
        assert_err_or_well_formed(
            &Document::parse(IoEventReader::from_reader_with_options(
                input.as_bytes(),
                &options(),
            ))
            .unwrap(),
            &format!("{case}, io reader"),
        );

        let document_options = DocumentOptions::new().with_reader_options(options());
        let mut parser = ByteParser::with_options(&document_options).unwrap();
        assert!(parser.push(input).unwrap().next_item().is_none());
        let ParserItem::Complete(doc) = parser.finish().unwrap().next_item().unwrap().unwrap()
        else {
            panic!("{case}: the input requests no resources");
        };
        assert_err_or_well_formed(&doc, &format!("{case}, byte parser"));

        // The event parser builds only single-rooted documents.
        if single_root {
            let doc = parse_events(StringEventReader::from_str_with_options(input, &options()));
            assert_err_or_well_formed(&doc, &format!("{case}, string reader events"));

            let mut reader = ByteReader::with_options(&options());
            let mut parser = EventParser::new().unwrap();
            push_reader_items(&mut parser, reader.push(input).unwrap());
            push_reader_items(&mut parser, reader.finish().unwrap());
            let doc = complete(parser.finish().unwrap());
            assert_err_or_well_formed(&doc, &format!("{case}, byte reader events"));
        }
    }
}

/// A parsed event stream with each comment replaced by a public comment event that the
/// unchecked writer would copy out unchanged.
struct SplicedComment<'input>(StringEventReader<'input>);

impl<'input> EventReader<'input> for SplicedComment<'input> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'input>>> {
        let event = self.0.next_event()?;
        if matches!(&event, Ok(event) if matches!(event.kind(), EventKind::Comment(_))) {
            return Some(Ok(XmlEvent::new(EventKind::Comment("a-->b"))));
        }
        Some(event)
    }
}

#[test]
fn one_public_event_among_parsed_events_keeps_the_document_checked() {
    const INPUT: &str = "<r><!--ok--><c/></r>";
    let spliced = || SplicedComment(StringEventReader::from_str(INPUT));

    assert!(Document::parse(spliced()).unwrap().to_xml_string().is_err());
    assert!(parse_events(spliced()).to_xml_string().is_err());

    #[cfg(feature = "xinclude")]
    {
        let options = DocumentOptions::new()
            .with_xinclude(XIncludeOptions::new())
            .into();
        let doc = Document::parse_with_options(spliced(), &options, None).unwrap();
        assert!(doc.to_xml_string().is_err());
    }
}

#[test]
fn namespace_free_names_fail_alike_on_every_output_path() {
    let options = ReaderOptions::default().with_namespaces(false);
    let mut doc = Document::parse(StringEventReader::from_str_with_options(
        "<a:b:c/>", &options,
    ))
    .unwrap();
    let unedited = doc.to_bytes().unwrap_err();
    let memory = bytesbuf::mem::GlobalPool::new();
    let chunked = doc.to_chunks(&memory).find_map(Result::err).unwrap();
    assert_eq!(chunked, unedited);

    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(root)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute("k", "v")
        .unwrap();
    assert_eq!(doc.to_bytes().unwrap_err(), unedited);
}

#[test]
fn large_trees_serialize_exactly_whatever_the_size_estimate() {
    // The sizes straddle the thresholds of the sampled size estimate. Long names fill the first
    // half only, and escapes grow the text, so the estimate can fall short of the output.
    for (items, escapes) in [(10, 0), (10, 14_000), (600, 250), (3_000, 0)] {
        let mut xml = String::from(r#"<r v="0">"#);
        for i in 0..items {
            if i < items / 2 {
                write!(
                    xml,
                    r#"<a_long_element_name_{i} x="1">&lt;{i}&amp;</a_long_element_name_{i}>"#
                )
                .unwrap();
            } else {
                write!(xml, "<b>{i}{}</b>", "&amp;".repeat(escapes)).unwrap();
            }
        }
        xml.push_str("</r>");
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(doc.to_xml_string().unwrap(), xml, "{items} items");

        let root = doc.document_element_handle().unwrap().as_node();
        doc.edit(root)
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute("v", "1")
            .unwrap();
        let edited = xml.replacen(r#"v="0""#, r#"v="1""#, 1);
        assert_eq!(
            doc.to_xml_string().unwrap(),
            edited,
            "{items} items, edited"
        );
    }
}

#[test]
fn unedited_documents_reject_unsafe_writer_options() {
    let doc = Document::parse(StringEventReader::from_str("<r><c/></r>")).unwrap();
    let options = WriterOptions::new().with_indent(Some("<x/>".into()));
    assert!(doc.to_bytes_with_options(&options).is_err());
    assert!(doc.to_xml_string_with_options(&options).is_err());
}

fn first_child_element(doc: &Document) -> NodeHandle {
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap()
}

/// Each element and attribute below the document element as `{uri}local`, in document order.
fn expanded_names(doc: &Document, element: NodeHandle) -> Vec<String> {
    iter::once(element)
        .chain(doc.cursor_attributes(element))
        .map(|node| {
            format!(
                "{{{}}}{}",
                doc.namespace_uri(node).unwrap_or_default(),
                doc.local_name(node).unwrap()
            )
        })
        .collect()
}

#[test]
fn namespace_repair_keeps_every_name_in_its_namespace() {
    for (input, rename, expected) in [
        (
            r#"<r xmlns:p="urn:A"><p:e/></r>"#,
            None,
            ["{urn:A}e", "{urn:B}a", "{}b"],
        ),
        (
            r#"<r xmlns="urn:D" xmlns:p="urn:A"><p:e/></r>"#,
            Some((None, Some("p"), "e")),
            ["{}e", "{urn:B}a", "{}b"],
        ),
        (
            r#"<r xmlns:p="urn:A"><e/></r>"#,
            Some((Some("urn:C"), Some("p"), "e")),
            ["{urn:C}e", "{urn:B}a", "{}b"],
        ),
    ] {
        let mut doc = Document::parse(StringEventReader::from_str(input)).unwrap();
        let e = first_child_element(&doc);
        let mut element = doc.edit(e).unwrap().into_element().unwrap();
        if let Some((namespace, prefix, local)) = rename {
            element.rename(namespace, prefix, local).unwrap();
        }
        element
            .set_attribute_ns(Some("urn:B"), Some("p"), "a", "v")
            .unwrap()
            .set_attribute_ns(None, Some("p"), "b", "w")
            .unwrap();

        let xml = doc.to_xml_string().unwrap();
        let reparsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let e = first_child_element(&reparsed);
        assert_eq!(expanded_names(&reparsed, e), expected, "{input} -> {xml}");
    }
}

#[test]
fn namespace_repair_fails_when_every_generated_prefix_is_bound() {
    let mut xml = String::from("<r");
    for n in 0..64 {
        write!(&mut xml, r#" xmlns:ns{n}="urn:taken{n}""#).unwrap();
    }
    xml.push_str("/>");
    let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let r = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    doc.edit(r)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:app"), None, "a", "v")
        .unwrap();

    let error = doc.to_xml_string().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    let mut document_events = doc.events();
    document_events.next().unwrap().unwrap();
    assert_eq!(
        document_events.next().unwrap().unwrap_err().category(),
        ErrorCategory::ResourceLimit
    );
    assert!(document_events.next().is_none());
    drop(document_events);
    #[cfg(feature = "std")]
    {
        let scratch = crate::scratch_dir::ScratchDir::new();
        let path = scratch.path().join("namespace-error.xml");
        std::fs::write(&path, b"<previous/>").unwrap();
        let error = doc.write_file(&path).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert_eq!(
            error
                .get_ref()
                .unwrap()
                .downcast_ref::<exemel::Error>()
                .unwrap()
                .category(),
            ErrorCategory::ResourceLimit
        );
        #[cfg(feature = "readonly-dom")]
        {
            let copy = exemel::dom::ReadOnlyDocument::from_document(&doc).unwrap();
            let error = copy.write_file(&path).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
            assert_eq!(
                error
                    .get_ref()
                    .unwrap()
                    .downcast_ref::<exemel::Error>()
                    .unwrap()
                    .category(),
                ErrorCategory::ResourceLimit
            );
            let mut events = copy.events();
            events.next().unwrap().unwrap();
            events.next().unwrap().unwrap_err();
            assert!(events.next().is_none());
        }
    }
    #[cfg(feature = "readonly-dom")]
    {
        let copy = exemel::dom::ReadOnlyDocument::from_document(&doc).unwrap();
        assert_eq!(
            copy.to_xml_string().unwrap_err().category(),
            error.category()
        );
    }
}

#[test]
fn document_whitespace_is_literal_but_element_carriage_returns_round_trip() {
    let mut doc = Document::new().unwrap();
    doc.root_mut().append_text(" \r\t").unwrap();
    doc.append_element("r").unwrap().append_text("\r").unwrap();
    doc.root_mut().append_text("\r\n").unwrap();

    let xml = doc.to_xml_string().unwrap();
    assert_eq!(xml, " \r\t<r>&#13;</r>\r\n");
    let reparsed = Document::parse_str(&xml).unwrap();
    assert_eq!(
        reparsed
            .document_element()
            .unwrap()
            .as_node()
            .string_value(),
        "\r"
    );
}

#[test]
fn document_serializer_enforces_root_doctype_and_cdata_rules() {
    let with_doctype = Document::parse_str("<!DOCTYPE r><r/>").expect("valid doctype");
    let fragment_error = with_doctype
        .to_xml_string_with_options(&WriterOptions::new().with_fragments(true))
        .expect_err("DOCTYPE is invalid in fragment mode");
    assert_eq!(fragment_error.category(), ErrorCategory::InvalidInput);

    let mut cdata_doc = Document::parse_str("<r/>").expect("valid doc");
    let cdata = cdata_doc.create_cdata("raw").expect("cdata").into_handle();
    cdata_doc
        .root_mut()
        .append_child(cdata)
        .expect("append cdata");
    let cdata_error = cdata_doc
        .to_xml_string()
        .expect_err("CDATA outside root is invalid in document mode");
    assert_eq!(cdata_error.category(), ErrorCategory::InvalidInput);
    assert_eq!(
        cdata_doc
            .to_xml_string_with_options(&WriterOptions::new().with_fragments(true))
            .expect("fragment mode permits root CDATA"),
        "<r></r><![CDATA[raw]]>"
    );
}
