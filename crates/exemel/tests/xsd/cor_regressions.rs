//! Focused regression tests for XSD schema compilation, derivation, facets,
//! identity constraints, and streaming validation.

use crate::support::{
    bad, compile_str, compile_str_with_options, compile_streaming_str, messages, ok,
};
use core::fmt::Write;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{CompilationError, SchemaOptions, SchemaVersion};

// ============================================================================
// Substitution members with unloaded-namespace head types & imported final/finalDefault
// ============================================================================

#[test]
fn cor51_unloaded_namespace_head_type_not_falsely_rejected_and_imported_final_default_enforced() {
    // 1. Head whose type lives in an unloaded namespace must not falsely reject a member.
    let unloaded_head = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                      xmlns:ext="urn:unloaded"
                                      targetNamespace="urn:main"
                                      xmlns:tns="urn:main">
      <xs:import namespace="urn:unloaded"/>
      <xs:element name="head" type="ext:Base"/>
      <xs:element name="member" substitutionGroup="tns:head" type="xs:string"/>
    </xs:schema>"#;
    compile_str(unloaded_head, |_| None).expect("unloaded head type must not be rejected");

    // 2. Imported head with `finalDefault="restriction"` blocks a cross-namespace member whose
    //    inline `<xs:simpleType>` restricts the head's type.
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 targetNamespace="urn:base"
                                 xmlns:b="urn:base"
                                 finalDefault="restriction">
      <xs:simpleType name="Code">
        <xs:restriction base="xs:string">
          <xs:maxLength value="10"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="head" type="b:Code"/>
    </xs:schema>"#;
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                             xmlns:b="urn:base"
                             targetNamespace="urn:derived">
      <xs:import namespace="urn:base" schemaLocation="base.xsd"/>
      <xs:element name="member" substitutionGroup="b:head">
        <xs:simpleType>
          <xs:restriction base="b:Code">
            <xs:maxLength value="5"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    let err = compile_str(main, |loc| {
        (loc == "base.xsd").then(|| imported.to_string())
    })
    .expect_err("imported head finalDefault='restriction' must block restricting member");
    assert!(
        matches!(err, CompilationError::Schema(_)),
        "expected schema error, got {err:?}"
    );
}

// ============================================================================
// Lax vs skip unassessed attribute diagnostic wording
// ============================================================================

