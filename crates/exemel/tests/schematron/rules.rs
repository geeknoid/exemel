//! Rule selection, rule contexts, and abstract rules inlined through `<extends>`.
#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::schematron::ValidationMessage;
use std::fmt::Write as _;

use crate::schematron_collected::CollectValidation;
use crate::support::{self, SCH, compile_schema, validate, validate_with};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn first_matching_rule_wins_per_node() {
    // Two rules match <item>; only the first should apply, so the second's assert never fires.
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="item"><assert test="true()">never</assert></rule>
        <rule context="item"><assert test="false()">should not fire</assert></rule>
      </pattern>
    </schema>"#;
    let report = validate(schema, r"<doc><item/></doc>");
    assert!(
        report.is_valid(),
        "second rule should not have applied: {:?}",
        report.messages()
    );
}

#[test]
fn wildcard_rule_applies_only_to_nodes_unclaimed_by_earlier_rules() {
    // The claimed-node set is what implements Schematron's first-rule-wins semantics; replacing the
    // linear scan must not change them.
    let schema = format!(
        r#"<schema xmlns="{SCH}"><pattern>
             <rule context="item"><assert test="false()">first</assert></rule>
             <rule context="*"><assert test="false()">second</assert></rule>
           </pattern></schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<doc><item/></doc>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    let texts: Vec<&str> = report.messages().map(ValidationMessage::text).collect();
    assert_eq!(texts, ["second", "first"], "{:?}", report.messages());
}

#[test]
fn messages_are_reported_in_document_order_not_rule_order() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="item[@kind = 'a']"><assert test="@ok">a <value-of select="@n"/></assert></rule>
        <rule context="item"><assert test="@ok">any <value-of select="@n"/></assert></rule>
      </pattern>
    </schema>"#;
    let report = validate(
        schema,
        r#"<doc><item kind="b" n="1"/><item kind="a" n="2"/></doc>"#,
    );
    let texts: Vec<&str> = report.messages().map(ValidationMessage::text).collect();
    assert_eq!(texts, vec!["any 1", "a 2"]);
}

#[test]
fn attribute_contexts_of_several_patterns_each_match_their_nodes() {
    let schema = format!(
        r#"<schema xmlns="{SCH}">
          <pattern><rule context="item[@kind = 'a']"><report test="true()">kind</report></rule></pattern>
          <pattern><rule context="item[@id = 'x']"><report test="true()">id</report></rule></pattern>
          <pattern>
            <rule context="item"><report test="true()">item</report></rule>
            <rule context="other[@id = 'x']"><report test="true()">other</report></rule>
          </pattern>
        </schema>"#
    );
    let report = validate(
        &schema,
        r#"<doc><item kind="a" id="x"/><other id="x" kind="a"/><other id="y"/></doc>"#,
    );
    let texts: Vec<&str> = report.messages().map(ValidationMessage::text).collect();
    assert_eq!(texts, ["kind", "id", "item", "other"]);
}

#[test]
fn union_context_matches_each_relative_branch_globally() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="a | b"><assert test="@id">needs id</assert></rule>
      </pattern>
    </schema>"#;
    let report = validate(schema, r"<doc><a/><wrapper><b/></wrapper></doc>");
    assert_eq!(report.messages().len(), 2);
}

#[test]
fn scalar_context_expression_is_ignored() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="/doc = /doc">
          <assert test="false()">would fire if boolean contexts selected nodes</assert>
        </rule>
        <rule context="item">
          <assert test="@id">needs id</assert>
        </rule>
      </pattern>
    </schema>"#;
    let report = validate(schema, r"<doc><item/></doc>");
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "needs id");
}

#[test]
fn compound_bucket_predicates_keep_xpath_semantics_across_index_threshold() {
    for count in [7, 8, 9] {
        let mut source = String::from("<schema><pattern>");
        for index in 0..count {
            write!(source,
                "<rule context=\"item[@bucket='{index}']\"><report test='true()'>bucket {index}</report></rule>"
            ).unwrap();
        }
        source.push_str("<rule context=\"item[@bucket='a' or @flag='yes']\"><report test='true()'>compound</report></rule></pattern></schema>");
        let schema = compile_schema(source, |_| None).unwrap();
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
            "<r><item flag='yes'/><item bucket='0'/><item bucket='a'/></r>",
        ))
        .unwrap();
        let report = schema.collect_validation(&doc).unwrap();
        let texts: Vec<_> = report.messages().map(ValidationMessage::text).collect();
        assert_eq!(texts, ["compound", "bucket 0", "compound"]);
    }
}

#[test]
fn wildcard_findings_and_undefined_variables_are_valid_arbitrary_schema_outcomes() {
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<fresh xmlns='urn:never-mentioned'/>",
    ))
    .unwrap();
    let wildcard = compile_schema("<schema><pattern><rule context='*'><assert test='false()'>wildcard</assert></rule></pattern></schema>", |_| None).unwrap();
    assert_eq!(
        wildcard.collect_validation(&doc).unwrap().messages().len(),
        1
    );
    let undefined = compile_schema("<schema><pattern><rule context='*'><assert test='$undefined'>variable</assert></rule></pattern></schema>", |_| None).unwrap();
    undefined.collect_validation(&doc).unwrap_err();
}

#[test]
fn abstract_rule_is_inlined_via_extends() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule abstract="true" id="common">
          <assert test="@id">needs id</assert>
        </rule>
        <rule context="line">
          <extends rule="common"/>
          <assert test="@qty">needs qty</assert>
        </rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let bad = validate_with(&sch, r"<doc><line/></doc>");
    assert!(!bad.is_valid());
    // Both the inlined @id assert and the direct @qty assert fire.
    assert_eq!(bad.messages().len(), 2);
    let ok = validate_with(&sch, r#"<doc><line id="1" qty="2"/></doc>"#);
    assert!(ok.is_valid());
}

#[test]
fn extends_inlines_abstract_rule_let_bindings() {
    // An abstract rule's <let> must be inlined along with its assertions when a concrete rule
    // <extends> it, so the variable is bound when the inherited assertion is evaluated.
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule abstract="true" id="common">
          <let name="needed" value="'yes'"/>
          <assert test="@flag = $needed">flag must equal the needed value</assert>
        </rule>
        <rule context="line">
          <extends rule="common"/>
        </rule>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let ok = validate_with(&sch, r#"<doc><line flag="yes"/></doc>"#);
    assert!(ok.is_valid(), "{:?}", ok.messages());
    let bad = validate_with(&sch, r#"<doc><line flag="no"/></doc>"#);
    assert!(!bad.is_valid());
}

#[test]
fn legal_repeated_abstract_rules_preserve_finding_order() {
    let schema = compile_schema("<schema><pattern><rule abstract='true' id='a'><assert test='false()'>one</assert><report test='true()'>two</report></rule><rule context='item'><extends rule='a'/><extends rule='a'/></rule></pattern></schema>", |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap();
    let report = schema.collect_validation(&doc).unwrap();
    assert_eq!(
        report
            .messages()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        ["one", "two", "one", "two"]
    );
}
