#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
//! The read-only store's sans-I/O front end.
//!
//! `ReadOnlyByteParser` appends straight into the packed columns, so it has no mutable tree to
//! fall back on. These tests pin the same contract its read-write twin has: the document must not
//! depend on where the caller split the input, and it must equal what
//! `exemel::dom::ReadOnlyDocument::parse` produces from the same bytes.

use crate::legacy_dom::LegacyNavigator;
use exemel::dom::{NodeHandle, ParserItem, ReadOnlyByteParser, ReadOnlyDocument};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::{Result, model::NodeKind};

fn push_in_chunks(source: &str, chunk: usize) -> Result<ReadOnlyDocument> {
    let mut parser = ReadOnlyByteParser::new()?;
    for bytes in source.as_bytes().chunks(chunk) {
        let mut operation = parser.push(bytes)?;
        while let Some(item) = operation.next_item() {
            match item? {
                ParserItem::Resource(request) => request.unavailable(),
                _ => panic!("push must not complete the document"),
            }
        }
    }
    finish(parser)
}

fn finish(parser: ReadOnlyByteParser) -> Result<ReadOnlyDocument> {
    let mut operation = parser.finish()?;
    let ParserItem::Complete(doc) = operation.next_item().expect("document completion")? else {
        panic!("unexpected resource request");
    };
    assert!(operation.next_item().is_none());
    Ok(doc)
}

const SAMPLE: &str = r#"<?xml version="1.0"?><catalog xmlns:p="urn:p"><item id="1" p:kind="pen"><name>Pen &amp; Ink</name><note>a<![CDATA[ <raw> ]]>b</note></item><item id="2"><name>Pad</name></item></catalog>"#;

/// A structural rendering deep enough that a wrongly wired sibling or namespace shows up.
fn describe(doc: &ReadOnlyDocument) -> Vec<String> {
    fn walk(doc: &ReadOnlyDocument, node: NodeHandle, depth: usize, out: &mut Vec<String>) {
        let kind = doc.kind(node);
        let name = doc
            .qname(node)
            .map(|n| format!("{:?}:{}", n.prefix.map(ToString::to_string), n.local));
        out.push(format!(
            "{:indent$}{kind:?} {name:?} {:?}",
            "",
            doc.string_value(node),
            indent = depth * 2
        ));
        let mut child = doc.cursor_first_child(node);
        while let Some(c) = child {
            walk(doc, c, depth + 1, out);
            child = doc.cursor_next_sibling(c);
        }
    }
    let mut out = Vec::new();
    walk(doc, LegacyNavigator::root_handle(doc), 0, &mut out);
    out
}

#[test]
fn matches_parse_str_at_every_chunk_size() {
    let expected = describe(&ReadOnlyDocument::parse(StringEventReader::from_str(SAMPLE)).unwrap());
    assert!(expected.len() > 8, "expected a rich tree, got {expected:?}");

    for chunk in 1..=(SAMPLE.len() + 4) {
        let pushed = push_in_chunks(SAMPLE, chunk).unwrap();
        assert_eq!(
            describe(&pushed),
            expected,
            "chunk size {chunk} produced a different document"
        );
    }
}

/// A character-data run may arrive as several adjacent events; the packed store must coalesce them
/// exactly as the whole-buffer parse does, or text nodes multiply with the chunk size.
#[test]
fn coalesces_character_data_split_across_chunks() {
    let source = "<r><note>abc<![CDATA[ def ]]>ghi</note></r>";

    let counts: Vec<usize> = [1, 2, 3, 5, source.len()]
        .iter()
        .map(|&chunk| {
            let doc = push_in_chunks(source, chunk).unwrap();
            let note = descendants(&doc)
                .into_iter()
                .find(|&n| doc.qname(n).is_some_and(|q| q.local == "note"))
                .expect("note element");
            let mut n = 0;
            let mut child = doc.cursor_first_child(note);
            while let Some(c) = child {
                n += 1;
                child = doc.cursor_next_sibling(c);
            }
            n
        })
        .collect();

    assert!(
        counts.windows(2).all(|w| w[0] == w[1]),
        "child counts varied with chunk size: {counts:?}"
    );
}

