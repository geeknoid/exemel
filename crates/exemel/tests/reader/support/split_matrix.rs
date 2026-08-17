//! Byte/string differential matrix; compiled as private reader unit tests with default features.
//!
//! Fast matrix for both XML versions:
//! `cargo test -p exemel --lib reader::byte_reader::split_matrix::`
//!
//! Exhaustive, single-threaded, default-feature corpus runs:
//! `cargo test -p exemel --lib reader_split_matrix_exhaustive -- --ignored --nocapture --test-threads=1`
//! Catalog/path/negative-reference preflight without byte sweeps:
//! `cargo test -p exemel --lib reader_split_matrix_oasis_inventory_preflight -- --ignored --nocapture`
//!
//! These are quadratic in each document's byte length: configured modes times every split, parsing
//! the complete document each time. There is no size cap, version filter, sampling, or xfail list.
//! `XMLconf` includes every case in its 21 leaf catalogs, including OASIS/NIST XML cases.
//! The separate fetched OASIS XSLT/XPath population comes only from testsuite/TESTS/catalog.xml:
//! every input-file in every role and scenario, plus every output-file with compare="XML"
//! (the catalog's default comparison). Inputs resolve under major-path/file-path; XML reference
//! outputs resolve under major-path/REF_OUT/file-path. Canonical fixture paths are deduplicated,
//! with declared-reference counts reported. No extension filter is applied. Non-case DOCS,
//! README/assets/catalog metadata and non-XML comparison outputs are outside this population.
//! Windows-authored names resolve exactly first, then by a unique ASCII case-only component
//! match. Ambiguous names and genuinely absent declared fixtures remain errors.
//! Source-verified expected-absent negative resources are recorded and checked separately, never
//! counted as swept document bytes. This is not a general exemption for missing error-case inputs.
//! Preflight reports every unexplained required-file failure before starting any byte sweep.
//! Missing corpora fail explicitly. Both readers use their normal internal-subset-only policy:
//! this compares reader behavior, not external-resource loading or upstream conformance verdicts.
//! Successful streams join only adjacent Text events with equal origins after complete draining.
//! All other event boundaries and metadata remain exact.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::assertions_on_result_states,
    reason = "differential reader test harness"
)]

#[path = "../../support/owned_events.rs"]
mod owned_events;
#[path = "xmlconf_catalogs.rs"]
mod xmlconf_catalogs;

use super::ByteReader;
use crate::ErrorCategory;
use crate::model::{EventKind, EventOrigin, XmlEvent};
use crate::reader::encoding;
use crate::reader::{ReaderItem, ReaderItems, ReaderOptions, StringEventReader};
use exemel_test_corpus::{Suite, ensure};
use owned_events::OwnedEvent;
use roxmltree::{Document as CatalogDocument, Node as CatalogNode};
use std::borrow::ToOwned;
use std::collections::{BTreeMap, BTreeSet};
use std::eprintln;
use std::format;
use std::fs;
use std::io::{self, ErrorKind};
use std::panic;
use std::path::{Component, Path, PathBuf};
use std::string::String;
use std::vec::Vec;
use xmlconf_catalogs::CATALOGS;

type Outcome = Result<Vec<OwnedEvent>, ErrorCategory>;

#[derive(Clone, Copy)]
enum Expectation {
    Accept,
    Reject(ErrorCategory),
    Oracle,
}

fn normalize_adjacent_text(events: Vec<OwnedEvent>) -> Vec<OwnedEvent> {
    let mut source = events.into_iter().peekable();
    let mut normalized = Vec::new();
    while let Some(event) = source.next() {
        let Some((mut text, origin)) = event.with_event(|event| match event.kind() {
            EventKind::Text(text) => Some((
                text.to_owned(),
                event
                    .event_origin()
                    .map(|origin| origin.base_uri().to_owned()),
            )),
            _ => None,
        }) else {
            normalized.push(event);
            continue;
        };
        while let Some(next) = source.peek() {
            let merged = next.with_event(|next| {
                if next.event_origin().map(|origin| origin.base_uri()) != origin.as_deref() {
                    return false;
                }
                if let EventKind::Text(value) = next.kind() {
                    text.push_str(value);
                    true
                } else {
                    false
                }
            });
            if !merged {
                break;
            }
            let _ = source.next();
        }
        normalized.push(OwnedEvent::capture(
            &XmlEvent::new(EventKind::Text(&text))
                .with_origin(origin.as_deref().map(EventOrigin::new)),
        ));
    }
    normalized
}

fn whole(bytes: &[u8], options: &ReaderOptions) -> Outcome {
    let xml = encoding::decode(bytes).map_err(|error| error.category())?;
    let mut reader = StringEventReader::from_str_with_options(&xml, options);
    let mut events = Vec::new();
    while let Some(event) = reader.next_event() {
        events.push(OwnedEvent::capture(
            &event.map_err(|error| error.category())?,
        ));
    }
    Ok(normalize_adjacent_text(events))
}

fn drain<B: AsRef<[u8]>>(
    operation: &mut ReaderItems<'_, B>,
    events: &mut Vec<OwnedEvent>,
) -> Result<(), ErrorCategory> {
    while let Some(item) = operation.next_item() {
        match item.map_err(|error| error.category())? {
            ReaderItem::Event(event) => events.push(OwnedEvent::capture(&event)),
            ReaderItem::Resource(request) => request.unavailable(),
        }
        // Drop the event borrow first. Only decoded, consumed text is discarded: the operation's
        // unread source tail and the decoder's incomplete code unit must remain untouched.
        operation.compact_consumed_for_test();
    }
    Ok(())
}

fn chunked<'a>(chunks: impl IntoIterator<Item = &'a [u8]>, options: &ReaderOptions) -> Outcome {
    let mut reader = ByteReader::with_options(options);
    let mut events = Vec::new();
    for chunk in chunks {
        let mut operation = reader.push(chunk).map_err(|error| error.category())?;
        drain(&mut operation, &mut events)?;
    }
    let mut operation = reader.finish().map_err(|error| error.category())?;
    drain(&mut operation, &mut events)?;
    // Text may fragment across push operations. Normalize only the completed stream.
    Ok(normalize_adjacent_text(events))
}

