//! Operational errors raised while validating: dynamic `XPath` errors and failed auxiliary
//! documents.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::schematron_collected::CollectValidation;
use crate::support;
use exemel::Error;
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::ValidationOptions;
use exemel::stream::adapters::StringEventReader;

#[track_caller]
fn assert_operational_error(error: &Error, detail: &str) {
    assert!(error.to_string().contains(detail), "{error:?}");
}

#[test]
fn missing_and_malformed_auxiliary_documents_fail_validation() {
    for (expression, source) in [
        ("document('aux.xml')/aux/item", "<doc/>"),
        ("@documents", "<doc/>"),
    ] {
        let schema = if expression == "@documents" {
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
              <pattern documents="'aux.xml'">
                <rule context="aux"><assert test="true()">ok</assert></rule>
              </pattern>
            </schema>"#
                .to_string()
        } else {
            format!(
                r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
                  <pattern><rule context="doc">
                    <assert test="count({expression}) = 1">needs auxiliary data</assert>
                  </rule></pattern>
                </schema>"#
            )
        };
        let sch = support::compile_schema(&schema, |_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap();
        assert_operational_error(
            &sch.collect_validation(&doc).unwrap_err(),
            "cannot resolve auxiliary document 'aux.xml'",
        );
        assert_operational_error(
            &sch.collect_validation_with_options(&doc, &ValidationOptions::new())
                .unwrap_err(),
            "cannot resolve auxiliary document 'aux.xml'",
        );
        assert_eq!(
            support::validate_documents(&sch, &doc, None, |_| Some("<aux>".to_string()))
                .unwrap_err(),
            ReadOnlyDocument::parse(StringEventReader::from_str("<aux>")).unwrap_err(),
        );
    }
}

#[test]
fn dynamic_xpath_errors_in_all_validation_paths_are_operational_errors() {
    let cases = [
        (
            "<let name='v' value='$missing'/>",
            "<rule context='doc'><assert test='true()'>ok</assert></rule>",
            "<let> @value",
        ),
        (
            "",
            "<rule context='/doc[$missing]'><assert test='true()'>ok</assert></rule>",
            "rule @context",
        ),
        (
            "",
            "<rule context='doc'><let name='v' value='$missing'/><assert test='true()'>ok</assert></rule>",
            "<let> @value",
        ),
        (
            "",
            "<rule context='doc'><assert test='$missing'>ok</assert></rule>",
            "assertion/report @test",
        ),
        (
            "",
            "<rule context='doc'><report test='$missing'>ok</report></rule>",
            "assertion/report @test",
        ),
        (
            "",
            "<rule context='doc'><assert test='false()'>Got <value-of select='$missing'/></assert></rule>",
            "message <value-of>",
        ),
        (
            "",
            "<rule context='doc'><assert test='false()'>Got <name path='$missing'/></assert></rule>",
            "message <name path>",
        ),
        (
            "",
            "<rule context='doc'><assert test='false()' diagnostics='diag' properties='prop'>bad</assert></rule>",
            "message <value-of>",
        ),
    ];
    for (global_let, rule, expected) in cases {
        let extras = if rule.contains("diagnostics='diag'") {
            "<diagnostics><diagnostic id='diag'><value-of select='$missing'/></diagnostic></diagnostics><properties><property id='prop'>ok</property></properties>"
        } else {
            ""
        };
        let schema = format!(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>{global_let}<pattern>{rule}</pattern>{extras}</schema>"
        );
        let sch = support::compile_schema(schema, |_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
        let error = sch.collect_validation(&doc).unwrap_err();
        assert_operational_error(&error, expected);
        assert!(error.to_string().contains("missing"), "{error:?}");
    }

    for let_scope in ["phase", "pattern"] {
        let schema = if let_scope == "phase" {
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="p">
              <phase id="p"><active pattern="p"/><let name="v" value="$missing"/></phase>
              <pattern id="p"><rule context="doc"><assert test="true()">ok</assert></rule></pattern>
            </schema>"#
        } else {
            r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
              <pattern><let name="v" value="$missing"/>
                <rule context="doc"><assert test="true()">ok</assert></rule>
              </pattern>
            </schema>"#
        };
        let sch = support::compile_schema(schema, |_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
        assert_operational_error(&sch.collect_validation(&doc).unwrap_err(), "<let> @value");
    }
}

#[test]
fn property_and_documents_xpath_errors_are_operational_errors() {
    let property_schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern><rule context="doc">
        <assert test="false()" properties="prop">bad</assert>
      </rule></pattern>
      <properties><property id="prop"><value-of select="$missing"/></property></properties>
    </schema>"#;
    let sch = support::compile_schema(property_schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    assert_operational_error(
        &sch.collect_validation(&doc).unwrap_err(),
        "message <value-of>",
    );

    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern documents="$missing"><rule context="external"><assert test="true()">ok</assert></rule></pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap();
    assert_operational_error(
        &sch.collect_validation(&doc).unwrap_err(),
        "pattern @documents",
    );
    assert_operational_error(
        &sch.collect_validation_with_options(&doc, &ValidationOptions::new().with_phase("#ALL"))
            .unwrap_err(),
        "pattern @documents",
    );
}

#[test]
fn invalid_xpath_setup_is_not_a_fabricated_complete_report() {
    let schema = support::compile_schema(
        r#"<schema><let name="bad" value="$missing"/><pattern><rule context="doc">
            <assert test="true()">ok</assert></rule></pattern></schema>"#,
        |_| None,
    )
    .unwrap();
    assert!(
        schema
            .validate(&ReadOnlyDocument::parse(StringEventReader::from_str("<doc/>")).unwrap())
            .next()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("<let>")
    );
}
