#![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]
//! Tests for SVRL output and for the `@queryBinding` declaration that decides whether a schema's
//! expressions may be evaluated at all.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::ReadOnlyDocument as Document;
use exemel::schematron::ValidationReport;
use exemel::xpath::{Context, Value, XPath};

use crate::support::SVRL_NS;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

fn report(schema: &str, xml: &str) -> ValidationReport {
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    sch.collect_validation(&doc).unwrap()
}

/// Evaluate an `XPath` expression against a parsed SVRL document, with `svrl` and `xml` bound.
fn svrl_eval(svrl: &str, expr: &str) -> (Document, Value) {
    let doc = Document::parse(StringEventReader::from_str(svrl))
        .unwrap_or_else(|e| panic!("SVRL is not well-formed: {e}\n{svrl}"));
    let ctx = Context::new()
        .with_namespace("svrl", SVRL_NS)
        .with_namespace("xml", XML_NS);
    let value = XPath::compile(expr)
        .unwrap()
        .evaluate_with(
            NavigatorExt::node(&doc, doc.root_handle().as_node()).expect("retained source node"),
            &ctx,
        )
        .unwrap();
    (doc, value)
}

fn svrl_string(svrl: &str, expr: &str) -> String {
    let (doc, value) = svrl_eval(svrl, expr);
    value.to_string_value(&doc)
}

fn svrl_count(svrl: &str, expr: &str) -> f64 {
    let (doc, value) = svrl_eval(svrl, expr);
    value.to_number(&doc)
}

const SVRL_SCHEMA: &str = r#"<?xml version="1.0"?>
<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern>
    <rule context="line">
      <assert test="@qty" id="line-qty" role="error" diagnostics="d1" properties="p1">A line needs a qty.</assert>
      <report test="@qty = 0">Zero quantity.</report>
    </rule>
  </pattern>
  <diagnostics>
    <diagnostic id="d1" xml:lang="de">Menge fehlt.</diagnostic>
  </diagnostics>
  <properties xmlns="http://purl.oclc.org/dsdl/schematron">
    <property id="p1">severity</property>
  </properties>
</schema>"#;

#[test]
fn output_carries_the_assertion_identity_text_diagnostics_and_properties() {
    let svrl = report(SVRL_SCHEMA, "<order><line/></order>")
        .to_svrl()
        .unwrap();

    assert_eq!(svrl_string(&svrl, "name(/*)"), "svrl:schematron-output");
    assert_eq!(svrl_string(&svrl, "namespace-uri(/*)"), SVRL_NS);
    assert_eq!(svrl_count(&svrl, "count(//svrl:failed-assert)"), 1.0);
    assert_eq!(svrl_string(&svrl, "//svrl:failed-assert/@test"), "@qty");
    assert_eq!(svrl_string(&svrl, "//svrl:failed-assert/@id"), "line-qty");
    assert_eq!(svrl_string(&svrl, "//svrl:failed-assert/@role"), "error");
    assert_eq!(
        svrl_string(&svrl, "//svrl:failed-assert/svrl:text"),
        "A line needs a qty."
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:diagnostic-reference/@diagnostic"),
        "d1"
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:diagnostic-reference/svrl:text/@xml:lang"),
        "de"
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:property-reference/@property"),
        "p1"
    );
}