#[test]
fn reader_split_matrix_text_normalization_preserves_origins_and_event_boundaries() {
    fn capture(kind: EventKind<'_>, origin: Option<&str>) -> OwnedEvent {
        OwnedEvent::capture(&XmlEvent::new(kind).with_origin(origin.map(EventOrigin::new)))
    }

    let events = std::vec![
        capture(EventKind::Text("a"), Some("urn:a")),
        capture(EventKind::Text("b"), Some("urn:a")),
        capture(EventKind::CData("c"), Some("urn:a")),
        capture(EventKind::Text("d"), Some("urn:a")),
        capture(EventKind::EntityReference("e"), Some("urn:a")),
        capture(EventKind::Text("f"), Some("urn:a")),
        capture(EventKind::Text("g"), Some("urn:b")),
        capture(EventKind::Text("h"), None),
        capture(EventKind::Text("i"), None),
    ];
    assert_eq!(
        normalize_adjacent_text(events),
        std::vec![
            capture(EventKind::Text("ab"), Some("urn:a")),
            capture(EventKind::CData("c"), Some("urn:a")),
            capture(EventKind::Text("d"), Some("urn:a")),
            capture(EventKind::EntityReference("e"), Some("urn:a")),
            capture(EventKind::Text("f"), Some("urn:a")),
            capture(EventKind::Text("g"), Some("urn:b")),
            capture(EventKind::Text("hi"), None),
        ]
    );
}

fn modes(base: ReaderOptions) -> impl ExactSizeIterator<Item = (&'static str, ReaderOptions)> {
    [
        ("default", base),
        ("coalescing", base.with_coalesce_character_data(true)),
        (
            "entity-reference",
            base.with_entity_references_as_events(true),
        ),
        (
            "coalescing+entity-reference",
            base.with_coalesce_character_data(true)
                .with_entity_references_as_events(true),
        ),
    ]
    .into_iter()
}

fn matrix(name: &str, bytes: &[u8], base: ReaderOptions, expectation: Expectation) {
    for (mode, options) in modes(base) {
        let expected = whole(bytes, &options);
        match expectation {
            Expectation::Accept => assert!(expected.is_ok(), "{name}, {mode}: {expected:?}"),
            Expectation::Reject(category) => {
                assert_eq!(
                    expected.as_ref().err(),
                    Some(&category),
                    "{name}, {mode}: {expected:?}"
                );
            }
            Expectation::Oracle => {}
        }
        // A whole-string character/encoding precheck can correctly fail before a streaming
        // parser emits a valid prefix. Failed parses compare categories, never partial events.
        for split in 0..=bytes.len() {
            let actual = panic::catch_unwind(|| {
                chunked([&bytes[..split], &[][..], &bytes[split..]], &options)
            })
            .unwrap_or_else(|_| panic!("{name}, {mode}, split {split}: reader panicked"));
            assert_eq!(actual, expected, "{name}, {mode}, split {split}");
        }
        let actual = panic::catch_unwind(|| chunked(bytes.chunks(1), &options))
            .unwrap_or_else(|_| panic!("{name}, {mode}, one-byte chunks: reader panicked"));
        assert_eq!(actual, expected, "{name}, {mode}, one-byte chunks");
    }
}

#[test]
fn reader_split_matrix_simple_attribute_limits_and_duplicates() {
    let options = ReaderOptions::default();
    for (xml, limit, expectation) in [
        ("<r a='1' />", 1, Expectation::Accept),
        ("<r a='1' b='2' />", 2, Expectation::Accept),
        (
            "<r a='1' b='2'/>",
            1,
            Expectation::Reject(ErrorCategory::ResourceLimit),
        ),
        (
            "<r a='é' b='2'/>",
            1,
            Expectation::Reject(ErrorCategory::ResourceLimit),
        ),
        (
            "<r a='1' b='2' c='3' />",
            2,
            Expectation::Reject(ErrorCategory::ResourceLimit),
        ),
        (
            "<r a='1' a='2'/>",
            4,
            Expectation::Reject(ErrorCategory::InvalidInput),
        ),
        (
            "<r a='1' b='2' a='3'/>",
            4,
            Expectation::Reject(ErrorCategory::InvalidInput),
        ),
    ] {
        matrix(
            &format!("simple attributes {xml}, limit {limit}"),
            xml.as_bytes(),
            options.with_max_attributes_per_element(limit),
            expectation,
        );
    }
}

#[test]
fn reader_split_matrix_attribute_equals_whitespace() {
    let options = ReaderOptions::default();
    let xml = concat!(
        "<!DOCTYPE doc [\r\n",
        "<!ELEMENT doc (#PCDATA)>\r\n",
        "<!ATTLIST doc a1 CDATA #IMPLIED>\r\n",
        "]>\r\n",
        "<doc a1 = \"v1\"></doc>\r\n",
    );
    matrix(
        "xmltest valid-sa-005: whitespace before attribute equals",
        xml.as_bytes(),
        options,
        Expectation::Accept,
    );
    matrix(
        "attribute equals whitespace in recovery",
        xml.as_bytes(),
        options.with_recover(true),
        Expectation::Accept,
    );
    matrix(
        "attribute equals whitespace without a DTD",
        b"<doc a1 = \"v1\"></doc>",
        options,
        Expectation::Accept,
    );
    for whitespace in [" ", "\t", "\r", "\n", "\r\n", " \t\r\n "] {
        for quote in ['\'', '"'] {
            let xml = format!(
                "<!DOCTYPE doc [<!ATTLIST doc a2 CDATA 'default'>]>\
                 <doc xmlns:p{whitespace}={whitespace}{quote}urn:p{quote} \
                 a1{whitespace}={whitespace}{quote}v1{quote} \
                 p:a{whitespace}={whitespace}{quote}v2{quote}></doc>"
            );
            matrix(
                "attribute equals with XML whitespace and DTD defaults",
                xml.as_bytes(),
                options,
                Expectation::Accept,
            );
        }
    }
    for xml in ["<doc a1 ", "<doc a1 =", "<doc a1 'v1'/>", "<doc a1 >"] {
        matrix(
            "missing attribute equals or value remains invalid",
            xml.as_bytes(),
            options,
            Expectation::Reject(ErrorCategory::InvalidInput),
        );
    }
}