#[test]
fn cor52_identity_field_names_lax_vs_skip_unassessed_attribute_cause() {
    let lax_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded">
            <xs:complexType><xs:anyAttribute processContents="lax"/></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="item"/><xs:field xpath="@k"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let lax_msgs = messages(lax_schema, "<r><item k='1'/></r>");
    assert!(
        lax_msgs
            .iter()
            .any(|m| m.contains("lax-wildcard") && !m.contains("skip-wildcard")),
        "expected lax-wildcard cause, got {lax_msgs:?}"
    );

    let skip_schema = lax_schema.replace(r#"processContents="lax""#, r#"processContents="skip""#);
    let skip_msgs = messages(&skip_schema, "<r><item k='1'/></r>");
    assert!(
        skip_msgs.iter().any(|m| m.contains("skip-wildcard")),
        "expected skip-wildcard cause, got {skip_msgs:?}"
    );
}

// ============================================================================
// Inline `<xs:simpleType>` restriction bases in cycle/union/derivation helpers
// ============================================================================

#[test]
fn cor53_nested_inline_simple_type_restriction_bases_checked_for_cycles_and_unions() {
    // 1. Cycle passing through a nested inline `<xs:restriction><xs:simpleType>` must be caught.
    let cyclic = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="A">
        <xs:restriction>
          <xs:simpleType>
            <xs:restriction base="B"/>
          </xs:simpleType>
        </xs:restriction>
      </xs:simpleType>
      <xs:simpleType name="B">
        <xs:restriction base="A"/>
      </xs:simpleType>
    </xs:schema>"#;
    assert!(
        compile_str(cyclic, |_| None).is_err(),
        "cycle through nested inline simpleType must be rejected"
    );

    // 2. Restricting a union via nested inline `<xs:simpleType>` preserves union recognition
    //    (rejecting disallowed facets like minInclusive on a union restriction).
    let union_nested = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="U">
        <xs:union memberTypes="xs:int xs:string"/>
      </xs:simpleType>
      <xs:simpleType name="BadUnionRestriction">
        <xs:restriction>
          <xs:simpleType>
            <xs:restriction base="U"/>
          </xs:simpleType>
          <xs:minInclusive value="0"/>
        </xs:restriction>
      </xs:simpleType>
    </xs:schema>"#;
    assert!(
        compile_str(union_nested, |_| None).is_err(),
        "minInclusive on a restriction of a union via nested inline simpleType must be rejected"
    );

    // 3. Valid nested inline `<xs:simpleType>` restriction compiles and enforces all facets.
    let valid_nested = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Base">
        <xs:restriction base="xs:int">
          <xs:minInclusive value="1"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:simpleType name="Sub">
        <xs:restriction>
          <xs:simpleType>
            <xs:restriction base="Base">
              <xs:maxInclusive value="10"/>
            </xs:restriction>
          </xs:simpleType>
          <xs:minInclusive value="5"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="r" type="Sub"/>
    </xs:schema>"#;
    ok(valid_nested, "<r>7</r>");
    bad(valid_nested, "<r>3</r>");
    bad(valid_nested, "<r>11</r>");
    let xsi_nested = valid_nested.replace(
        r#"<xs:element name="r" type="Sub"/>"#,
        r#"<xs:element name="r" type="Base"/>"#,
    );
    ok(
        &xsi_nested,
        r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Sub">7</r>"#,
    );
    let substitution = valid_nested.replace(
        r#"<xs:element name="r" type="Sub"/>"#,
        r#"<xs:element name="head" type="Base"/>
           <xs:element name="member" type="Sub" substitutionGroup="head"/>
           <xs:element name="r"><xs:complexType><xs:sequence>
             <xs:element ref="head"/>
           </xs:sequence></xs:complexType></xs:element>"#,
    );
    ok(&substitution, "<r><member>7</member></r>");
}

// ============================================================================
// `xs:duration` partial ordering & arbitrary-precision month/day arithmetic
// ============================================================================

#[test]
fn cor93_duration_partial_order_and_huge_months_days() {
    // P1M and P30D are incomparable in XSD (P1M < P30D on 1696-09 (30d: equal!), 1697-02 (28d: <),
    // 1903-03 (31d: >), 1903-07 (31d: >)) — P1M must NOT satisfy maxExclusive="P30D" or
    // minInclusive="P30D".
    let incomparable = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:duration">
            <xs:minInclusive value="P30D"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    bad(incomparable, "<r>P1M</r>");
    ok(incomparable, "<r>P31D</r>");
    ok(incomparable, "<r>P1M3D</r>");

    // Strictly ordered: P1M (28..31d) < P32D on all four reference instants.
    let strictly_less = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:duration">
            <xs:maxExclusive value="P32D"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(strictly_less, "<r>P1M</r>");
    // P1M vs P31D: equal on 31-day reference instants, so NOT strictly Less (maxExclusive fails).
    let equal_on_some = strictly_less.replace("P32D", "P31D");
    bad(&equal_on_some, "<r>P1M</r>");

    // Huge durations beyond i64 seconds must compare accurately without clamping/wrapping.
    let huge = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:duration">
            <xs:minExclusive value="P1000000000000Y"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(huge, "<r>P1000000000001Y</r>");
    bad(huge, "<r>P1000000000000Y</r>");
    bad(huge, "<r>P999999999999Y</r>");
    let enormous = huge.replace("P1000000000000Y", "P7000000000000000000000000000000Y");
    bad(&enormous, "<r>P6000000000000000000000000000000YT1S</r>");
    ok(&enormous, "<r>P8000000000000000000000000000000Y</r>");
}

// ============================================================================
// Exact large-year calendar ordering for xs:date, xs:dateTime, xs:dateTimeStamp
// ============================================================================

#[test]
fn cor94_large_year_date_and_datetime_exact_comparison_with_timezones() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:dateTime">
            <xs:minInclusive value="-1000000-01-01T00:00:00Z"/>
            <xs:maxInclusive value="1000000-01-01T00:00:00Z"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Negative years: -2000000 < -1000000 (lexicographic string order would wrongly flip this!).
    bad(schema, "<r>-2000000-01-01T00:00:00Z</r>");
    ok(schema, "<r>-999999-12-31T23:59:59Z</r>");
    // Positive years with different digit counts: 999999 < 1000000 < 2000000.
    ok(schema, "<r>999999-12-31T23:59:59Z</r>");
    bad(schema, "<r>2000000-01-01T00:00:00Z</r>");
    // Timezone boundary across huge year rollover: 1000000-01-01T01:00:00+02:00 == 999999-12-31T23:00:00Z.
    ok(schema, "<r>1000000-01-01T01:00:00+02:00</r>");
    bad(schema, "<r>1000000-01-01T01:00:00-02:00</r>");

    // Equal large-year instants in different timezones collide in xs:unique.
    let uniq = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType><xs:sequence>
          <xs:element name="d" type="xs:dateTimeStamp" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="d"/><xs:field xpath="."/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    bad(
        uniq,
        "<r><d>1000000-01-01T02:00:00+02:00</d><d>1000000-01-01T00:00:00Z</d></r>",
    );
    ok(
        uniq,
        "<r><d>1000000-01-01T02:00:00+02:00</d><d>1000000-01-01T01:00:00Z</d></r>",
    );
    for base in ["xs:date", "xs:dateTime", "xs:dateTimeStamp"] {
        let suffix = if base == "xs:date" { "Z" } else { "T00:00:00Z" };
        let bounds = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:simpleType><xs:restriction base="{base}">
                <xs:minInclusive value="-2000-01-01{suffix}"/>
                <xs:maxInclusive value="2000-01-01{suffix}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        );
        bad(
            &bounds,
            &format!("<r>10000000000000000000-01-01{suffix}</r>"),
        );
        bad(
            &bounds,
            &format!("<r>-10000000000000000000-01-01{suffix}</r>"),
        );
    }
    let huge_zoned = schema
        .replace("-1000000", "-10000000000000000000")
        .replace("\"1000000", "\"10000000000000000000");
    ok(
        &huge_zoned,
        "<r>10000000000000000000-01-01T01:00:00+02:00</r>",
    );
    bad(
        &huge_zoned,
        "<r>10000000000000000000-01-01T01:00:00-02:00</r>",
    );
}

