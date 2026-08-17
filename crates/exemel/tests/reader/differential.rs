//! Differential tests for the streaming reader against an independent XML parser (`quick-xml`).
//! Two complementary strategies:
//!
//! * a **generator-based** property that synthesises always-well-formed XML from arbitrary bytes,
//!   so both parsers must accept it and agree on the element-tree skeleton (catches structural
//!   mis-parses without depending on the two engines' differing strictness); and
//! * a **corpus-driven** check over the committed seed files under `tests/reader/data/corpus/`, which asserts
//!   the weaker "agree when both accept" invariant on hand-written valid and malformed samples.
#![expect(clippy::unwrap_used, reason = "differential-test harness")]

use crate::support::events::exemel;
use bolero::check;
use core::str;
use exemel::model::{EventKind as XmlEvent, QName};
use exemel::stream::adapters::StringEventReader;
use std::fs;

#[path = "../support/well_formed.rs"]
mod well_formed;
use exemel::model::XmlName;
use well_formed::build_well_formed;

/// One element-boundary token of a parse: the open/close flag, the lexical element name, and (for
/// an open tag) the sorted set of non-namespace attribute names.
type Skeleton = Vec<(bool, String, Vec<String>)>;

/// The element skeleton exemel produces, or `None` if exemel reports any error. Namespace
/// declarations are excluded from the attribute set (exemel surfaces them separately).
fn exemel_skeleton(xml: &str) -> Option<Skeleton> {
    let mut r = StringEventReader::from_str(xml);
    let mut out = Skeleton::new();
    while let Some(ev) = r.next_event() {
        let event = ev.ok()?;
        let display = |name: XmlName<'_>| {
            QName {
                prefix: name.prefix,
                local: name.local,
            }
            .to_string()
        };
        match event.kind() {
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                let mut attrs: Vec<String> = attributes.iter().map(|a| display(a.name)).collect();
                attrs.sort();
                out.push((true, display(name), attrs));
            }
            XmlEvent::EndElement { name, .. } => {
                out.push((false, display(name), Vec::new()));
            }
            _ => {}
        }
    }
    Some(out)
}

/// The element skeleton quick-xml produces, or `None` if quick-xml reports any error. An
/// empty-element tag `<a/>` is expanded to an open then a close, matching exemel's synthesised end
/// event; `xmlns` declarations are dropped from the attribute set to match exemel.
fn quick_xml_skeleton(xml: &str) -> Option<Skeleton> {
    use quick_xml::events::{BytesStart, Event};
    use quick_xml::reader::Reader as QReader;

    let attrs_of = |e: &BytesStart<'_>| -> Option<Vec<String>> {
        let mut names = Vec::new();
        for a in e.attributes() {
            let a = a.ok()?;
            let key = a.key.as_ref();
            if key == "xmlns" || key.starts_with("xmlns:") {
                continue;
            }
            names.push(key.to_owned());
        }
        names.sort();
        Some(names)
    };
    let mut qr = QReader::from_str(xml);
    let mut out = Skeleton::new();
    loop {
        match qr.read_event() {
            Ok(Event::Start(e)) => out.push((true, e.name().as_ref().to_owned(), attrs_of(&e)?)),
            Ok(Event::End(e)) => out.push((false, e.name().as_ref().to_owned(), Vec::new())),
            Ok(Event::Empty(e)) => {
                let n = e.name().as_ref().to_owned();
                out.push((true, n.clone(), attrs_of(&e)?));
                out.push((false, n, Vec::new()));
            }
            Ok(Event::Eof) => return Some(out),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
}

/// Generated well-formed XML must parse successfully in both engines and yield the identical
/// element-tree skeleton — comments and processing instructions are structure-neutral in both.
#[test]
fn well_formed_xml_parses_identically_in_both_engines() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let xml = build_well_formed(data);
        let ours = exemel_skeleton(&xml).expect("exemel rejected generated well-formed XML");
        let theirs =
            quick_xml_skeleton(&xml).expect("quick-xml rejected generated well-formed XML");
        assert_eq!(ours, theirs, "skeleton mismatch for:\n{xml}");
    });
}

/// Over arbitrary (typically malformed) UTF-8, whenever *both* engines accept the input to EOF they
/// must agree on the element skeleton; a rejection by either side is a permitted strictness
/// divergence and is skipped.
#[test]
fn arbitrary_input_agrees_when_both_accept() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let Ok(xml) = str::from_utf8(data) else {
            return;
        };
        if let (Some(ours), Some(theirs)) = (exemel_skeleton(xml), quick_xml_skeleton(xml)) {
            assert_eq!(
                ours, theirs,
                "skeleton mismatch for accepted input:\n{xml:?}"
            );
        }
    });
}

/// Every committed seed document: when both engines accept it, their skeletons agree.
#[test]
fn seed_corpus_agrees_when_both_accept() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/reader/data/corpus");
    let mut checked = 0usize;
    for entry in fs::read_dir(dir).expect("corpus dir") {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("xml") {
            continue;
        }
        let xml = fs::read_to_string(&path).unwrap();
        checked += 1;
        if let (Some(ours), Some(theirs)) = (exemel_skeleton(&xml), quick_xml_skeleton(&xml)) {
            assert_eq!(ours, theirs, "skeleton mismatch in {}", path.display());
        }
    }
    assert!(checked > 0, "no corpus files were found");
}

#[test]
fn exemel_rejects_what_quick_xml_tolerates() {
    // Documents exemel correctly rejects. quick-xml accepted every one of them when this list was
    // written, so quick-xml cannot serve as a strictness oracle for these categories; that is
    // quick-xml's behavior, not exemel's, and is not asserted here.
    for xml in [
        "<p:a/>",
        r#"<a xmlns:xml="urn:wrong"/>"#,
        "<a>&#xD800;</a>",
        "<a><!-- a--b --></a>",
    ] {
        assert!(exemel(xml).is_err(), "exemel should reject {xml:?}");
    }
}