#[test]
fn reader_split_matrix_adversarial() {
    let options = ReaderOptions::default();
    for xml in [
        "<r><!-->x--><!--->x--><!---x--><c/><!-->--></r>",
        "<?xml version='1.1'?><r xmlns:p=''><c/></r>",
        "<?xml version='1.1'?><r xmlns:p='urn:p'><a xmlns:p=''/><p:b/></r>",
        "<?xml version='1.1'?><r a='a\u{85}b\u{2028}c'>a\r\u{85}b\u{2028}c</r>",
        "<?xml version='1.1'?><r><!--->x--><![CDATA[a\u{85}b]]><?p x\u{2028}y?></r>",
        concat!(
            "<?xml version='1.0' standalone='yes'?>",
            "<!DOCTYPE r [<!ENTITY e 'entity'><!ATTLIST r a CDATA 'default'>]>",
            "<?before data?><r xmlns='urn:r' xmlns:p='urn:p' p:a='é'>",
            "a&amp;&e;&#x1F600;<![CDATA[b\r\nc]]><p:c xml:space='preserve'/>",
            "<!--->x--><?inside data?></r><?after data?>"
        ),
    ] {
        matrix(xml, xml.as_bytes(), options, Expectation::Accept);
    }
    for xml in [
        "<r><!-- a--b --></r>",
        "<r><!--->x--",
        "<r xmlns:p=''/>",
        "<?xml version='1.1'?><r xmlns:p='urn:p'><a xmlns:p=''><p:b/></a></r>",
        "<?xml version='1.1'?><r>\u{1}</r>",
        "<r><c/></wrong>\u{0}",
        "<r><c/>&missing;</r>",
    ] {
        matrix(
            xml,
            xml.as_bytes(),
            options,
            Expectation::Reject(ErrorCategory::InvalidInput),
        );
    }
    let xml11_reference = "<?xml version='1.1'?><r>&#x1;</r>";
    matrix(
        "XML 1.1 restricted character reference",
        xml11_reference.as_bytes(),
        options,
        Expectation::Accept,
    );
    for xml in ["<r><a>text", "<r><a>x</b><c>y</c></r>", "<r><a/></r><c/>"] {
        matrix(
            "recovery",
            xml.as_bytes(),
            options.with_recover(true),
            Expectation::Accept,
        );
    }

    let xml = "<r><a/>é𐀀&amp;tail</r>";
    for bytes in [
        [b"\xef\xbb\xbf".as_slice(), xml.as_bytes()].concat(),
        [0xff, 0xfe]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect(),
        [0xfe, 0xff]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_be_bytes))
            .collect(),
        b"<?xml version='1.0' encoding='windows-1252'?><r><a/>\x80</r>".to_vec(),
    ] {
        matrix("encoded input", &bytes, options, Expectation::Accept);
    }
    for bytes in [
        b"<r><a/>\xc3".as_slice(),
        b"<r><a/>\xf0\x9f!",
        b"<r><a/>\xff",
        b"\xff\xfe<\0r\0>\0<\0a\0/\0>\0\x00",
    ] {
        matrix(
            "incomplete or invalid encoding after an event",
            bytes,
            options,
            Expectation::Reject(ErrorCategory::InvalidInput),
        );
    }
    let xml = format!(
        "<r><a/><!--{}--><b a='é'/>tail</r>",
        "x".repeat(crate::reader::decode_buffer::READ_CHUNK + 9)
    );
    matrix(
        "unread source bytes beyond the demand-driven decode window",
        xml.as_bytes(),
        options,
        Expectation::Accept,
    );
}

#[test]
fn reader_split_matrix_generated() {
    let options = ReaderOptions::default();
    for index in 0..16 {
        let version = if index % 2 == 0 { "1.0" } else { "1.1" };
        let comment = [">x", "->x", "-x", "ordinary"][index % 4];
        let xml = format!(
            "<?xml version='{version}'?><!DOCTYPE r [<!ENTITY e 'é'>\
             <!ATTLIST r a CDATA 'v{index}'>]><r xmlns:p='urn:{index}'>\
             <!--{comment}-->{}<![CDATA[{}]]>&e;&amp;&#65;\
             <p:a n='{index}'/><b xmlns='urn:b'/></r>",
            "é\r\n".repeat(index % 5),
            "𐀀".repeat(index % 3)
        );
        matrix(
            &format!("generated {index}"),
            xml.as_bytes(),
            options,
            Expectation::Accept,
        );
    }
    for count in [3, 4, 5, 12] {
        for namespace in [false, true] {
            let defaults: String = (0..count)
                .map(|index| {
                    if namespace {
                        format!(" xmlns:p{index} CDATA 'urn:{index}'")
                    } else {
                        format!(" a{index} CDATA 'v{index}'")
                    }
                })
                .collect();
            let xml = format!("<!DOCTYPE r [<!ATTLIST r{defaults}>]><r/>");
            matrix(
                &format!("DTD defaults: {count}, namespaces={namespace}"),
                xml.as_bytes(),
                options.with_max_attributes_per_element(4),
                if count <= 4 {
                    Expectation::Accept
                } else {
                    Expectation::Reject(ErrorCategory::ResourceLimit)
                },
            );
        }
    }
    let declaration = "<?xml version='1.0' encoding='UTF-8'?>";
    for length in 0..declaration.len() {
        matrix(
            &format!("incomplete declaration, prefix {length}"),
            &declaration.as_bytes()[..length],
            options,
            Expectation::Reject(ErrorCategory::InvalidInput),
        );
    }
    for options in [
        options.with_max_declaration_len(32),
        options.with_max_text_len(32).with_max_declaration_len(128),
        options.with_max_declaration_len(32).with_max_text_len(128),
    ] {
        for length in [31, 32, 33] {
            let xml = format!("<?xml{}", " ".repeat(length));
            matrix(
                &format!("unterminated declaration, body {length}, {options:?}"),
                xml.as_bytes(),
                options,
                Expectation::Reject(if length > 32 {
                    ErrorCategory::ResourceLimit
                } else {
                    ErrorCategory::InvalidInput
                }),
            );
        }
    }
    let xml = format!("<?xml{}", " ".repeat(options.max_declaration_len() + 1));
    matrix(
        "unterminated declaration exceeds the default declaration limit",
        xml.as_bytes(),
        options,
        Expectation::Reject(ErrorCategory::ResourceLimit),
    );
}

fn xmlconf_documents(root: &Path) -> Vec<(String, PathBuf)> {
    let mut documents = Vec::new();
    for catalog in CATALOGS {
        let path = root.join(catalog);
        let raw = fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let text = encoding::decode(&raw).unwrap();
        let mut body = text.strip_prefix('\u{feff}').unwrap_or(&text).trim_start();
        if body.starts_with("<?xml") {
            let end = body.find("?>").expect("catalog XML declaration");
            body = &body[end + 2..];
        }
        // Some leaf catalogs are sequences of TEST elements, not complete XML documents.
        let wrapped = format!("<catalog>{body}</catalog>");
        let mut reader = StringEventReader::from_str(&wrapped);
        let before = documents.len();
        while let Some(event) = reader.next_event() {
            if let EventKind::StartElement {
                name, attributes, ..
            } = event.unwrap().kind()
                && name.local == "TEST"
            {
                let id = attributes.get(None, "ID").expect("catalog TEST ID");
                let uri = attributes.get(None, "URI").expect("catalog TEST URI");
                documents.push((format!("{catalog}: {id}"), path.parent().unwrap().join(uri)));
            }
        }
        assert!(documents.len() > before, "empty catalog: {catalog}");
    }
    documents
}