// ============================================================================
// Canonicalize timezone-equivalent xs:gMonth, xs:gDay, xs:gMonthDay
// ============================================================================

#[test]
fn cor95_gmonth_gday_gmonthday_canonicalize_equivalent_timezones() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType><xs:sequence>
          <xs:element name="gm" type="xs:gMonth" minOccurs="0" maxOccurs="unbounded"/>
          <xs:element name="gd" type="xs:gDay" minOccurs="0" maxOccurs="unbounded"/>
          <xs:element name="gmd" type="xs:gMonthDay" minOccurs="0" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
        <xs:unique name="ugm"><xs:selector xpath="gm"/><xs:field xpath="."/></xs:unique>
        <xs:unique name="ugd"><xs:selector xpath="gd"/><xs:field xpath="."/></xs:unique>
        <xs:unique name="ugmd"><xs:selector xpath="gmd"/><xs:field xpath="."/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    // +00:00 and -00:00 are timezone-equivalent to Z; +14:00/-10:00 shifts day by 1.
    bad(schema, "<r><gm>--05Z</gm><gm>--05+00:00</gm></r>");
    bad(schema, "<r><gd>---15Z</gd><gd>---15-00:00</gd></r>");
    bad(schema, "<r><gd>---15+12:00</gd><gd>---14-12:00</gd></r>");
    bad(schema, "<r><gmd>--05-15Z</gmd><gmd>--05-15+00:00</gmd></r>");
    // Distinct dates/timezones remain distinct.
    ok(schema, "<r><gmd>--05-15Z</gmd><gmd>--05-15+02:00</gmd></r>");
    ok(schema, "<r><gm>--05Z</gm><gm>--06Z</gm></r>");

    // Enumeration matching also recognizes timezone-equivalent values.
    let enum_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:gMonthDay">
            <xs:enumeration value="--05-15+00:00"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(enum_schema, "<r>--05-15Z</r>");
    ok(enum_schema, "<r>--05-15-00:00</r>");
    bad(enum_schema, "<r>--05-15+01:00</r>");
    for (base, fixed, equivalent) in [
        ("xs:gMonth", "--05Z", "--05+00:00"),
        ("xs:gDay", "---15+12:00", "---14-12:00"),
    ] {
        let fixed_schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r" type="{base}" fixed="{fixed}"/>
            </xs:schema>"#
        );
        ok(&fixed_schema, &format!("<r>{equivalent}</r>"));
    }
}

// ============================================================================
// Apply whiteSpace normalization to DOM atomic enumeration facet values
// ============================================================================

#[test]
fn cor96_atomic_enumeration_applies_whitespace_normalization_in_dom_and_streaming() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:token">
            <xs:enumeration value="  hello   world  "/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    // Both prepared DOM validation and streaming validation must accept normalized matches.
    ok(schema, "<r>hello world</r>");
    ok(schema, "<r>  hello\n\tworld  </r>");
    bad(schema, "<r>hello</r>");

    let streaming = compile_streaming_str(schema, |_| None).expect("streaming schema");
    assert!(
        streaming
            .validate_reader(StringEventReader::from_str("<r>hello world</r>"))
            .expect("streaming assessment")
            .is_valid()
    );

    // `xs:string` preserves whitespace, so spaces in enumeration values must NOT be collapsed.
    let preserve = schema.replace("xs:token", "xs:string");
    ok(&preserve, "<r>  hello   world  </r>");
    bad(&preserve, "<r>hello world</r>");
    for (base, facet, instance) in [
        ("xs:normalizedString", "a&#x9;b", "a b"),
        ("xs:boolean", " true ", "1"),
        ("xs:hexBinary", " 0a ", "0A"),
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:simpleType><xs:restriction base="{base}">
                <xs:enumeration value="{facet}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        );
        let xml = format!("<r>{instance}</r>");
        ok(&schema, &xml);
        if base == "xs:boolean" {
            assert!(
                compile_streaming_str(&schema, |_| None)
                    .expect("streaming schema")
                    .validate_reader(StringEventReader::from_str(&xml))
                    .expect("streaming assessment")
                    .is_valid()
            );
        }
    }
}

// ============================================================================
// Bind `$value` in simpleContent `xs:assert` to defaulted/fixed normalized value
// ============================================================================

#[test]
fn cor97_simple_content_assert_binds_value_to_defaulted_and_normalized_value() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Code">
        <xs:simpleContent>
          <xs:extension base="xs:token">
            <xs:assert test="$value = 'alpha beta'"/>
          </xs:extension>
        </xs:simpleContent>
      </xs:complexType>
      <xs:element name="r" type="Code" default="  alpha   beta  "/>
    </xs:schema>"#;
    // Empty element receives default="  alpha   beta  ", normalized by xs:token -> "alpha beta".
    ok(schema, "<r/>");
    ok(schema, "<r>  alpha\n\tbeta  </r>");
    bad(schema, "<r>other</r>");
    let fixed = schema.replace("default=", "fixed=");
    ok(&fixed, "<r/>");
    bad(&fixed, "<r>other</r>");
}