#[test]
fn triggered_report_is_a_successful_report_not_a_failed_assert() {
    let svrl = report(SVRL_SCHEMA, r#"<order><line qty="0"/></order>"#)
        .to_svrl()
        .unwrap();

    assert_eq!(svrl_count(&svrl, "count(//svrl:failed-assert)"), 0.0);
    assert_eq!(
        svrl_string(&svrl, "//svrl:successful-report/svrl:text"),
        "Zero quantity."
    );
}

#[test]
fn clean_document_produces_an_empty_svrl_output_element() {
    let svrl = report(SVRL_SCHEMA, r#"<order><line qty="2"/></order>"#)
        .to_svrl()
        .unwrap();

    assert_eq!(svrl_count(&svrl, "count(/*/*)"), 0.0);
}

/// `@location` is the only part of a message that identifies *which* node fired it, so it has to
/// select that node and no other. The check is not a string comparison: the location is evaluated
/// back against the source document and the selected node compared with the intended one.
#[test]
fn location_of_each_message_selects_exactly_the_node_that_fired_it() {
    let source = r#"<order><line qty="1"/><line/><line/></order>"#;
    let svrl = report(SVRL_SCHEMA, source).to_svrl().unwrap();
    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();

    let (svrl_doc, value) = svrl_eval(&svrl, "//svrl:failed-assert/@location");
    let Value::Nodes(nodes) = value else {
        panic!("expected a node-set, got {value:?}")
    };
    let locations: Vec<String> = nodes
        .iter()
        .map(|n| svrl_doc.string_value(*n).into_owned())
        .collect();
    assert_eq!(locations.len(), 2, "two lines lack @qty");

    // The second and third <line> are the ones without @qty.
    let lines: Vec<_> = doc
        .cursor_descendants(doc.root_handle().as_node())
        .filter(|n| doc.local_name(*n) == Some("line"))
        .collect();
    for (location, expected) in locations.iter().zip([lines[1], lines[2]]) {
        let selected = XPath::compile(location)
            .unwrap()
            .evaluate(
                NavigatorExt::node(&doc, doc.root_handle().as_node())
                    .expect("retained source node"),
            )
            .unwrap();
        let Value::Nodes(selected) = selected else {
            panic!("{location} did not select nodes: {selected:?}")
        };
        assert_eq!(
            selected.len(),
            1,
            "{location} selected {} nodes",
            selected.len()
        );
        assert_eq!(selected[0], expected, "{location} selected the wrong node");
    }
}

/// A location must be usable by a consumer that knows none of the source document's prefixes, so
/// it is written with `local-name()`/`namespace-uri()` rather than the document's own prefixes.
#[test]
fn location_uses_no_namespace_prefix_from_the_source_document() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <ns prefix="o" uri="urn:orders"/>
      <pattern><rule context="o:line"><assert test="@qty">qty</assert></rule></pattern>
    </schema>"#;
    let svrl = report(
        schema,
        r#"<abc:order xmlns:abc="urn:orders"><abc:line/></abc:order>"#,
    )
    .to_svrl()
    .unwrap();

    let location = svrl_string(&svrl, "//svrl:failed-assert/@location");
    assert!(
        !location.contains("abc:"),
        "location leaks a source prefix: {location}"
    );
    assert!(location.contains("local-name()='line'"), "{location}");
    assert!(
        location.contains("namespace-uri()='urn:orders'"),
        "{location}"
    );
}

/// An assertion can fire on an attribute or a text node, not only an element; the location has to
/// name the axis it was selected on rather than silently reporting the parent element.
#[test]
fn locations_name_attribute_and_text_context_nodes_on_their_own_axes() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="line/@qty"><assert test="number(.) &gt; 0">positive</assert></rule>
        <rule context="note/text()"><assert test="string-length(.) &gt; 3">long</assert></rule>
      </pattern>
    </schema>"#;
    let svrl = report(schema, r#"<order><line qty="0"/><note>hi</note></order>"#)
        .to_svrl()
        .unwrap();

    let locations = svrl_string(&svrl, "//svrl:failed-assert[1]/@location");
    assert!(
        locations.ends_with("/@*[local-name()='qty'][namespace-uri()='']"),
        "{locations}"
    );
    let text = svrl_string(&svrl, "//svrl:failed-assert[2]/@location");
    assert!(text.ends_with("/text()[1]"), "{text}");
}

/// Message text and test expressions are arbitrary strings; they must be escaped, not pasted, or a
/// schema could inject markup into the report.
#[test]
fn markup_in_a_message_or_test_is_escaped_rather_than_injected() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="a">
        <assert test="@x &lt; 'y' and @z">&lt;/svrl:text&gt;&lt;svrl:failed-assert/&gt; &amp; more</assert>
      </rule></pattern>
    </schema>"#;
    let svrl = report(schema, "<a/>").to_svrl().unwrap();

    // Exactly one failed-assert: the injected markup did not become an element.
    assert_eq!(svrl_count(&svrl, "count(//svrl:failed-assert)"), 1.0);
    assert_eq!(
        svrl_string(&svrl, "//svrl:failed-assert/svrl:text"),
        "</svrl:text><svrl:failed-assert/> & more"
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:failed-assert/@test"),
        "@x < 'y' and @z"
    );
}

/// XML 1.1 input can carry control characters that XML 1.0 output cannot hold.
#[test]
fn control_characters_from_xml11_input_produce_xml11_svrl_with_references() {
    let schema = r#"<?xml version="1.1"?>
<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern><rule context="r">
    <report test="'&#x1;&#x85;&#x9F;&#x2028;' != ''"><value-of select="@a"/></report>
  </rule></pattern>
</schema>"#;
    let svrl = report(schema, r#"<?xml version="1.1"?><r a="&#x1;é&#x9F;"/>"#)
        .to_svrl()
        .unwrap();

    assert!(
        svrl.starts_with(r#"<?xml version="1.1"?><svrl:schematron-output"#),
        "{svrl}"
    );
    assert!(
        !svrl.contains(['\u{1}', '\u{85}', '\u{9f}', '\u{2028}']),
        "control characters must be references: {svrl:?}"
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:successful-report/svrl:text"),
        "\u{1}é\u{9f}"
    );
    assert_eq!(
        svrl_string(&svrl, "//svrl:successful-report/@test"),
        "'\u{1}\u{85}\u{9f}\u{2028}' != ''"
    );

    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern><rule context="r"><report test="true()"><value-of select="@a"/></report></rule></pattern>
</schema>"#;
    let plain = report(schema, r#"<r a="é&#x9F;"/>"#).to_svrl().unwrap();
    assert!(plain.starts_with("<svrl:schematron-output"), "{plain}");
    assert_eq!(
        svrl_string(&plain, "//svrl:successful-report/svrl:text"),
        "é\u{9f}"
    );
}

use crate::support;

use crate::schematron_collected::CollectValidation;