#[derive(Debug, Default)]
struct OasisInventory {
    references: Vec<(String, PathBuf)>,
    negative_imports: Vec<OasisNegativeImport>,
    negative_data: Vec<OasisNegativeData>,
    cases: usize,
    scenarios: usize,
    inputs: usize,
    xml_outputs: usize,
    excluded_outputs: usize,
}

#[derive(Debug)]
struct OasisNegativeImport {
    name: String,
    path: PathBuf,
    principal: PathBuf,
    source_catalog: PathBuf,
}

#[derive(Clone, Copy, Debug)]
struct OasisNegativeDataCase {
    variation: &'static str,
    instruction: &'static str,
    stylesheet: &'static str,
}

#[derive(Debug)]
struct OasisNegativeData {
    name: String,
    path: PathBuf,
    principal: PathBuf,
    source_catalog: PathBuf,
    case: OasisNegativeDataCase,
}

const OASIS_LONG_IMPORT_PURPOSE: &str =
    "XSLT - xsl:import | Boundary Cases | Import a Stylesheet which has a longer filename";

fn oasis_long_import_filename() -> String {
    format!("91162{}.xsl", "a".repeat(191))
}

fn is_oasis_negative_import(
    major: &str,
    case: CatalogNode<'_, '_>,
    index: usize,
    scenario: CatalogNode<'_, '_>,
    file: CatalogNode<'_, '_>,
) -> bool {
    major == "MSFT_Conformance_Tests"
        && case.attribute("id") == Some("Import__91162")
        && index == 0
        && scenario.attribute("operation") == Some("execution-error")
        && file.has_tag_name("input-file")
        && file.attribute("role") == Some("supplemental-stylesheet")
        && file.text().unwrap_or("").trim() == oasis_long_import_filename()
        && case
            .children()
            .find(|node| node.has_tag_name("purpose"))
            .and_then(|node| node.text())
            .is_some_and(|purpose| {
                purpose
                    .split_whitespace()
                    .eq(OASIS_LONG_IMPORT_PURPOSE.split_whitespace())
            })
        && scenario
            .children()
            .filter(|node| {
                node.has_tag_name("input-file")
                    && node.attribute("role") == Some("principal-stylesheet")
            })
            .map(|node| node.text().unwrap_or("").trim())
            .eq(["91162.xsl"])
}

fn oasis_duplicate_parameter_purpose(instruction: &str) -> String {
    format!(
        "It is an error if a single xsl:{instruction} element contains more than one \
         xsl:with-param element with the same name. [Bug 71240]"
    )
}

fn oasis_negative_data_case(
    major: &str,
    case: CatalogNode<'_, '_>,
    index: usize,
    scenario: CatalogNode<'_, '_>,
    file: CatalogNode<'_, '_>,
) -> Option<OasisNegativeDataCase> {
    let evidence = match case.attribute("id")? {
        "Template_ApplyTemplateWithDuplicateParameter" => OasisNegativeDataCase {
            variation: "ApplyTemplateWithDuplicateParameter",
            instruction: "apply-templates",
            stylesheet: "xslt_template_duplicate_param.xsl",
        },
        "Template_CallTemplateWithDuplicateParameter" => OasisNegativeDataCase {
            variation: "CallTemplateWithDuplicateParameter",
            instruction: "call-template",
            stylesheet: "xslt_call_template_duplicate_param.xsl",
        },
        _ => return None,
    };
    let purpose = oasis_duplicate_parameter_purpose(evidence.instruction);
    (major == "MSFT_Conformance_Tests"
        && index == 0
        && scenario.attribute("operation") == Some("execution-error")
        && file.has_tag_name("input-file")
        && file.attribute("role") == Some("principal-data")
        && file.text().unwrap_or("").trim() == "IDontExist.xml"
        && case
            .children()
            .find(|node| node.has_tag_name("purpose"))
            .and_then(|node| node.text())
            .is_some_and(|text| text.split_whitespace().eq(purpose.split_whitespace()))
        && scenario
            .children()
            .filter(|node| {
                node.has_tag_name("input-file")
                    && node.attribute("role") == Some("principal-stylesheet")
            })
            .map(|node| node.text().unwrap_or("").trim())
            .eq([evidence.stylesheet]))
    .then_some(evidence)
}

fn oasis_inventory(root: &Path, catalog: &str) -> OasisInventory {
    let document = CatalogDocument::parse(catalog).expect("parse OASIS catalog.xml");
    let suite = document.root_element();
    assert!(suite.has_tag_name("test-suite"), "OASIS test-suite root");
    let mut inventory = OasisInventory::default();
    for catalog in suite
        .children()
        .filter(|node| node.has_tag_name("test-catalog"))
    {
        let mut major = String::new();
        for child in catalog.children().filter(roxmltree::Node::is_element) {
            if child.has_tag_name("major-path") {
                child
                    .text()
                    .expect("major-path text")
                    .trim()
                    .clone_into(&mut major);
                continue;
            }
            if !child.has_tag_name("test-case") {
                continue;
            }
            inventory.cases += 1;
            let id = child.attribute("id").expect("OASIS test-case id");
            assert!(!major.is_empty(), "{id}: missing major-path");
            let file_path = child
                .children()
                .find(|node| node.has_tag_name("file-path"))
                .and_then(|node| node.text())
                .unwrap_or("")
                .trim();
            let base = root.join(&major);
            let input_dir = base.join(file_path);
            let output_dir = base.join("REF_OUT").join(file_path);
            let before = inventory.scenarios;
            for (index, scenario) in child
                .children()
                .filter(|node| node.has_tag_name("scenario"))
                .enumerate()
            {
                inventory.scenarios += 1;
                let operation = scenario.attribute("operation").unwrap_or("standard");
                for file in scenario.children().filter(roxmltree::Node::is_element) {
                    let directory = if file.has_tag_name("input-file") {
                        inventory.inputs += 1;
                        &input_dir
                    } else if file.has_tag_name("output-file") {
                        if file.attribute("compare").unwrap_or("XML") != "XML" {
                            inventory.excluded_outputs += 1;
                            continue;
                        }
                        inventory.xml_outputs += 1;
                        &output_dir
                    } else {
                        continue;
                    };
                    let filename = file.text().unwrap_or("").trim();
                    assert!(!filename.is_empty(), "{id}: empty declared fixture name");
                    let role = file.attribute("role").unwrap_or("unspecified");
                    let name = format!(
                        "{major}/{id}, scenario {index} ({operation}), {} role={role}: {filename}",
                        file.tag_name().name()
                    );
                    let path = directory.join(filename);
                    if is_oasis_negative_import(&major, child, index, scenario, file) {
                        inventory.negative_imports.push(OasisNegativeImport {
                            name,
                            path,
                            principal: input_dir.join("91162.xsl"),
                            source_catalog: input_dir.join("Import.xml"),
                        });
                    } else if let Some(case) =
                        oasis_negative_data_case(&major, child, index, scenario, file)
                    {
                        inventory.negative_data.push(OasisNegativeData {
                            name,
                            path,
                            principal: input_dir.join(case.stylesheet),
                            source_catalog: input_dir.join("Template.xml"),
                            case,
                        });
                    } else {
                        inventory.references.push((name, path));
                    }
                }
            }
            assert!(inventory.scenarios > before, "{id}: missing scenario");
        }
    }
    assert!(inventory.cases > 0, "OASIS catalog contains no test cases");
    inventory
}