// ============================================================================
// Preparation::build_with_budget must fail closed when checker.resource_failed()
// ============================================================================

#[test]
fn cor98_preparation_fails_closed_when_enumeration_work_exceeds_budget() {
    // A union enumeration with many entries under a tiny component-expansion budget must return
    // `CompilationError::ResourceLimit` rather than caching a truncated enumeration table.
    let mut entries = String::new();
    for i in 0..80 {
        write!(entries, r#"<xs:enumeration value="v{i}"/>"#).expect("write enumeration fixture");
    }
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="U">
            <xs:union memberTypes="xs:token xs:int"/>
          </xs:simpleType>
          <xs:element name="r">
            <xs:simpleType>
              <xs:restriction base="U">{entries}</xs:restriction>
            </xs:simpleType>
          </xs:element>
        </xs:schema>"#
    );
    let tight = SchemaOptions::default().with_max_component_expansions(10);
    let err = compile_str_with_options(&schema, |_| None, &tight)
        .expect_err("tight budget must fail closed instead of caching a truncated enumeration");
    assert!(
        matches!(err, CompilationError::ResourceLimit { .. }),
        "expected ResourceLimit, got {err:?}"
    );

    // With default budget, every entry (including the last) is accepted.
    ok(&schema, "<r>v79</r>");
    bad(&schema, "<r>v80</r>");
}

// ============================================================================
// Bubble descendant xs:key/xs:unique tables up to ancestor xs:keyref (DOM + Streaming)
// ============================================================================

#[test]
fn cor99_descendant_key_bubbles_to_ancestor_keyref_with_sibling_conflict_exclusion() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="group" maxOccurs="unbounded">
            <xs:complexType><xs:sequence>
              <xs:element name="item" maxOccurs="unbounded">
                <xs:complexType><xs:attribute name="id" type="xs:int" use="required"/></xs:complexType>
              </xs:element>
            </xs:sequence></xs:complexType>
            <xs:key name="itemKey">
              <xs:selector xpath="item"/>
              <xs:field xpath="@id"/>
            </xs:key>
          </xs:element>
          <xs:element name="ref" maxOccurs="unbounded">
            <xs:complexType><xs:attribute name="to" type="xs:int" use="required"/></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:keyref name="itemRef" refer="itemKey">
          <xs:selector xpath="ref"/>
          <xs:field xpath="@to"/>
        </xs:keyref>
      </xs:element>
    </xs:schema>"#;

    let valid_doc = "<root><group><item id='1'/><item id='2'/></group><group><item id='2'/><item id='3'/></group><ref to='1'/><ref to='3'/></root>";
    let conflict_2_doc = "<root><group><item id='1'/><item id='2'/></group><group><item id='2'/><item id='3'/></group><ref to='2'/></root>";
    let conflict_3_doc = "<root><group><item id='9'/></group><group><item id='9'/></group><group><item id='9'/></group><ref to='9'/></root>";

    // DOM validator
    ok(schema, valid_doc);
    bad(schema, conflict_2_doc);
    bad(schema, conflict_3_doc);

    // Streaming validator must match DOM on all three cases.
    let streaming = compile_streaming_str(schema, |_| None).expect("streaming schema");
    assert!(
        streaming
            .validate_reader(StringEventReader::from_str(valid_doc))
            .expect("streaming assessment")
            .is_valid()
    );
    assert!(
        !streaming
            .validate_reader(StringEventReader::from_str(conflict_2_doc))
            .expect("streaming assessment")
            .is_valid(),
        "streaming must exclude 2-sibling conflicting bubbled key"
    );
    assert!(
        !streaming
            .validate_reader(StringEventReader::from_str(conflict_3_doc))
            .expect("streaming assessment")
            .is_valid(),
        "streaming must exclude 3-sibling conflicting bubbled key"
    );

    // Proper ancestor key still MUST NOT satisfy a descendant keyref.
    let ancestor_key = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="item" maxOccurs="unbounded">
            <xs:complexType><xs:attribute name="id" type="xs:int" use="required"/></xs:complexType>
          </xs:element>
          <xs:element name="child">
            <xs:complexType><xs:sequence>
              <xs:element name="ref">
                <xs:complexType><xs:attribute name="to" type="xs:int" use="required"/></xs:complexType>
              </xs:element>
            </xs:sequence></xs:complexType>
            <xs:keyref name="childRef" refer="rootKey">
              <xs:selector xpath="ref"/>
              <xs:field xpath="@to"/>
            </xs:keyref>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:key name="rootKey">
          <xs:selector xpath="item"/>
          <xs:field xpath="@id"/>
        </xs:key>
      </xs:element>
    </xs:schema>"#;
    bad(
        ancestor_key,
        "<root><item id='1'/><child><ref to='1'/></child></root>",
    );
}

// ============================================================================
// Identity-constraint field typing & defaults: local shadowing, parent xsi:type, CTA, descendant defaults
// ============================================================================

