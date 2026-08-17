//! Abstract patterns instantiated through `is-a` and their parameters.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::{self, validate, validate_with};

#[test]
fn abstract_pattern_is_instantiated_via_is_a() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern abstract="true" id="required-attr">
        <rule context="$element">
          <assert test="@$attr">$element needs a <value-of select="'$attr'"/> attribute</assert>
        </rule>
      </pattern>
      <pattern is-a="required-attr">
        <param name="element" value="line"/>
        <param name="attr" value="qty"/>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();

    let ok = validate_with(&sch, r#"<doc><line qty="3"/></doc>"#);
    assert!(ok.is_valid(), "{:?}", ok.messages());
    let bad = validate_with(&sch, r"<doc><line/></doc>");
    assert!(!bad.is_valid());
    assert_eq!(bad.messages().len(), 1);
}

#[test]
fn is_a_param_collection_ignores_non_schematron_param_elements() {
    // Only genuine schematron <param> children supply is-a parameters. A same-named `<param>` in a
    // foreign namespace must be ignored, so $attr resolves to the real param value "qty".
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" xmlns:o="urn:other">
      <pattern abstract="true" id="required-attr">
        <rule context="line">
          <assert test="@$attr">line needs the attribute</assert>
        </rule>
      </pattern>
      <pattern is-a="required-attr">
        <o:param name="attr" value="bogus"/>
        <param name="attr" value="qty"/>
      </pattern>
    </schema>"#;
    let sch = support::compile_schema(schema, |_| None).unwrap();
    let ok = validate_with(&sch, r#"<doc><line qty="3"/></doc>"#);
    assert!(ok.is_valid(), "{:?}", ok.messages());
}

#[test]
fn absolute_context_rule_let_and_unbound_parameter_substitution() {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="actual" value="'ok'"/>
      <pattern abstract="true" id="cmp">
        <let name="unused" value="'ignored'"/>
        <rule context="/doc/item">
          <let name="expected2" value="$expected"/>
          <assert test="$actual = $expected2">The <emph>values</emph><!-- ignored --> differ.</assert>
        </rule>
      </pattern>
      <pattern is-a="cmp">
        <param name="expected" value="'want'"/>
      </pattern>
    </schema>"#;
    let report = validate(schema, r"<doc><item/></doc>");
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().unwrap().test(),
        "$actual = $expected2"
    );
    assert_eq!(
        report.messages().next().unwrap().text(),
        "The values differ."
    );
}