fn unique_case_folded_path(
    requested: &Path,
    candidates: impl IntoIterator<Item = io::Result<PathBuf>>,
) -> io::Result<PathBuf> {
    let filename = requested
        .file_name()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "fixture path lacks a filename"))?;
    let mut matched: Option<PathBuf> = None;
    for candidate in candidates {
        let candidate = candidate?;
        if !candidate.file_name().is_some_and(|name| {
            name.as_encoded_bytes()
                .eq_ignore_ascii_case(filename.as_encoded_bytes())
        }) {
            continue;
        }
        if let Some(previous) = matched {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "ambiguous case-only fixture component {}: {} and {}",
                    requested.display(),
                    previous.display(),
                    candidate.display()
                ),
            ));
        }
        matched = Some(candidate);
    }
    matched.ok_or_else(|| {
        io::Error::new(
            ErrorKind::NotFound,
            format!("no case-only fixture component for {}", requested.display()),
        )
    })
}

fn canonical_oasis_fixture(path: &Path) -> io::Result<PathBuf> {
    match path.canonicalize() {
        Ok(canonical) => return Ok(canonical),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if let Component::Normal(_) = component {
            let requested = resolved.join(component.as_os_str());
            match fs::symlink_metadata(&requested) {
                Ok(_) => resolved = requested,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    let directory = if resolved.as_os_str().is_empty() {
                        Path::new(".")
                    } else {
                        &resolved
                    };
                    let candidates =
                        fs::read_dir(directory)?.map(|entry| entry.map(|entry| entry.path()));
                    resolved = unique_case_folded_path(&requested, candidates)?;
                }
                Err(error) => return Err(error),
            }
        } else {
            resolved.push(component.as_os_str());
        }
    }
    let canonical = resolved.canonicalize()?;
    eprintln!(
        "OASIS case-only fixture resolution: {} -> {}",
        path.display(),
        canonical.display()
    );
    Ok(canonical)
}

fn verify_oasis_negative_import_evidence(principal: &str, source_catalog: &str) -> io::Result<()> {
    let principal = CatalogDocument::parse(principal).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("negative-import principal: {error}"),
        )
    })?;
    let expected = oasis_long_import_filename();
    let root = principal.root_element();
    let namespace = "http://www.w3.org/1999/XSL/Transform";
    if !root.has_tag_name((namespace, "stylesheet"))
        || !root
            .children()
            .filter(|node| node.has_tag_name((namespace, "import")))
            .map(|node| node.attribute("href"))
            .eq([Some(expected.as_str())])
    {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Import__91162 principal no longer imports exactly the declared negative resource",
        ));
    }
    let source = CatalogDocument::parse(source_catalog).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("negative-import source catalog: {error}"),
        )
    })?;
    let variations: Vec<_> = source
        .root_element()
        .children()
        .filter(|node| node.has_tag_name("variation") && node.attribute("name") == Some("_91162"))
        .collect();
    let [variation] = variations.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Import.xml must contain exactly one _91162 source variation",
        ));
    };
    let description_matches = variation
        .children()
        .find(|node| node.has_tag_name("description"))
        .and_then(|node| node.text())
        .is_some_and(|description| {
            description
                .split_whitespace()
                .eq(OASIS_LONG_IMPORT_PURPOSE.split_whitespace())
        });
    let expects_error = variation
        .children()
        .filter(|node| node.has_tag_name("result"))
        .map(|node| node.attribute("expected"))
        .eq([Some("invalid")]);
    let stylesheet_matches = variation
        .children()
        .filter(|node| node.has_tag_name("data"))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name("xsl"))
        .map(|node| node.text().unwrap_or("").trim())
        .eq(["91162.xsl"]);
    if !description_matches || !expects_error || !stylesheet_matches {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Import.xml no longer identifies _91162 as the negative long-filename import case",
        ));
    }
    Ok(())
}

fn require_oasis_negative_absence(resolution: io::Result<PathBuf>) -> io::Result<()> {
    match resolution {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(path) => Err(io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "expected-absent OASIS negative resource exists: {}",
                path.display()
            ),
        )),
    }
}

fn verify_oasis_negative_path(path: &Path) -> io::Result<()> {
    let parent =
        canonical_oasis_fixture(path.parent().expect("negative resource has a directory"))?;
    if !parent.is_dir() {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "negative resource's containing fixture directory is not a directory",
        ));
    }
    require_oasis_negative_absence(canonical_oasis_fixture(path))
}

fn verify_oasis_negative_import(reference: &OasisNegativeImport) -> io::Result<()> {
    let principal = fs::read_to_string(canonical_oasis_fixture(&reference.principal)?)?;
    let source_catalog = fs::read_to_string(canonical_oasis_fixture(&reference.source_catalog)?)?;
    verify_oasis_negative_import_evidence(&principal, &source_catalog)?;
    verify_oasis_negative_path(&reference.path)
}