#[test]
fn cor100_identity_field_typing_honors_local_shadowing_and_parent_xsi_type() {
    // (a) Local `<id>` is xs:int, shadowing global `<id>` of xs:string: "1" and "01" must collide.
    let shadowed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="id" type="xs:string"/>
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded">
            <xs:complexType><xs:sequence>
              <xs:element name="id" type="xs:int"/>
            </xs:sequence></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="id"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    bad(
        shadowed,
        "<root><row><id>1</id></row><row><id>01</id></row></root>",
    );
    ok(
        shadowed,
        "<root><row><id>1</id></row><row><id>2</id></row></root>",
    );

    // (b) Parent carries `xsi:type`: sibling parents with different `xsi:type` must resolve each
    //     child's actual assessed type (no stale cache).
    let parent_xsi = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base">
        <xs:sequence><xs:element name="v" type="xs:anySimpleType"/></xs:sequence>
      </xs:complexType>
      <xs:complexType name="IntRow">
        <xs:complexContent><xs:restriction base="Base">
          <xs:sequence><xs:element name="v" type="xs:int"/></xs:sequence>
        </xs:restriction></xs:complexContent>
      </xs:complexType>
      <xs:complexType name="StrRow">
        <xs:complexContent><xs:restriction base="Base">
          <xs:sequence><xs:element name="v" type="xs:string"/></xs:sequence>
        </xs:restriction></xs:complexContent>
      </xs:complexType>
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="row" type="Base" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="v"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    bad(
        parent_xsi,
        "<root xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>\
         <row xsi:type='IntRow'><v>1</v></row>\
         <row xsi:type='IntRow'><v>01</v></row></root>",
    );
    ok(
        parent_xsi,
        "<root xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>\
         <row xsi:type='StrRow'><v>1</v></row>\
         <row xsi:type='StrRow'><v>01</v></row></root>",
    );
}

#[test]
fn cor100_identity_field_typing_honors_cta_and_descendant_defaults() {
    // XSD 1.1 CTA `<xs:alternative>` on field element: when kind='int', "1" and "01" collide.
    let cta = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="IntVal">
        <xs:simpleContent><xs:extension base="xs:int">
          <xs:attribute name="kind" type="xs:string"/>
        </xs:extension></xs:simpleContent>
      </xs:complexType>
      <xs:complexType name="StrVal">
        <xs:simpleContent><xs:extension base="xs:string">
          <xs:attribute name="kind" type="xs:string"/>
        </xs:extension></xs:simpleContent>
      </xs:complexType>
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="v" maxOccurs="unbounded">
            <xs:alternative test="@kind = 'int'" type="IntVal"/>
            <xs:alternative type="StrVal"/>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="v"/><xs:field xpath="."/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    bad(cta, "<root><v kind='int'>1</v><v kind='int'>01</v></root>");
    ok(cta, "<root><v kind='str'>1</v><v kind='str'>01</v></root>");

    // (d) Defaulted attribute at a descendant path (`child/@code`, with namespaces).
    let desc_default = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                     targetNamespace="urn:t" xmlns:t="urn:t"
                                     elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="row" maxOccurs="unbounded">
            <xs:complexType><xs:sequence>
              <xs:element name="meta">
                <xs:complexType>
                  <xs:attribute name="code" type="xs:int" default="7"/>
                </xs:complexType>
              </xs:element>
            </xs:sequence></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
        <xs:unique name="u"><xs:selector xpath="t:row"/><xs:field xpath="t:meta/@code"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    // One row uses explicit "07", the other omits `@code` and inherits default="7" -> int collision!
    bad(
        desc_default,
        "<root xmlns='urn:t'><row><meta code='07'/></row><row><meta/></row></root>",
    );
    ok(
        desc_default,
        "<root xmlns='urn:t'><row><meta code='8'/></row><row><meta/></row></root>",
    );
}

// ============================================================================
// Nested local/CTA inline complexType UPA & fixed min==max > 20 no false-positive UPA
// ============================================================================

#[test]
fn cor101_nested_inline_and_cta_upa_checked_and_fixed_large_occurs_not_false_positive() {
    // 1. Nested local inline complexType with UPA violation must be rejected.
    let nested_upa = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="inner">
            <xs:complexType><xs:choice>
              <xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:sequence>
              <xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="c" type="xs:string"/></xs:sequence>
            </xs:choice></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_str(nested_upa, |_| None).is_err(),
        "nested local inline complexType UPA violation must be rejected"
    );

    // 2. CTA inline complexType with UPA violation must be rejected.
    let cta_upa = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:alternative test="@v = '1'">
          <xs:complexType><xs:choice>
            <xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="b" type="xs:string"/></xs:sequence>
            <xs:sequence><xs:element name="a" type="xs:string"/><xs:element name="c" type="xs:string"/></xs:sequence>
          </xs:choice></xs:complexType>
        </xs:alternative>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_str(cta_upa, |_| None).is_err(),
        "CTA inline complexType UPA violation must be rejected"
    );

    // 3. Fixed minOccurs == maxOccurs == 25 followed by another <a> is deterministic (not UPA!).
    let fixed_25 = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="a" type="xs:string" minOccurs="25" maxOccurs="25"/>
          <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    compile_str(fixed_25, |_| None)
        .expect("fixed minOccurs == maxOccurs == 25 followed by same name is deterministic");
    ok(fixed_25, &format!("<root>{}</root>", "<a/>".repeat(26)));
    bad(fixed_25, &format!("<root>{}</root>", "<a/>".repeat(25)));
}

// ============================================================================
// Expanded substitution-group head keys & derivation checks for imported heads & inline simple types
// ============================================================================

