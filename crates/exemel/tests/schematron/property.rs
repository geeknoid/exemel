//! Property tests for Schematron.
//!
//! Non-panic is the weakest thing a generated document can establish, so the validation
//! properties here also assert what the report *says*: the fixed schema below is simple enough
//! that the set of assertions it must fire can be recomputed independently by walking the DOM,
//! which turns the generator into a real oracle rather than a crash detector.
#![expect(
    clippy::unwrap_used,
    clippy::doc_markdown,
    reason = "property-test harness"
)]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::schematron_collected::ordered_messages;
use bolero::check;
use core::fmt::Write as _;
use exemel::dom::NodeRef;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::model::NodeKind;
use exemel::schematron::MessageKind;
#[cfg(feature = "std")]
use exemel::schematron::Schematron;
#[cfg(feature = "std")]
use exemel::schematron::SchematronForStreaming;
#[cfg(feature = "std")]
use exemel::schematron::ValidationMessage;
#[cfg(feature = "std")]
use exemel::schematron::ValidationReport;
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "std")]
use std::io;

/// The fixed schema the report properties are stated against: one rule, matching every element,
/// carrying one `assert` and one `report` whose truth is trivially recomputable from the DOM.
const PROBE_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
           <pattern><rule context="*"><assert test="@x">needs x</assert>
           <report test="count(*) > 3">too many children</report></rule></pattern></schema>"#;

/// What `PROBE_SCHEMA` must report, computed by walking the document rather than by evaluating
/// XPath: the number of elements with no no-namespace `x` attribute, and the number with more
/// than three element children.
///
/// `@x` rather than `@id` on purpose: the document generator emits `x` on some elements and not
/// others, so both outcomes of the `assert` are exercised. An attribute it never emits would let
/// an "every assert fires" mutation through.
fn expected_counts(doc: &Document) -> (usize, usize) {
    let mut missing_x = 0;
    let mut crowded = 0;
    for node in doc
        .resolve(doc.root_handle())
        .unwrap()
        .descendants_and_self()
        .map(NodeRef::handle)
    {
        if doc.kind(node) != NodeKind::Element {
            continue;
        }
        if doc
            .resolve(node)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("x")
            .as_deref()
            .is_none()
        {
            missing_x += 1;
        }
        let element_children = doc
            .cursor_children(node)
            .filter(|c| doc.kind(*c) == NodeKind::Element)
            .count();
        if element_children > 3 {
            crowded += 1;
        }
    }
    (missing_x, crowded)
}

#[test]
fn compile_never_panics() {
    check!().with_type::<String>().for_each(|s: &String| {
        let _ = support::compile_schema(s, |_| None);
    });
}

/// Arbitrary compiled schemas may match wildcard contexts or fail during evaluation.
#[test]
fn arbitrary_schemas_validate_a_namespaced_element_without_panicking() {
    const INSTANCE: &str = r#"<q37f1b9e xmlns="urn:exemel:property-test:e1f0a2c4-unmatchable"/>"#;
    check!().with_type::<String>().for_each(|s: &String| {
        let Ok(schema) = support::compile_schema(s, |_| None) else {
            return;
        };
        // Parsed inside the closure: `Document` is not `RefUnwindSafe`, and bolero requires the
        // body to be, so it cannot be hoisted out.
        let doc = Document::parse(StringEventReader::from_str(INSTANCE)).unwrap();
        let _ = schema.collect_validation(&doc);
    });
}

#[test]
fn validate_never_panics() {
    let schema = support::compile_schema(PROBE_SCHEMA, |_| None).unwrap();
    check!().with_type::<String>().for_each(|s: &String| {
        if let Ok(doc) = Document::parse(StringEventReader::from_str(s)) {
            let _ = schema.collect_validation(&doc);
        }
    });
}