fn verify_oasis_negative_data_evidence(
    case: OasisNegativeDataCase,
    principal: &str,
    source_catalog: &str,
) -> io::Result<()> {
    let principal = CatalogDocument::parse(principal).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("negative-data principal: {error}"),
        )
    })?;
    let namespace = "http://www.w3.org/1999/XSL/Transform";
    let duplicate_parameters = principal.descendants().any(|instruction| {
        if !instruction.has_tag_name((namespace, case.instruction)) {
            return false;
        }
        let mut names = BTreeSet::new();
        instruction
            .children()
            .filter(|node| node.has_tag_name((namespace, "with-param")))
            .filter_map(|node| node.attribute("name"))
            .any(|name| !names.insert(name))
    });
    if !duplicate_parameters {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "negative-data principal no longer contains the declared duplicate-parameter error",
        ));
    }
    let source = CatalogDocument::parse(source_catalog).map_err(|error| {
        io::Error::new(
            ErrorKind::InvalidData,
            format!("negative-data source catalog: {error}"),
        )
    })?;
    let variations: Vec<_> = source
        .root_element()
        .children()
        .filter(|node| {
            node.has_tag_name("variation") && node.attribute("name") == Some(case.variation)
        })
        .collect();
    let [variation] = variations.as_slice() else {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Template.xml must contain exactly one matching negative-data source variation",
        ));
    };
    let purpose = oasis_duplicate_parameter_purpose(case.instruction);
    let description_matches = variation
        .children()
        .find(|node| node.has_tag_name("description"))
        .and_then(|node| node.text())
        .is_some_and(|text| text.split_whitespace().eq(purpose.split_whitespace()));
    let expects_error = variation
        .children()
        .filter(|node| node.has_tag_name("result"))
        .map(|node| node.attribute("expected"))
        .eq([Some("invalid")]);
    let data_matches = variation
        .children()
        .filter(|node| node.has_tag_name("data"))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name("xml"))
        .map(|node| node.text().unwrap_or("").trim())
        .eq(["IDontExist.xml"]);
    let stylesheet_matches = variation
        .children()
        .filter(|node| node.has_tag_name("data"))
        .flat_map(|node| node.children())
        .filter(|node| node.has_tag_name("xsl"))
        .map(|node| node.text().unwrap_or("").trim())
        .eq([case.stylesheet]);
    if !description_matches || !expects_error || !data_matches || !stylesheet_matches {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "Template.xml no longer supports this expected-absent negative data reference",
        ));
    }
    Ok(())
}

fn verify_oasis_negative_data(reference: &OasisNegativeData) -> io::Result<()> {
    let principal = fs::read_to_string(canonical_oasis_fixture(&reference.principal)?)?;
    let source_catalog = fs::read_to_string(canonical_oasis_fixture(&reference.source_catalog)?)?;
    verify_oasis_negative_data_evidence(reference.case, &principal, &source_catalog)?;
    verify_oasis_negative_path(&reference.path)
}

fn require_oasis_complete_inventory(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "OASIS corpus preflight failed for {} required references:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn oasis_documents(root: &Path) -> Vec<(String, PathBuf)> {
    let catalog_path = root.join("catalog.xml");
    let catalog = fs::read_to_string(&catalog_path)
        .unwrap_or_else(|error| panic!("{}: {error}", catalog_path.display()));
    let inventory = oasis_inventory(root, &catalog);
    let references = inventory.references.len();
    let mut failures = Vec::new();
    let mut verified_absences = 0;
    for reference in &inventory.negative_imports {
        if let Err(error) = verify_oasis_negative_import(reference) {
            failures.push(format!("negative import {}: {error}", reference.name));
            continue;
        }
        verified_absences += 1;
        eprintln!(
            "Verified absent OASIS negative resource (not swept as bytes): {}; \
             principal {}; source {} variation _91162 expects invalid",
            reference.name,
            reference.principal.display(),
            reference.source_catalog.display()
        );
    }
    for reference in &inventory.negative_data {
        if let Err(error) = verify_oasis_negative_data(reference) {
            failures.push(format!("negative data {}: {error}", reference.name));
            continue;
        }
        verified_absences += 1;
        eprintln!(
            "Verified absent OASIS negative resource (not swept as bytes): {}; \
             principal {}; source {} variation {} expects invalid",
            reference.name,
            reference.principal.display(),
            reference.source_catalog.display(),
            reference.case.variation
        );
    }
    let mut documents: BTreeMap<PathBuf, (String, usize)> = BTreeMap::new();
    let mut resolved_references = 0;
    for (name, path) in inventory.references {
        let canonical = match canonical_oasis_fixture(&path) {
            Ok(canonical) if canonical.is_file() => canonical,
            Ok(_) => {
                failures.push(format!(
                    "required fixture {name} is not a file: {}",
                    path.display()
                ));
                continue;
            }
            Err(error) => {
                failures.push(format!(
                    "required fixture {name}, {}: {error}",
                    path.display()
                ));
                continue;
            }
        };
        resolved_references += 1;
        let (_, count) = documents.entry(canonical).or_insert((name, 0));
        *count += 1;
    }
    eprintln!(
        "OASIS catalog inventory: {} cases, {} scenarios, {} declared input references (all roles), \
         {} XML output references, {} non-XML comparison outputs excluded; \
         {} verified absent negative resource references (not swept as bytes); \
         {references} required document references, {resolved_references} resolved to \
         {} canonical fixtures ({} repeated references); {} preflight failures",
        inventory.cases,
        inventory.scenarios,
        inventory.inputs,
        inventory.xml_outputs,
        inventory.excluded_outputs,
        verified_absences,
        documents.len(),
        resolved_references - documents.len(),
        failures.len()
    );
    require_oasis_complete_inventory(&failures);
    documents
        .into_iter()
        .map(|(path, (name, count))| (format!("{name} [{count} catalog references]"), path))
        .collect()
}