#[test]
fn cor102_substitution_group_uses_expanded_head_keys_and_checks_inline_simple_type_derivation() {
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:imported" xmlns="urn:imported">
      <xs:element name="head" type="xs:integer"/>
      <xs:element name="member" type="xs:int" substitutionGroup="head"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element ref="head"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:main" xmlns:i="urn:imported">
      <xs:import namespace="urn:imported" schemaLocation="imported.xsd"/>
    </xs:schema>"#;
    let compiled =
        compile_str(main, |_| Some(imported.to_string())).expect("imported substitution");
    let document = Document::parse(StringEventReader::from_str(
        r#"<root xmlns="urn:imported"><member>7</member></root>"#,
    ))
    .expect("document");
    assert!(compiled.validate(&document).expect("assessment").is_valid());
    let invalid_member = main.replace(
        "</xs:schema>",
        r#"<xs:element name="bad" type="xs:string" substitutionGroup="i:head"/></xs:schema>"#,
    );
    assert!(matches!(
        compile_str(invalid_member, |_| Some(imported.to_string())),
        Err(CompilationError::Schema(_))
    ));

    // 1. Wrong-namespace head with same local name must be rejected (no local-name fallback).
    let wrong_ns = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                 targetNamespace="urn:a"
                                 xmlns:b="urn:b">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:element name="head" type="xs:string"/>
      <xs:element name="member" substitutionGroup="b:head" type="xs:string"/>
    </xs:schema>"#;
    assert!(
        compile_str(wrong_ns, |_| Some(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b"/>"#
                .to_string()
        ))
        .is_err(),
        "substitutionGroup targeting an absent head in another namespace must fail"
    );

    // 2. XSD 1.1 multi-head substitutionGroup allows member to substitute for both heads.
    let multi_head = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="h1" type="xs:integer"/>
      <xs:element name="h2" type="xs:decimal"/>
      <xs:element name="m" substitutionGroup="h1 h2">
        <xs:simpleType>
          <xs:restriction base="xs:int">
            <xs:minInclusive value="0"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element ref="h1"/>
          <xs:element ref="h2"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    ok(multi_head, "<root><m>1</m><m>2</m></root>");
    bad(multi_head, "<root><m>-1</m><m>2</m></root>");

    // 3. Member with inline simpleType NOT derived from head's named simpleType must be rejected.
    let bad_inline_simple = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="HeadType">
        <xs:restriction base="xs:int">
          <xs:minInclusive value="10"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="head" type="HeadType"/>
      <xs:element name="member" substitutionGroup="head">
        <xs:simpleType>
          <xs:restriction base="xs:int">
            <xs:minInclusive value="0"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_str(bad_inline_simple, |_| None).is_err(),
        "inline simpleType restricting xs:int does not derive from named HeadType"
    );
}

// ============================================================================
// XSD 1.1 openContent mode="interleave" & accumulate_max_occurrences (Choice / 0 * unbounded)
// ============================================================================

#[test]
fn cor103_open_content_interleave_handles_choice_and_zero_max_occurs() {
    // 1. Choice with <a> and <b> under openContent mode="interleave": after <a>, <b> is NOT
    //    allowed (choice allows at most one of the branches, plus open-content wildcards).
    let choice_open = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                    targetNamespace="urn:t" xmlns:t="urn:t"
                                    elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="##other" processContents="lax"/>
          </xs:openContent>
          <xs:choice>
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    ok(
        choice_open,
        "<root xmlns='urn:t' xmlns:x='urn:x'><x:ext/><a/><x:ext/></root>",
    );
    bad(
        choice_open,
        "<root xmlns='urn:t' xmlns:x='urn:x'><a/><x:ext/><b/></root>",
    );

    // 2. Group with maxOccurs="0" around an unbounded particle has effective max 0 (not unbounded).
    let zero_unbounded = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                       targetNamespace="urn:t" xmlns:t="urn:t"
                                       elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="##other" processContents="lax"/>
          </xs:openContent>
          <xs:sequence>
            <xs:sequence minOccurs="0" maxOccurs="0">
              <xs:element name="a" type="xs:string" maxOccurs="unbounded"/>
            </xs:sequence>
            <xs:element name="b" type="xs:string"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    ok(
        zero_unbounded,
        "<root xmlns='urn:t' xmlns:x='urn:x'><x:ext/><b/></root>",
    );
    bad(zero_unbounded, "<root xmlns='urn:t'><a/><b/></root>");
    let declared_names = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType>
        <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
        <xs:sequence>
          <xs:element name="a" type="xs:int"/>
          <xs:element name="b" type="xs:int"/>
        </xs:sequence>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(declared_names, "<r><b>skip</b><a>1</a><b>2</b></r>");
    bad(declared_names, "<r><b>skip</b><a>bad</a><b>2</b></r>");
}