fn descendants(doc: &ReadOnlyDocument) -> Vec<NodeHandle> {
    let mut out = Vec::new();
    let mut stack = vec![LegacyNavigator::root_handle(doc)];
    while let Some(n) = stack.pop() {
        out.push(n);
        let mut child = doc.cursor_first_child(n);
        while let Some(c) = child {
            stack.push(c);
            child = doc.cursor_next_sibling(c);
        }
    }
    out
}

/// The ID index is built by `finish`, and the DTD's declarations have to be absorbed before it is.
#[test]
fn absorbs_dtd_declared_ids() {
    let source = r#"<!DOCTYPE r [<!ATTLIST item key ID #IMPLIED>]><r><item key="k1"/></r>"#;
    for chunk in [1, 7, source.len()] {
        let doc = push_in_chunks(source, chunk).unwrap();
        assert!(
            doc.element_by_id("k1").is_some(),
            "chunk size {chunk} lost the DTD-declared ID"
        );
    }
}

#[test]
fn pushes_complete_only_after_finalization() {
    let mut parser = ReadOnlyByteParser::new().unwrap();
    for chunk in ["<r><a", "/>", "</r>"] {
        assert!(parser.push(chunk).unwrap().next_item().is_none());
    }
    let doc = finish(parser).unwrap();
    assert_eq!(
        doc.kind(
            doc.cursor_first_child(LegacyNavigator::root_handle(&doc))
                .unwrap()
        ),
        NodeKind::Element
    );
}

#[test]
fn finish_before_the_document_closes_is_an_error() {
    let mut parser = ReadOnlyByteParser::new().unwrap();
    assert!(parser.push("<r>").unwrap().next_item().is_none());
    assert!(finish(parser).unwrap_err().is_unexpected_eof());
}

#[test]
fn reports_malformed_input() {
    let mut parser = ReadOnlyByteParser::new().unwrap();
    let error = parser
        .push("<r></q>")
        .unwrap()
        .next_item()
        .unwrap()
        .unwrap_err();
    assert!(error.is_mismatched_end_tag());
}

#[test]
fn honours_reader_options() {
    let options = ReaderOptions::default().with_max_depth(2);
    let mut parser = ReadOnlyByteParser::with_options(&(options).into()).unwrap();
    let _ = parser
        .push("<a><b><c/></b></a>")
        .unwrap()
        .next_item()
        .unwrap()
        .unwrap_err();
}

#[test]
fn default_and_resource_request_constructors_build_complete_documents() {
    let mut default_parser = ReadOnlyByteParser::new().unwrap();
    assert!(
        default_parser
            .push("<r>default</r>")
            .unwrap()
            .next_item()
            .is_none()
    );
    let default_doc = finish(default_parser).unwrap();
    let default_root = LegacyNavigator::document_element_handle(&default_doc).unwrap();
    assert_eq!(default_doc.string_value(default_root), "default");

    let source = r#"<!DOCTYPE r [<!ENTITY external SYSTEM "value.txt">]><r>&external;</r>"#;
    let mut parser =
        ReadOnlyByteParser::with_resource_requests(&(ReaderOptions::default()).into()).unwrap();
    {
        let mut operation = parser.push(source).unwrap();
        let ParserItem::Resource(request) = operation.next_item().unwrap().unwrap() else {
            panic!("expected entity request");
        };
        assert_eq!(request.public_id(), None);
        assert_eq!(request.system_id(), "value.txt");
        request.provide("resolved");
        assert!(operation.next_item().is_none());
    };
    let doc = finish(parser).unwrap();
    let root = LegacyNavigator::document_element_handle(&doc).unwrap();
    assert_eq!(doc.string_value(root), "resolved");
}