#[test]
fn reader_split_matrix_oasis_negative_data_requires_specific_catalog_and_static_error_evidence() {
    let root = Path::new("testsuite/TESTS");
    for (variation, instruction, stylesheet) in [
        (
            "ApplyTemplateWithDuplicateParameter",
            "apply-templates",
            "xslt_template_duplicate_param.xsl",
        ),
        (
            "CallTemplateWithDuplicateParameter",
            "call-template",
            "xslt_call_template_duplicate_param.xsl",
        ),
    ] {
        let purpose = oasis_duplicate_parameter_purpose(instruction);
        let catalog = format!(
            "<test-suite><test-catalog><major-path>MSFT_Conformance_Tests</major-path>\
             <test-case id='Template_{variation}'><file-path>Template</file-path>\
             <purpose>{purpose}</purpose><scenario operation='execution-error'>\
             <input-file role='principal-data'>IDontExist.xml</input-file>\
             <input-file role='principal-stylesheet'>{stylesheet}</input-file>\
             </scenario></test-case></test-catalog></test-suite>"
        );
        let inventory = oasis_inventory(root, &catalog);
        assert_eq!(inventory.inputs, 2);
        assert_eq!(inventory.references.len(), 1);
        assert_eq!(inventory.negative_data.len(), 1);
        assert_eq!(
            inventory.references[0].1,
            root.join("MSFT_Conformance_Tests/Template")
                .join(stylesheet)
        );
        assert_eq!(
            inventory.negative_data[0].path,
            root.join("MSFT_Conformance_Tests/Template/IDontExist.xml")
        );
        for changed in [
            catalog.replace(variation, "UnreviewedErrorCase"),
            catalog.replace("execution-error", "standard"),
            catalog.replace("IDontExist.xml", "unexplained-missing.xml"),
        ] {
            let inventory = oasis_inventory(root, &changed);
            assert!(inventory.negative_data.is_empty());
            assert_eq!(inventory.references.len(), 2);
        }
        let principal = format!(
            "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'>\
             <xsl:template match='/'><xsl:{instruction}>\
             <xsl:with-param name='foo'/><xsl:with-param name='foo'/>\
             </xsl:{instruction}></xsl:template></xsl:stylesheet>"
        );
        let source = format!(
            "<testcase name='Template'><variation name='{variation}'>\
             <description>{purpose}</description><data>\
             <xml>IDontExist.xml</xml><xsl>{stylesheet}</xsl></data>\
             <result expected='invalid'/></variation></testcase>"
        );
        let case = inventory.negative_data[0].case;
        assert!(verify_oasis_negative_data_evidence(case, &principal, &source).is_ok());
        for (principal, source) in [
            (
                principal.replacen("name='foo'", "name='bar'", 1),
                source.clone(),
            ),
            (
                principal.clone(),
                source.replace("expected='invalid'", "expected='valid'"),
            ),
            (
                principal.clone(),
                source.replace("IDontExist.xml", "required.xml"),
            ),
        ] {
            assert_eq!(
                verify_oasis_negative_data_evidence(case, &principal, &source)
                    .unwrap_err()
                    .kind(),
                ErrorKind::InvalidData
            );
        }
    }
}

#[test]
fn reader_split_matrix_oasis_xml_outputs_stay_required_and_preflight_lists_all_failures() {
    let root = Path::new("testsuite/TESTS");
    let catalog = "<test-suite><test-catalog><major-path>MSFT_Conformance_Tests</major-path>\
        <test-case id='ProcessingInstruction_InvalidPIName2'>\
        <file-path>ProcessingInstruction</file-path><scenario operation='standard'>\
        <input-file role='principal-data'>books.xml</input-file>\
        <input-file role='principal-stylesheet'>xslt_invalid_pi_name2.xsl</input-file>\
        <output-file compare='XML' role='principal'>xslt_invalid_pi_name.txt</output-file>\
        </scenario></test-case></test-catalog></test-suite>";
    let inventory = oasis_inventory(root, catalog);
    assert_eq!(inventory.references.len(), 3);
    assert_eq!(inventory.xml_outputs, 1);
    assert!(inventory.negative_imports.is_empty());
    assert!(inventory.negative_data.is_empty());
    assert_eq!(
        inventory.references[2].1,
        root.join("MSFT_Conformance_Tests/REF_OUT/ProcessingInstruction/xslt_invalid_pi_name.txt")
    );
    let failures = std::vec![
        "required XML comparison output xslt_invalid_pi_name.txt".to_owned(),
        "another unexplained required fixture".to_owned(),
    ];
    let panic = panic::catch_unwind(|| require_oasis_complete_inventory(&failures))
        .expect_err("an incomplete inventory must never start the byte sweep");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap();
    assert!(message.contains("2 required references"));
    for failure in &failures {
        assert!(message.contains(failure));
    }
}