#[test]
fn nested_all_group_members_interleave_with_outer_members_and_open_content() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="Pair"><xs:all>
        <xs:element name="a" type="xs:integer"/>
        <xs:element name="b" type="xs:string"/>
      </xs:all></xs:group>
      <xs:element name="r"><xs:complexType>
        <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
        <xs:all><xs:group ref="Pair"/><xs:element name="c" type="xs:integer"/></xs:all>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    for xml in [
        "<r><a>1</a><open/><b>text</b><tail/><c>2</c></r>",
        "<r><c>2</c><b>text</b><open/><a>1</a></r>",
        "<r><b>text</b><c>2</c><a>1</a></r>",
        "<r><a>1</a><b>text</b><c>2</c><a>skipped</a></r>",
    ] {
        ok(schema, xml);
    }
    for xml in [
        "<r><a>1</a><open/><c>2</c></r>",
        "<r><a>invalid</a><open/><b>text</b><c>2</c></r>",
        "<r><b>text</b><open/><c>2</c></r>",
    ] {
        bad(schema, xml);
    }
}

// ============================================================================
// Preserve direct `<xs:restriction>` facets when simpleContent has inline `<xs:simpleType>`
// ============================================================================

#[test]
fn cor104_simple_content_restriction_preserves_direct_facets_with_inline_simple_type() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base">
        <xs:simpleContent>
          <xs:extension base="xs:string">
            <xs:attribute name="a" type="xs:string"/>
          </xs:extension>
        </xs:simpleContent>
      </xs:complexType>
      <xs:complexType name="Derived">
        <xs:simpleContent>
          <xs:restriction base="Base">
            <xs:simpleType>
              <xs:restriction base="xs:string">
                <xs:minLength value="2"/>
              </xs:restriction>
            </xs:simpleType>
            <xs:maxLength value="4"/>
          </xs:restriction>
        </xs:simpleContent>
      </xs:complexType>
      <xs:element name="r" type="Derived"/>
    </xs:schema>"#;
    ok(schema, "<r>abc</r>");
    bad(schema, "<r>a</r>");
    bad(schema, "<r>abcde</r>");
}

// ============================================================================
// Parse `xs:float` literals directly as `f32` (avoiding f64 -> f32 double-rounding)
// ============================================================================

#[test]
fn cor112_float_parses_directly_as_f32_without_double_rounding() {
    // 16777217.000000001 is strictly above the midpoint 16777217.0 between 16777216 (2^24) and
    // 16777218 (2^24 + 2). Direct f32 parsing rounds UP to 16777218.0_f32; parsing as f64 first
    // rounds to 16777217.0_f64 and then tie-to-even rounds DOWN to 16777216.0_f32!
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:float">
            <xs:minInclusive value="16777218"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<r>16777217.000000001</r>");
    bad(schema, "<r>16777217.0</r>");
    let enumeration = schema.replace(
        r#"<xs:minInclusive value="16777218"/>"#,
        r#"<xs:enumeration value="16777216"/>"#,
    );
    bad(&enumeration, "<r>16777217.000000001</r>");
}

// ============================================================================
// Collapse whitespace before checking BuiltIn::NmTokens on compile-time facets
// ============================================================================

#[test]
fn cor113_nmtokens_compile_time_facet_collapses_whitespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:NMTOKENS">
            <xs:enumeration value="  alpha   beta&#10;gamma  "/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<r>alpha beta gamma</r>");
    ok(
        &schema.replace("&#10;", "&#x09;"),
        "<r>alpha beta gamma</r>",
    );
    ok(schema, "<r>  alpha\tbeta  gamma </r>");
    bad(schema, "<r>alpha beta</r>");
}

// ============================================================================
// Treat maxOccurs="0" particles as empty in group_is_empty and streaming Frame::finish
// ============================================================================

#[test]
fn cor114_max_occurs_zero_treated_as_empty_in_dom_and_streaming() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="never" type="xs:string" minOccurs="0" maxOccurs="0"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<root/>");
    bad(schema, "<root>   </root>");
    // Element-only empty content must reject character content, including non-whitespace text.
    bad(schema, "<root>text</root>");

    let streaming = compile_streaming_str(schema, |_| None).expect("streaming schema");
    assert!(
        streaming
            .validate_reader(StringEventReader::from_str("<root/>"))
            .expect("streaming assessment")
            .is_valid()
    );
    assert!(
        !streaming
            .validate_reader(StringEventReader::from_str("<root>text</root>"))
            .expect("streaming assessment")
            .is_valid(),
        "streaming must reject character content in maxOccurs='0' empty element"
    );
    assert!(
        !streaming
            .validate_reader(StringEventReader::from_str("<root>   </root>"))
            .expect("streaming assessment")
            .is_valid()
    );
}

// ============================================================================
// Advance count to min_occurs on empty matches of nullable repeatable groups
// ============================================================================

#[test]
fn cor115_nullable_repeatable_group_satisfies_min_occurs_on_empty_match() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:sequence minOccurs="3" maxOccurs="5">
            <xs:element name="a" type="xs:string" minOccurs="0"/>
          </xs:sequence>
          <xs:element name="end" type="xs:string"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // 0, 1, 2, or 3 <a>s all satisfy minOccurs="3" because each remaining iteration matches empty!
    ok(schema, "<root><end/></root>");
    ok(schema, "<root><a/><end/></root>");
    ok(schema, "<root><a/><a/><end/></root>");
    ok(schema, "<root><a/><a/><a/><end/></root>");
    bad(schema, "<root><a/><a/><a/><a/><a/><a/><end/></root>");
    let open = schema.replace(
        "<xs:complexType><xs:sequence>",
        r#"<xs:complexType>
           <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
           <xs:sequence>"#,
    );
    ok(&open, "<root><end/></root>");
}