/// Both the schema and its input can be untrusted; a generated pair exercises compilation and
/// validation together rather than validating only the fixed probe schema.
#[test]
fn arbitrary_schema_and_document_pairs_do_not_panic() {
    let schema = support::compile_schema(PROBE_SCHEMA, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert_eq!(schema.collect_validation(&doc).unwrap().messages().len(), 1);
    check!()
        .with_type::<(String, String)>()
        .for_each(|(schema, instance): &(String, String)| {
            if let Ok(compiled) = support::compile_schema(schema, |_| None)
                && let Ok(doc) = Document::parse(StringEventReader::from_str(instance))
            {
                let _ = compiled.collect_validation(&doc);
            }
        });
}

/// The report `PROBE_SCHEMA` produces matches, exactly, what a direct walk of the document says
/// it should.
///
/// Driven by the document generator rather than by arbitrary `String`s: an arbitrary string is
/// almost never well-formed XML, so the previous test spends nearly all its budget on inputs
/// `exemel::dom::ReadOnlyDocument::parse` rejects and validates almost nothing. Counting rather than merely
/// checking non-emptiness is what makes this sensitive to rule shadowing, to a context pattern
/// that misses the root element, and to an off-by-one in the `count(*) > 3` boundary.
#[test]
fn report_matches_a_direct_walk_of_the_document() {
    let schema = support::compile_schema(PROBE_SCHEMA, |_| None).unwrap();
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let xml = exemel_test_corpus::generate::xml_document(seed);
        let doc =
            Document::parse(StringEventReader::from_str(&xml)).expect("generated XML must parse");
        let (missing_x, crowded) = expected_counts(&doc);
        let report = schema.collect_validation(&doc).unwrap();
        let asserts = report
            .messages()
            .filter(|m| m.kind() == MessageKind::Assert)
            .count();
        let reports = report
            .messages()
            .filter(|m| m.kind() == MessageKind::Report)
            .count();
        assert_eq!(
            (asserts, reports),
            (missing_x, crowded),
            "report disagrees with a direct walk\n--- xml ---\n{xml}\n--- messages ---\n{:?}",
            report.messages()
        );
        assert_eq!(
            report.is_valid(),
            missing_x == 0,
            "is_valid disagrees with the assert count for\n{xml}"
        );
    });
}

#[test]
fn generated_patterns_rules_and_tests_match_independent_findings_in_each_mode() {
    use exemel::stream::adapters::StringEventReader;

    check!().with_type::<(u8, u8, Vec<u8>)>().for_each(|(rules, patterns, records): &(u8, u8, Vec<u8>)| {
        let paths = rules & 1 == 1;
        let rules = usize::from(rules % 4) + 1;
        let patterns = usize::from(patterns % 3) + 1;
        let mut schema = String::from(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'><ns prefix='p' uri='urn:items'/>"
        );
        for pattern in 0..patterns {
            write!(schema, "<pattern id='p{pattern}'>").unwrap();
            for rule in 0..rules {
                let context = if paths {
                    format!("p:parent/p:i{rule}")
                } else {
                    format!("p:i{rule} | p:absent{rule}")
                };
                write!(schema, "<rule context='{context}'><assert id='a{pattern}-{rule}' test=\"@p:x and not(@y = 'skip')\">missing <name/></assert><report id='r{pattern}-{rule}' test=\"@y = 'skip' or (not(@p:x) and @y)\">skipped <name/></report></rule>").unwrap();
            }
            schema.push_str("</pattern>");
        }
        schema.push_str("</schema>");
        let mut xml = String::from("<p:r xmlns:p='urn:items'><p:parent>");
        let mut expected = Vec::new();
        for record in records.iter().take(32) {
            let rule = usize::from(record >> 2) % (rules + 1);
            let x = record & 1 == 1;
            let y = record & 2 == 2;
            write!(xml, "<p:i{rule}").unwrap();
            if x {
                xml.push_str(" p:x='yes'");
            }
            if y {
                xml.push_str(" y='skip'");
            }
            xml.push_str("/>");
            if rule < rules {
                for pattern in 0..patterns {
                    if !x || y {
                        expected.push((format!("a{pattern}-{rule}"), false, format!("missing p:i{rule}")));
                    }
                    if y {
                        expected.push((format!("r{pattern}-{rule}"), true, format!("skipped p:i{rule}")));
                    }
                }
            }
        }
        xml.push_str("</p:parent></p:r>");
        expected.sort_unstable();
        let dom = support::compile_schema(&schema, |_| None).unwrap();
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let report = dom.collect_validation(&document).unwrap();
        let mut actual: Vec<_> = report.messages().map(|message| (
            message.id().unwrap().to_owned(),
            message.kind() == MessageKind::Report,
            message.text().to_owned(),
        )).collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "{schema}\n{xml}");
        assert_eq!(report.is_valid(), expected.iter().all(|(_, report, _)| *report));
        let expected = ordered_messages(report.messages().cloned());
        let streaming = support::compile_streaming_schema(&schema, |_| None).unwrap();
        let mut reader = StringEventReader::from_str(&xml);
        let mut session = streaming.validate_events();
        let mut messages = Vec::new();
        while let Some(event) = reader.next_event() {
            messages.extend(session.push(&event.unwrap()).unwrap().collect::<exemel::Result<Vec<_>>>().unwrap());
        }
        session.finish().unwrap();
        // Streaming emits input order; DOM validation emits pattern/rule order.
        assert_eq!(ordered_messages(messages.into_iter()), expected, "{schema}\n{xml}");
        #[cfg(feature = "std")]
        {
            let mut session = streaming.collected_bytes();
            for chunk in xml.as_bytes().chunks(1) {
                session.push(chunk).unwrap();
            }
            assert_eq!(ordered_messages(session.finish().unwrap().messages().cloned()), expected, "{schema}\n{xml}");
        }
    });
}