#[test]
fn reader_split_matrix_oasis_negative_import_requires_specific_catalog_and_source_evidence() {
    let filename = oasis_long_import_filename();
    let catalog = format!(
        "<test-suite><test-catalog><major-path>MSFT_Conformance_Tests</major-path>\
         <test-case id='Import__91162'><file-path>Import</file-path>\
         <purpose>{OASIS_LONG_IMPORT_PURPOSE}</purpose>\
         <scenario operation='execution-error'>\
         <input-file role='principal-data'>books.xml</input-file>\
         <input-file role='principal-stylesheet'>91162.xsl</input-file>\
         <input-file role='supplemental-stylesheet'>{filename}</input-file>\
         </scenario></test-case></test-catalog></test-suite>"
    );
    let root = Path::new("testsuite/TESTS");
    let inventory = oasis_inventory(root, &catalog);
    assert_eq!(inventory.inputs, 3);
    assert_eq!(inventory.references.len(), 2);
    assert_eq!(inventory.negative_imports.len(), 1);
    assert_eq!(
        inventory.negative_imports[0].path,
        root.join("MSFT_Conformance_Tests/Import").join(&filename)
    );
    for changed in [
        catalog.replace("Import__91162", "Import__91163"),
        catalog.replace("execution-error", "standard"),
        catalog.replace(&filename, "some-other-missing-resource.xsl"),
        catalog.replace("longer filename", "unrelated purpose"),
    ] {
        let inventory = oasis_inventory(root, &changed);
        assert!(inventory.negative_imports.is_empty());
        assert_eq!(inventory.references.len(), 3);
    }

    let principal = format!(
        "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'>\
         <xsl:import href='{filename}'/></xsl:stylesheet>"
    );
    let source = format!(
        "<testcase name='Import'><variation name='_91162'>\
         <description>{OASIS_LONG_IMPORT_PURPOSE}</description>\
         <data><xml>books.xml</xml><xsl>91162.xsl</xsl></data>\
         <result expected='invalid'/></variation></testcase>"
    );
    assert!(verify_oasis_negative_import_evidence(&principal, &source).is_ok());
    for (principal, source) in [
        (principal.replace(&filename, "91162A~1.XSL"), source.clone()),
        (
            principal.clone(),
            source.replace("expected='invalid'", "expected='valid'"),
        ),
        (
            principal.clone(),
            source.replace("name='_91162'", "name='_91163'"),
        ),
    ] {
        assert_eq!(
            verify_oasis_negative_import_evidence(&principal, &source)
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn reader_split_matrix_oasis_negative_import_checks_absence_not_other_io_errors() {
    assert!(
        require_oasis_negative_absence(Err(io::Error::new(
            ErrorKind::NotFound,
            "expected missing negative resource",
        )))
        .is_ok()
    );
    assert_eq!(
        require_oasis_negative_absence(Ok(PathBuf::from("unexpectedly-present.xsl")))
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    for kind in [ErrorKind::PermissionDenied, ErrorKind::InvalidData] {
        assert_eq!(
            require_oasis_negative_absence(Err(io::Error::new(kind, "not an absence")))
                .unwrap_err()
                .kind(),
            kind
        );
    }
}

#[test]
fn reader_split_matrix_oasis_case_resolution_requires_unique_case_only_matches() {
    let requested = Path::new("ConflictResolution/xslt08103.xsl");
    let actual = PathBuf::from("ConflictResolution/XSLT08103.xsl");
    assert_eq!(
        unique_case_folded_path(
            requested,
            [
                PathBuf::from("ConflictResolution/xslt08103a.xsl"),
                actual.clone(),
            ]
            .into_iter()
            .map(Ok),
        )
        .unwrap(),
        actual
    );
    let missing = unique_case_folded_path(
        requested,
        [
            PathBuf::from("ConflictResolution/xslt08104.xsl"),
            PathBuf::from("ConflictResolution/xslt08103a.xsl"),
            PathBuf::from("ConflictResolution/xslt08103.XML"),
        ]
        .into_iter()
        .map(Ok),
    )
    .unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::NotFound);
    let ambiguous = unique_case_folded_path(
        requested,
        [
            PathBuf::from("ConflictResolution/XSLT08103.xsl"),
            PathBuf::from("ConflictResolution/xslt08103.XSL"),
        ]
        .into_iter()
        .map(Ok),
    )
    .unwrap_err();
    assert_eq!(ambiguous.kind(), ErrorKind::InvalidData);
}

#[test]
fn reader_split_matrix_oasis_case_resolution_preserves_parent_components() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let exact = root.join("tests/reader/support/split_matrix.rs");
    let canonical = exact.canonicalize().unwrap();
    assert_eq!(canonical_oasis_fixture(&exact).unwrap(), canonical);
    assert_eq!(
        canonical_oasis_fixture(&root.join("tests/READER/support/../SUPPORT/SPLIT_MATRIX.RS"))
            .unwrap(),
        canonical
    );
}

#[test]
fn reader_split_matrix_oasis_catalog_includes_all_scenarios_roles_and_xml_outputs() {
    let root = Path::new("testsuite/TESTS");
    let catalog = r#"
        <test-suite>
          <test-catalog>
            <major-path>A</major-path>
            <test-case id="first" version="9.9">
              <file-path>nested</file-path>
              <scenario operation="standard">
                <input-file role="principal-data">input.xml</input-file>
                <input-file role="principal-stylesheet">main.xsl</input-file>
                <input-file role="supplemental-stylesheet">../shared.inc</input-file>
                <output-file role="principal" compare="XML">expected.out</output-file>
                <output-file role="principal" compare="HTML">not-a-reader-input.xml</output-file>
              </scenario>
              <scenario operation="execution-error">
                <input-file role="future-role">second.dat</input-file>
                <output-file role="principal" compare="manual">manual.xml</output-file>
              </scenario>
            </test-case>
          </test-catalog>
          <test-catalog>
            <major-path>B</major-path>
            <test-case id="second">
              <file-path>other</file-path>
              <scenario operation="compile-error">
                <input-file role="supplemental-data">no-extension</input-file>
                <output-file role="secondary">default-xml-comparison</output-file>
              </scenario>
            </test-case>
          </test-catalog>
        </test-suite>
    "#;
    let inventory = oasis_inventory(root, catalog);
    assert_eq!(
        (
            inventory.cases,
            inventory.scenarios,
            inventory.inputs,
            inventory.xml_outputs,
            inventory.excluded_outputs
        ),
        (2, 3, 5, 2, 2)
    );
    let paths: Vec<_> = inventory
        .references
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    assert_eq!(
        paths,
        std::vec![
            root.join("A/nested/input.xml"),
            root.join("A/nested/main.xsl"),
            root.join("A/nested/../shared.inc"),
            root.join("A/REF_OUT/nested/expected.out"),
            root.join("A/nested/second.dat"),
            root.join("B/other/no-extension"),
            root.join("B/REF_OUT/other/default-xml-comparison"),
        ]
    );
}

fn sweep_corpus(documents: Vec<(String, PathBuf)>) {
    assert!(!documents.is_empty(), "corpus contains no documents");
    let options = ReaderOptions::default();
    let mode_names: Vec<_> = modes(options).map(|(name, _)| name).collect();
    eprintln!(
        "Sweeping {} corpus documents, all byte splits, {} modes [{}], \
         compaction after every event",
        documents.len(),
        mode_names.len(),
        mode_names.join(", ")
    );
    for (index, (name, path)) in documents.into_iter().enumerate() {
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        eprintln!(
            "{index}: {name} ({} bytes; {} split/mode combinations plus {} one-byte chunk runs)",
            bytes.len(),
            (bytes.len() as u128 + 1) * mode_names.len() as u128,
            mode_names.len()
        );
        matrix(&name, &bytes, options, Expectation::Oracle);
    }
}

#[test]
#[ignore = "exhaustive quadratic W3C/OASIS XML byte-split sweep; run explicitly in default builds"]
fn reader_split_matrix_exhaustive_xmlconf() {
    let root = ensure(Suite::Xmlconf)
        .expect("W3C/OASIS XML corpus unavailable: obtain xmlconf.tar.zst with git lfs pull");
    sweep_corpus(xmlconf_documents(&root));
}

#[test]
#[ignore = "exhaustive quadratic fetched OASIS byte-split sweep; run explicitly in default builds"]
fn reader_split_matrix_exhaustive_oasis() {
    let root = ensure(Suite::Oasis).expect(
        "OASIS XSLT/XPath corpus unavailable: run crates/exemel_test_corpus/corpus/oasis/fetch.sh",
    );
    sweep_corpus(oasis_documents(&root.join("testsuite/TESTS")));
}

#[test]
#[ignore = "complete fetched OASIS catalog inventory and absence checks, without byte sweeps"]
fn reader_split_matrix_oasis_inventory_preflight() {
    let root = ensure(Suite::Oasis).expect(
        "OASIS XSLT/XPath corpus unavailable: run crates/exemel_test_corpus/corpus/oasis/fetch.sh",
    );
    assert_ne!(oasis_documents(&root.join("testsuite/TESTS")), []);
}