// ============================================================================
// Report xs:anyType (1.0 & 1.1) and xs:error (1.1 only) as available in vc_qname_is
// ============================================================================

#[test]
fn cor116_vc_type_available_reports_anytype_and_error() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                               xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning">
      <xs:element name="a" type="xs:string" vc:typeAvailable="xs:anyType"/>
      <xs:element name="e" type="xs:string" vc:typeAvailable="xs:error"/>
      <xs:element name="notAny" type="xs:string" vc:typeUnavailable="xs:anyType"/>
      <xs:element name="notError" type="xs:string" vc:typeUnavailable="xs:error"/>
    </xs:schema>"#;
    // In XSD 1.1, both xs:anyType and xs:error are available.
    ok(schema, "<a>ok</a>");
    ok(schema, "<e>ok</e>");
    bad(schema, "<notAny/>");
    bad(schema, "<notError/>");

    // In XSD 1.0, xs:anyType is available, while xs:error is NOT available (element <e> omitted).
    let opts10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let compiled10 = compile_str_with_options(schema, |_| None, &opts10).expect("1.0 schema");
    let doc_a = Document::parse(StringEventReader::from_str("<a>ok</a>")).expect("doc");
    assert!(compiled10.validate(&doc_a).expect("validate").is_valid());
    let doc_e = Document::parse(StringEventReader::from_str("<e>ok</e>")).expect("doc");
    assert!(
        !compiled10.validate(&doc_e).expect("validate").is_valid(),
        "xs:error must NOT be reported available in XSD 1.0"
    );
    let doc_not_any = Document::parse(StringEventReader::from_str("<notAny/>")).expect("doc");
    assert!(
        !compiled10
            .validate(&doc_not_any)
            .expect("validate")
            .is_valid()
    );
    let doc_not_error = Document::parse(StringEventReader::from_str("<notError/>")).expect("doc");
    assert!(
        compiled10
            .validate(&doc_not_error)
            .expect("validate")
            .is_valid()
    );
}

// ============================================================================
// `+`-prefixed / overflowing occurrence counts & > usize::MAX length facets
// ============================================================================

#[test]
fn cor117_plus_prefixed_overflowing_occurs_and_huge_length_facets() {
    // 1. `+`-prefixed overflowing maxOccurs with minOccurs > maxOccurs (or huge minOccurs) must
    //    not silently pass as valid when minOccurs > maxOccurs.
    let bad_occurs = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="a" type="xs:string"
                      minOccurs="+99999999999999999999"
                      maxOccurs="+99999999999999999998"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_str(bad_occurs, |_| None).is_err(),
        "overflowing minOccurs > maxOccurs with leading '+' must be rejected"
    );

    // 2. Huge minLength (> usize::MAX) must NOT weaken the constraint to accept short strings.
    let huge_min_length = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:minLength value="99999999999999999999999999999"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    bad(huge_min_length, "<r>short</r>");
    bad(&huge_min_length.replace("minLength", "length"), "<r/>");
    let huge_min_occurs = bad_occurs
        .replace("+99999999999999999999", "+5000000000")
        .replace("+99999999999999999998", "unbounded");
    bad(&huge_min_occurs, "<root><a/></root>");
}

// ============================================================================
// Resolve type namespace before rejecting direct xs:NOTATION use
// ============================================================================

#[test]
fn cor118_user_type_named_notation_is_allowed_while_xs_notation_is_rejected() {
    let user_notation = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                      targetNamespace="urn:u" xmlns:u="urn:u"
                                      elementFormDefault="qualified">
      <xs:simpleType name="NOTATION">
        <xs:restriction base="xs:string"/>
      </xs:simpleType>
      <xs:element name="r" type="u:NOTATION"/>
    </xs:schema>"#;
    ok(user_notation, "<r xmlns='urn:u'>hello</r>");

    let xs_notation = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r" type="xs:NOTATION"/>
    </xs:schema>"#;
    assert!(
        compile_str(xs_notation, |_| None).is_err(),
        "direct use of xs:NOTATION must still be rejected"
    );
}

// ============================================================================
// Accept valid character-class subtraction `[a--[b]]` in XSD regex
// ============================================================================

#[test]
fn cor119_regex_accepts_character_class_subtraction_with_literal_hyphen() {
    // `[a--[b]]` is character class `[a-]` (i.e. 'a' or '-') minus `[b]`.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:pattern value="[a--[b]]"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<r>a</r>");
    ok(schema, "<r>-</r>");
    bad(schema, "<r>b</r>");
}

// ============================================================================
// Streaming validator unbounded element count does not overflow
// ============================================================================

#[test]
fn cor122_streaming_unbounded_sequence_validates_many_items() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="item" type="xs:int" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let streaming = compile_streaming_str(schema, |_| None).expect("streaming");
    let mut xml = String::from("<root>");
    for i in 0..256 {
        write!(xml, "<item>{i}</item>").expect("write item fixture");
    }
    xml.push_str("</root>");
    assert!(
        streaming
            .validate_reader(StringEventReader::from_str(&xml))
            .expect("streaming assessment")
            .is_valid()
    );
}