/// A probe schema within the streaming subset. It reports every generated element, so each
/// report carries the location of every element.
#[cfg(feature = "std")]
const STREAMING_PROBE_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
           <ns prefix="ns" uri="urn:x"/><ns prefix="p" uri="urn:p"/>
           <pattern><rule context="root | a | ns:a | p:a | b | c | item">
           <assert test="@x">needs x</assert>
           <report test="true()">element</report></rule></pattern></schema>"#;

/// DOM validation, whole-input streaming, and one-byte streaming chunks produce the same report.
#[cfg(feature = "std")]
fn assert_streaming_matches_dom(
    dom: &Schematron,
    streaming: &SchematronForStreaming,
    xml: &str,
) -> Option<ValidationReport> {
    let doc = Document::parse(StringEventReader::from_str(xml)).ok()?;
    let expected = dom.collect_validation(&doc).unwrap();
    let mut reader = IoEventReader::from_reader(io::Cursor::new(xml.as_bytes()));
    let actual = streaming.collect_reader(&mut reader).unwrap();
    assert_eq!(
        actual, expected,
        "whole-input streaming differs from DOM for\n{xml}"
    );
    let mut session = streaming.collected_bytes();
    for chunk in xml.as_bytes().chunks(1) {
        session.push(chunk).unwrap();
    }
    assert_eq!(
        session.finish().unwrap(),
        expected,
        "one-byte streaming differs from DOM for\n{xml}"
    );
    Some(expected)
}

/// Generated documents give the same report in DOM and streaming validation.
///
/// The generator binds each local name to one namespace, so the test renames `ns:d` and `p:e` to
/// `ns:a` and `p:a`. Siblings then share a local name across namespaces, and a sibling counter
/// keyed by local name alone changes the streaming locations.
#[cfg(feature = "std")]
#[test]
fn streaming_report_matches_dom_on_generated_documents() {
    let dom = support::compile_schema(STREAMING_PROBE_SCHEMA, |_| None).unwrap();
    let streaming = support::compile_streaming_schema(STREAMING_PROBE_SCHEMA, |_| None).unwrap();
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let xml = exemel_test_corpus::generate::xml_document(seed)
            .replace("ns:d", "ns:a")
            .replace("p:e", "p:a");
        assert_streaming_matches_dom(&dom, &streaming, &xml);
    });
}

#[cfg(feature = "std")]
#[test]
fn streaming_sibling_positions_count_expanded_names() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
           <ns prefix="a" uri="urn:a"/>
           <pattern><rule context="x | a:x"><report test="true()">hit</report></rule></pattern>
           </schema>"#;
    let dom = support::compile_schema(schema, |_| None).unwrap();
    let streaming = support::compile_streaming_schema(schema, |_| None).unwrap();
    let report =
        assert_streaming_matches_dom(&dom, &streaming, "<r xmlns:a='urn:a'><x/><a:x/><x/></r>")
            .unwrap();
    let locations = report
        .messages()
        .map(ValidationMessage::location)
        .collect::<Vec<_>>();
    assert_eq!(locations.len(), 3, "{locations:?}");
    assert!(
        locations[1].ends_with("[namespace-uri()='urn:a'][1]"),
        "{locations:?}"
    );
    assert!(
        locations[2].ends_with("[namespace-uri()=''][2]"),
        "{locations:?}"
    );
}

use crate::support;

#[cfg(feature = "std")]
use crate::schematron_collected::CollectStreamingValidation;
use crate::schematron_collected::CollectValidation;
