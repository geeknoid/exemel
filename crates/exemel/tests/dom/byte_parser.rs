//! Incremental `ByteParser` tests, suspension of both byte parsers for external resources, and
//! blocking document loading.
//!
//! The governing invariant is that **how the bytes are divided must not change the tree**: a
//! document pushed one byte at a time or pushed whole must
//! equal `exemel::dom::Document::parse` over the same source.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use core::mem;
use exemel::Result;
use exemel::dom::ElementHandle;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyByteParser;
use exemel::dom::{ByteParser, Document, ParserItem};
use exemel::stream::ReaderOptions;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use std::collections::BTreeMap;
use std::fmt::Write as _;
#[cfg(feature = "std")]
use std::fs;

fn push_in_chunks(source: &str, chunk: usize) -> Result<Document> {
    let mut parser = ByteParser::new()?;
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

fn finish(parser: ByteParser) -> Result<Document> {
    let mut operation = parser.finish()?;
    let ParserItem::Complete(doc) = operation.next_item().expect("document completion")? else {
        panic!("unexpected resource request");
    };
    assert!(operation.next_item().is_none());
    Ok(doc)
}

const SAMPLE: &str = r#"<?xml version="1.0"?><catalog xmlns:p="urn:p"><item id="1" p:kind="pen"><name>Pen &amp; Ink</name><note>a<![CDATA[ <raw> ]]>b</note></item><item id="2"><name>Pad</name></item></catalog>"#;

#[test]
fn forgetting_a_live_push_operation_makes_finish_return_the_abandonment_error() {
    let mut parser = ByteParser::new().unwrap();
    mem::forget(parser.push(b"<r/>").unwrap());
    let error = parser.finish().unwrap_err();
    assert_eq!(error.context(), Some("reader operation was abandoned"));
}

#[test]
fn final_reader_error_never_becomes_a_completed_partial_document() {
    let mut parser = ByteParser::new().unwrap();
    let mut pushing = parser.push(b"<r>").unwrap();
    assert!(pushing.next_item().is_none());
    drop(pushing);
    let mut finishing = parser.finish().unwrap();
    assert!(finishing.next_item().unwrap().is_err());
    assert!(finishing.next_item().is_none());
    assert!(finishing.next_item().is_none());
}

#[test]
fn matches_parse_str_at_every_chunk_size() {
    let expected = Document::parse(StringEventReader::from_str(SAMPLE)).unwrap();

    // Every chunk size from one byte up to past the whole document. A boundary can fall inside any
    // construct — a tag, an entity reference, a CDATA section, an attribute value — so this sweeps
    // the stitching logic rather than trusting one arbitrary split.
    for chunk in 1..=(SAMPLE.len() + 4) {
        let got = push_in_chunks(SAMPLE, chunk).unwrap();
        assert_eq!(
            got.to_xml_string().unwrap(),
            expected.to_xml_string().unwrap(),
            "chunk size {chunk} produced a different tree"
        );
    }
}

#[test]
fn coalesces_character_data_split_across_chunks() {
    // The run "a<![CDATA[ <raw> ]]>b" is one logical text node. If the builder failed to coalesce
    // across a refill, byte-at-a-time pushing would yield extra text nodes.
    let whole = Document::parse(StringEventReader::from_str(SAMPLE)).unwrap();
    let pushed = push_in_chunks(SAMPLE, 1).unwrap();

    let note_text = |doc: &Document| {
        let note = doc
            .cursor_descendants(doc.root_handle().as_node())
            .find(|n| doc.local_name(*n) == Some("note"))
            .expect("note element");
        (
            doc.cursor_children(note).count(),
            doc.string_value(note).into_owned(),
        )
    };

    assert_eq!(note_text(&pushed), note_text(&whole));
    let (child_count, value) = note_text(&pushed);
    assert_eq!(value, "a <raw> b");
    assert_eq!(child_count, 1, "character data run was not coalesced");
}

#[test]
fn absorbs_declared_ids_so_lookup_works() {
    // `finish` must apply the same declared-ID absorption the in-memory path does, or
    // `element_by_id` silently finds nothing on a pushed document.
    let source =
        r#"<!DOCTYPE r [<!ATTLIST item code ID #IMPLIED>]><r><item code="x7">hit</item></r>"#;

    let whole = Document::parse(StringEventReader::from_str(source)).unwrap();
    let pushed = push_in_chunks(source, 3).unwrap();

    let found = pushed
        .element_by_id("x7")
        .map(|element| element.as_node().handle())
        .expect("id lookup on pushed doc");
    assert_eq!(pushed.string_value(found), "hit");
    assert!(
        whole
            .element_by_id("x7")
            .map(|element| element.as_node().handle())
            .is_some()
    );
}

#[test]
fn absorbs_unparsed_entities() {
    let source = r#"<!DOCTYPE r [<!NOTATION gif SYSTEM "g"><!ENTITY logo SYSTEM "logo.gif" NDATA gif>]><r/>"#;

    let pushed = push_in_chunks(source, 5).unwrap();

    assert!(pushed.is_unparsed_entity("logo"));
    assert_eq!(pushed.unparsed_entity_uri("logo"), Some("logo.gif"));
}

#[test]
fn builds_the_element_name_index() {
    // `finalize_parse` builds the by-name index; without it name lookup degrades or misses.
    let pushed = push_in_chunks(SAMPLE, 7).unwrap();
    assert!(pushed.has_element_name_index());
    let items = pushed
        .cursor_descendants(pushed.root_handle().as_node())
        .filter(|n| pushed.local_name(*n) == Some("item"))
        .count();
    assert_eq!(items, 2);
}

#[test]
fn pushes_complete_only_after_finalization() {
    let mut parser = ByteParser::new().unwrap();
    assert!(parser.push("<r><c/>").unwrap().next_item().is_none());
    assert!(parser.push("</r>").unwrap().next_item().is_none());
    assert_eq!(
        finish(parser).unwrap().to_xml_string().unwrap(),
        "<r><c></c></r>"
    );
}

#[test]
fn finish_before_the_document_closes_is_an_error() {
    // A truncated push must not hand back a half-built tree that looks complete.
    let mut parser = ByteParser::new().unwrap();
    assert!(parser.push("<r><c/>").unwrap().next_item().is_none());
    let err = finish(parser).expect_err("truncated document must not finish");
    assert!(
        err.is_unexpected_eof(),
        "expected UnexpectedEof, got {err:?}"
    );
}

#[test]
fn malformed_input_reports_a_parse_error() {
    let mut parser = ByteParser::new().unwrap();
    assert!(
        parser
            .push("<r></q>")
            .unwrap()
            .next_item()
            .unwrap()
            .is_err()
    );
}

#[test]
fn honours_reader_options() {
    // `hardened()` prohibits DTDs, so the option must actually reach the underlying reader.
    let source = r#"<!DOCTYPE r [<!ENTITY e "x">]><r/>"#;
    let mut parser = ByteParser::with_options(&(ReaderOptions::hardened()).into()).unwrap();
    assert!(
        parser.push(source).unwrap().next_item().unwrap().is_err(),
        "hardened options were not applied"
    );
}

#[test]
fn default_and_resource_request_constructors_build_complete_documents() {
    let mut default_parser = ByteParser::new().unwrap();
    assert!(
        default_parser
            .push("<r>default</r>")
            .unwrap()
            .next_item()
            .is_none()
    );
    let default_doc = finish(default_parser).unwrap();
    assert_eq!(
        default_doc.string_value(
            default_doc
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        "default"
    );

    let source = r#"<!DOCTYPE r [<!ENTITY external SYSTEM "value.txt">]><r>&external;</r>"#;
    let mut parser =
        ByteParser::with_resource_requests(&(ReaderOptions::default()).into()).unwrap();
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
    assert_eq!(
        doc.string_value(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        ),
        "resolved"
    );
}

// ---- The std::io and filesystem veneer ------------------------------------------------

/// The file helpers are meant to be a veneer and nothing more: whatever route the bytes take,
/// the resulting document — and the serialized form it round-trips to — must be identical.
#[cfg(feature = "std")]
#[test]
fn file_veneer_round_trips_through_the_same_document() {
    const SOURCE: &str = r#"<?xml version="1.0"?><r a="1"><c>text &amp; more</c><e/></r>"#;

    let scratch = crate::scratch_dir::ScratchDir::new();
    let dir = scratch.path();
    let path = dir.join("doc.xml");
    fs::write(&path, SOURCE).unwrap();

    let from_file = IoEventReader::from_file(&path)
        .and_then(Document::parse)
        .unwrap();
    let from_str = Document::parse(StringEventReader::from_str(SOURCE)).unwrap();
    assert_eq!(
        from_file.to_xml_string().unwrap(),
        from_str.to_xml_string().unwrap()
    );

    // Streaming through io::Write must agree with the in-memory serializer byte for byte.
    let out = dir.join("out.xml");
    from_file.write_file(&out).unwrap();
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        from_str.to_xml_string().unwrap()
    );

    let reparsed = IoEventReader::from_file(&out)
        .and_then(Document::parse)
        .unwrap();
    assert_eq!(
        reparsed.to_xml_string().unwrap(),
        from_str.to_xml_string().unwrap()
    );
}

/// A missing file must surface as an error rather than a panic.
#[cfg(feature = "std")]
#[test]
fn parse_file_reports_a_missing_file() {
    let err = IoEventReader::from_file("/nonexistent/exemel/does-not-exist.xml")
        .and_then(Document::parse)
        .unwrap_err();
    assert!(
        format!("{err}").contains("No such file") || format!("{err}").contains("cannot find"),
        "expected the I/O cause to be preserved, got: {err}"
    );
}

/// An external parameter entity referenced early in a long internal subset: the shape that makes
/// the reader re-reach the reference on every refill, so it also proves the DOM front-end inherits
/// the memoization rather than re-requesting per chunk.
fn document() -> String {
    let mut tail = String::new();
    for i in 0..30 {
        let _ = write!(tail, "<!ELEMENT e{i} EMPTY>");
    }
    format!("<!DOCTYPE r [<!ENTITY % pe SYSTEM \"pe.dtd\">%pe;{tail}]><r>&greeting;</r>")
}

fn resources() -> BTreeMap<&'static str, &'static str> {
    BTreeMap::from([("pe.dtd", "<!ENTITY greeting \"hi\">")])
}

/// Drive a byte parser to completion, serving resource requests and counting them.
fn drive(
    doc: &str,
    chunk: usize,
    resources: &BTreeMap<&str, &str>,
) -> (Document, BTreeMap<String, usize>) {
    let mut parser =
        ByteParser::with_resource_requests(&(ReaderOptions::default()).into()).unwrap();
    let mut requests: BTreeMap<String, usize> = BTreeMap::new();
    for bytes in doc.as_bytes().chunks(chunk) {
        let mut operation = parser.push(bytes).unwrap();
        while let Some(item) = operation.next_item() {
            match item.expect("parse failed") {
                ParserItem::Resource(request) => {
                    let system_id = request.system_id();
                    let count = requests.entry(system_id.to_string()).or_default();
                    *count += 1;
                    assert!(
                        *count <= 8,
                        "{system_id} requested {count} times: answers are not being remembered"
                    );
                    match resources.get(system_id) {
                        Some(text) => request.provide(text),
                        None => request.unavailable(),
                    }
                }
                _ => panic!("push must not complete the document"),
            }
        }
    }
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(tree) = completion.next_item().unwrap().expect("finish failed") else {
        panic!("resources must be resolved before completion");
    };
    assert!(completion.next_item().is_none());
    (tree, requests)
}

#[test]
fn suspended_parse_resumes_and_builds_the_expanded_tree() {
    let doc = document();
    let (tree, requests) = drive(&doc, doc.len(), &resources());
    assert_eq!(
        tree.to_xml_string().unwrap(),
        "\n<!DOCTYPE r><r>hi</r>",
        "the external parameter entity's declaration was not applied"
    );
    assert_eq!(requests.get("pe.dtd"), Some(&1));
}

#[test]
fn tree_and_fetch_count_are_the_same_at_every_chunk_size() {
    let doc = document();
    let (expected, _) = drive(&doc, doc.len(), &resources());
    let expected = expected.to_xml_string().unwrap();
    for chunk in [1, 2, 3, 17, 64, doc.len()] {
        let (tree, requests) = drive(&doc, chunk, &resources());
        assert_eq!(
            tree.to_xml_string().unwrap(),
            expected,
            "chunk {chunk} diverged"
        );
        assert_eq!(
            requests.get("pe.dtd"),
            Some(&1),
            "chunk {chunk}: fetched more than once ({requests:?})"
        );
    }
}

#[test]
fn unavailable_resource_is_asked_for_once_and_the_reference_is_skipped() {
    let doc = document();
    let empty = BTreeMap::new();
    let (tree, requests) = drive(&doc, 13, &empty);
    assert_eq!(requests.get("pe.dtd"), Some(&1));
    assert_eq!(
        tree.to_xml_string().unwrap(),
        "\n<!DOCTYPE r><r></r>",
        "an unavailable entity should expand to nothing"
    );
}

#[test]
fn parser_without_resource_requests_never_suspends() {
    let doc = document();
    let mut parser = ByteParser::new().unwrap();
    assert!(parser.push(&doc).unwrap().next_item().is_none());
    let mut completion = parser.finish().unwrap();
    let ParserItem::Complete(tree) = completion.next_item().unwrap().unwrap() else {
        panic!("suspended without opting in");
    };
    assert_eq!(tree.to_xml_string().unwrap(), "\n<!DOCTYPE r><r></r>");
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_parser_suspends_and_resumes() {
    let doc = document();
    for chunk in [1, 11, doc.len()] {
        let mut parser =
            ReadOnlyByteParser::with_resource_requests(&(ReaderOptions::default()).into()).unwrap();
        let mut requests = 0_usize;
        for bytes in doc.as_bytes().chunks(chunk) {
            let mut operation = parser.push(bytes).unwrap();
            while let Some(item) = operation.next_item() {
                match item.expect("parse failed") {
                    ParserItem::Resource(request) => {
                        requests += 1;
                        assert!(requests <= 8, "answers are not being remembered");
                        match resources().get(request.system_id()) {
                            Some(text) => request.provide(text),
                            None => request.unavailable(),
                        }
                    }
                    _ => panic!("push must not complete the document"),
                }
            }
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(tree) = completion.next_item().unwrap().expect("finish failed")
        else {
            panic!("resources must be resolved before completion");
        };
        assert!(completion.next_item().is_none());
        assert_eq!(
            tree.string_value(LegacyNavigator::root_handle(&tree)),
            "hi",
            "chunk {chunk}: external entity not expanded"
        );
        assert_eq!(requests, 1, "chunk {chunk}: fetched more than once");
    }
}
