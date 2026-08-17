//! `<let>` variables: values, element content, and schema, phase, pattern, and rule scopes.
#![expect(clippy::unwrap_used, clippy::doc_markdown, reason = "test code")]

use exemel::schematron::MessageKind;

use crate::schematron_collected::CollectValidation;
use crate::support::{self, SCH, validate};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn let_variable_is_usable_in_tests() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="min" value="2"/>
      <pattern>
        <rule context="order">
          <assert test="count(line) &gt;= $min">too few lines</assert>
        </rule>
      </pattern>
    </schema>"#;
    assert!(validate(schema, r"<order><line/><line/></order>").is_valid());
    assert!(!validate(schema, r"<order><line/></order>").is_valid());
}

#[test]
fn element_content_let_fragments_ignore_non_content_nodes() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="frag"><!--ignored--><?ignored data?><expected xmlns="">ok</expected></let>
      <pattern>
        <rule context="doc">
          <assert test="$frag/expected = @value">fragment did not carry expected content</assert>
        </rule>
      </pattern>
    </schema>"#;
    assert!(validate(schema, r#"<doc value="ok"/>"#).is_valid());
    let bad = validate(schema, r#"<doc value="no"/>"#);
    assert_eq!(
        bad.messages().next().unwrap().text(),
        "fragment did not carry expected content"
    );
}

#[test]
fn element_content_let_is_a_navigable_node_set() {
    // ISO §5.4.5 clause 2: a <let> with element content is a result-tree-fragment node-set,
    // navigable ($x/p) and coercible to its string value.
    let schema = r#"<sch:schema xmlns:sch="http://purl.oclc.org/dsdl/schematron">
        <sch:let name="frag"><p xmlns="">hello world</p></sch:let>
        <sch:pattern><sch:rule context="/">
          <sch:report test="count($frag/p) = 1 and contains($frag, 'world')"/>
        </sch:rule></sch:pattern></sch:schema>"#;
    let report = validate(schema, "<doc/>");
    assert_eq!(report.messages().len(), 1, "the report should fire");
    assert_eq!(
        report.messages().next().unwrap().kind(),
        MessageKind::Report
    );
}

#[test]
fn pattern_and_phase_lets_are_in_scope_for_rules() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="strict">
      <phase id="strict">
        <let name="required" value="'yes'"/>
        <active pattern="p"/>
      </phase>
      <pattern id="p">
        <let name="attr" value="'flag'"/>
        <rule context="item">
          <assert test="@*[name() = $attr] = $required">flag must be yes</assert>
        </rule>
      </pattern>
    </schema>"#;
    assert!(validate(schema, r#"<doc><item flag="yes"/></doc>"#).is_valid());
    let bad = validate(schema, r#"<doc><item flag="no"/></doc>"#);
    assert!(!bad.is_valid());
    assert_eq!(bad.messages().len(), 1);
}

#[test]
fn rule_lets_shadow_inherited_variables_without_leaking_between_matches() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="value" value="'schema'"/>
      <pattern>
        <rule context="item">
          <let name="inherited" value="$value"/>
          <let name="value" value="@value"/>
          <assert test="$inherited = 'schema' and $value = @value">rule-let scope leaked</assert>
        </rule>
      </pattern>
    </schema>"#;
    let report = validate(
        schema,
        r#"<doc><item value="first"/><item value="second"/></doc>"#,
    );
    assert!(report.is_valid(), "{:?}", report.messages());
}

const SHADOWED_LETS: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern id="p1">
    <let name="want" value="'a'"/>
    <rule context="x"><assert test="@v = $want">x must match its own pattern's $want</assert></rule>
  </pattern>
  <pattern id="p2">
    <let name="want" value="'b'"/>
    <rule context="y"><assert test="@v = $want">y must match its own pattern's $want</assert></rule>
  </pattern>
</schema>"#;

#[test]
fn pattern_lets_are_scoped_to_their_own_pattern() {
    let sch = support::compile_schema(SHADOWED_LETS, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc><x v="a"/><y v="b"/></doc>"#,
    ))
    .unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert!(
        report.is_valid(),
        "each pattern must see its own $want: {:?}",
        report.messages()
    );
    assert!(report.messages().next().is_none());
}

#[test]
fn shadowed_pattern_lets_detect_real_violations() {
    let sch = support::compile_schema(SHADOWED_LETS, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc><x v="b"/><y v="a"/></doc>"#,
    ))
    .unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert!(!report.is_valid());
    assert_eq!(report.messages().len(), 2, "{:?}", report.messages());
}

/// ISO Schematron §5.4.5 clause 1: a pattern-level `<let>` has *global* scope, so a later pattern
/// can reference a variable an earlier pattern declared (SchXslt `let-pattern-global`).
#[test]
fn pattern_lets_are_visible_to_later_patterns() {
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <pattern>
               <let name="foobar" value="1"/>
               <rule context="/"><assert test="true()">unreachable</assert></rule>
             </pattern>
             <pattern>
               <rule context="/"><assert test="$foobar = 1">$foobar must be visible here</assert></rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<element/>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert!(report.is_valid(), "{:?}", report.messages());
}

#[test]
fn schema_and_phase_lets_remain_globally_visible() {
    let schema = format!(
        r#"<schema xmlns="{SCH}" defaultPhase="strict">
             <let name="global" value="'g'"/>
             <phase id="strict"><let name="phased" value="'p'"/><active pattern="p"/></phase>
             <pattern id="p">
               <let name="local" value="'l'"/>
               <rule context="item">
                 <assert test="@g = $global">g</assert>
                 <assert test="@p = $phased">p</assert>
                 <assert test="@l = $local">l</assert>
               </rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<doc><item g="g" p="p" l="l"/></doc>"#,
    ))
    .unwrap();
    assert!(sch.collect_validation(&doc).unwrap().is_valid());
}

#[test]
fn shadowing_pattern_let_evaluates_once_without_mutating_schema_scope() {
    let schema = format!(
        r#"<schema xmlns="{SCH}">
             <let name="x" value="1"/>
             <pattern id="p1">
               <let name="x" value="$x + 1"/>
               <rule context="item">
                 <assert test="$x = 2">p1 expected 2, got <value-of select="$x"/></assert>
               </rule>
             </pattern>
             <pattern id="p2">
               <rule context="item">
                 <assert test="$x = 1">p2 expected 1, got <value-of select="$x"/></assert>
               </rule>
             </pattern>
             <pattern id="p3">
               <let name="x" value="$x + 10"/>
               <rule context="item">
                 <assert test="$x = 11">p3 expected 11, got <value-of select="$x"/></assert>
               </rule>
             </pattern>
           </schema>"#
    );
    let sch = support::compile_schema(&schema, |_| None).unwrap();
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<item/>")).unwrap();
    let report = sch.collect_validation(&doc).unwrap();
    assert!(
        report.is_valid(),
        "{:?}",
        report.messages().collect::<Vec<_>>()
    );
}
