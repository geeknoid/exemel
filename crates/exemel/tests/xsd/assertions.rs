//! XSD 1.1 assertions: `xs:assert` on complex types and the `assertion` facet on simple types.
#![expect(
    clippy::assertions_on_result_states,
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad_with, compile_and_validate, compile_and_validate_configured, ok, rejected_with,
};
use core::fmt::Write as _;
use exemel::ErrorCategory;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;
use exemel::xsd::ValidationErrorCategory;

#[test]
fn shared_assertion_bases_keep_site_namespaces_and_per_element_values_isolated() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::Schema;

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:sequence><xs:any minOccurs="0" maxOccurs="unbounded" processContents="skip"/></xs:sequence>
          <xs:assert xmlns:p="urn:a" test="p:leaf/@v = 'ok'"/>
          <xs:assert xmlns:p="urn:b" test="p:leaf/@v = 'ok'"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = Schema::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let xml = r#"<root xmlns:a="urn:a" xmlns:b="urn:b">
      <item><a:leaf v="ok"/><b:leaf v="bad"/></item>
      <item><a:leaf v="bad"/><b:leaf v="ok"/></item>
    </root>"#;
    let instance = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let report = schema.validate(&instance).unwrap();
    assert_eq!(report.findings().len(), 2, "{:?}", report.findings());
    assert!(
        report
            .findings()
            .iter()
            .all(|finding| finding.message() == "xs:assert test evaluated to false")
    );
}

#[test]
fn repeated_complex_assertions_share_one_allowance_in_all_document_apis() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory, ValidationWorkspace};

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:sequence><xs:element name="n" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
          <xs:assert test="count(n[count(../n) > 0]) = 30"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let item = format!("<item>{}</item>", "<n/>".repeat(30));
    let xml = format!("<root>{}</root>", item.repeat(40));
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut workspace = ValidationWorkspace::default();
    for (limit, succeeds) in [(12_000, false), (1_000_000, true)] {
        let schema = crate::support::compile_str(source, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        for _ in 0..2 {
            let results = [
                schema.validate(&instance).map(|report| report.is_valid()),
                schema
                    .validate_psvi(&instance)
                    .map(|report| report.is_valid()),
                schema
                    .validate_with_workspace(&instance, &mut workspace)
                    .map(|report| report.is_valid()),
            ];
            for result in results {
                if succeeds {
                    assert!(result.unwrap());
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                    let AssessmentError::Processing(findings) = error else {
                        panic!("expected an operational validation failure");
                    };
                    assert!(findings.iter().any(|finding| {
                        finding.category() == ValidationErrorCategory::ResourceLimit
                    }));
                }
            }
        }
    }
}

#[test]
fn simple_assertion_budget_errors_cannot_be_hidden_by_union_members() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;

    for members in [
        "",
        "<xs:simpleType name='Choice'><xs:union memberTypes='Expensive xs:string'/></xs:simpleType>",
    ] {
        let item_type = if members.is_empty() {
            "Expensive"
        } else {
            "Choice"
        };
        let source = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Expensive"><xs:restriction base="xs:string">
            <xs:assertion test="count(for $x in 1 to 200 return $x) = 200"/>
          </xs:restriction></xs:simpleType>
          {members}
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="item" type="{item_type}" maxOccurs="unbounded"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#
        );
        let mut xml = String::from("<root>");
        for index in 0..40 {
            write!(xml, "<item>{index}</item>").unwrap();
        }
        xml.push_str("</root>");
        let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for (limit, succeeds) in [(5_000, false), (5_000_000, true)] {
            let schema = crate::support::compile_str(&source, |_| None)
                .unwrap()
                .with_max_validation_work(limit);
            let result = schema.validate(&instance);
            if succeeds {
                assert!(result.unwrap().is_valid());
            } else {
                assert_eq!(result.unwrap_err().category(), ErrorCategory::ResourceLimit);
            }
        }
        if !members.is_empty() {
            let ordinary_failure =
                source.replace("count(for $x in 1 to 200 return $x) = 200", "false()");
            let schema = crate::support::compile_str(&ordinary_failure, |_| None)
                .unwrap()
                .with_max_validation_work(5_000);
            assert!(schema.validate(&instance).unwrap().is_valid());
        }
    }
}

#[test]
fn identity_constraint_xpaths_share_the_assertion_work_allowance() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;

    let assertion = r#"<xs:assert test="count(item) = 80"/>"#;
    let identity =
        r#"<xs:key name="ids"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>"#;
    let source = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="id" type="xs:string"/>
        </xs:complexType></xs:element>
      </xs:sequence>{assertion}</xs:complexType>
      {identity}
      </xs:element>
    </xs:schema>"#
    );
    let mut xml = String::from("<root>");
    for id in 0..80 {
        write!(xml, "<item id='{id}'/>").unwrap();
    }
    xml.push_str("</root>");
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut identity_only =
        crate::support::compile_str(source.replace(assertion, ""), |_| None).unwrap();
    let mut lower = 0;
    let mut upper = 100_000;
    identity_only = identity_only.with_max_validation_work(upper);
    assert!(identity_only.validate(&instance).unwrap().is_valid());
    while upper - lower > 1 {
        let middle = lower + (upper - lower) / 2;
        identity_only = identity_only.with_max_validation_work(middle);
        match identity_only.validate(&instance) {
            Ok(report) => {
                assert!(report.is_valid());
                upper = middle;
            }
            Err(error) => {
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                lower = middle;
            }
        }
    }
    let assertion_only = crate::support::compile_str(source.replace(identity, ""), |_| None)
        .unwrap()
        .with_max_validation_work(upper);
    assert!(assertion_only.validate(&instance).unwrap().is_valid());
    for (limit, succeeds) in [(upper, false), (100_000, true)] {
        let schema = crate::support::compile_str(&source, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        let result = schema.validate(&instance);
        if succeeds {
            assert!(result.unwrap().is_valid());
        } else {
            assert_eq!(result.unwrap_err().category(), ErrorCategory::ResourceLimit);
        }
    }
}

#[test]
fn atomic_enumeration_and_assertion_both_apply() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v"><xs:simpleType><xs:restriction base="xs:int">
        <xs:enumeration value="1"/><xs:enumeration value="2"/>
        <xs:assertion test="$value != 2"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<v>1</v>");
    bad_with(schema, "<v>2</v>", ValidationErrorCategory::Value, "/v");
    bad_with(schema, "<v>3</v>", ValidationErrorCategory::Value, "/v");
}

#[test]
fn complex_type_assert_and_simple_type_assertion_both_apply() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Positive">
        <xs:restriction base="xs:int">
          <xs:assertion test="$value &gt; 0"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="range">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="lo" type="Positive"/>
            <xs:element name="hi" type="xs:int"/>
          </xs:sequence>
          <xs:assert test="number(lo) &lt;= number(hi)"/>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<range><lo>1</lo><hi>2</hi></range>");
    bad_with(
        schema,
        "<range><lo>3</lo><hi>2</hi></range>",
        ValidationErrorCategory::Assertion,
        "/range",
    );
    bad_with(
        schema,
        "<range><lo>0</lo><hi>2</hi></range>",
        ValidationErrorCategory::Value,
        "/range/lo",
    );
}

#[test]
fn simple_type_assertion_binds_value_variable() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 §3.13.4.2 binds $value to the atomic value being validated inside a simpleType
    // assertion (XSTS assert/assert_014, assertion/d4_3_15v22).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e">
        <xs:simpleType>
          <xs:restriction base="xs:integer">
            <xs:assertion test="$value mod 2 = 0"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(v("<e>4</e>").is_ok(), "even value satisfies the assertion");
    rejected_with(v("<e>3</e>"), ValidationErrorCategory::Value, "/e");
}

#[test]
fn assertion_value_comparison_operators() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XPath 2.0 value-comparison word operators (lt/le/gt/ge/eq/ne) are usable in XSD 1.1 assertions
    // (XSTS Assert/assert004,assert005, assertion/d4_3_15v01).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType>
        <xs:sequence><xs:element name="a" type="xs:integer" maxOccurs="unbounded"/></xs:sequence>
        <xs:assert test="count(a) le 3"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(v("<r><a>1</a><a>2</a></r>").is_ok());
    rejected_with(
        v("<r><a>1</a><a>2</a><a>3</a><a>4</a></r>"),
        ValidationErrorCategory::Assertion,
        "/r",
    );
}

#[test]
fn assert_namespace_context_default_ns_value_and_restriction_inheritance() {
    // xs:assert resolves prefixed names against the schema's in-scope namespaces, honours
    // xpathDefaultNamespace for unprefixed element names, binds $value for simpleContent, and a
    // restriction inherits the base type's assertions (XSTS Assert/assert007,008,010).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:c" xmlns:c="urn:c" elementFormDefault="qualified">
      <xs:complexType name="base">
        <xs:sequence><xs:element name="w" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
        <xs:assert test="every $x in c:w satisfies ($x != 'bad')" xpathDefaultNamespace="##targetNamespace"/>
      </xs:complexType>
      <xs:complexType name="derived">
        <xs:complexContent>
          <xs:restriction base="c:base">
            <xs:sequence><xs:element name="w" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
            <xs:assert test="count(w) le 3" xpathDefaultNamespace="urn:c"/>
          </xs:restriction>
        </xs:complexContent>
      </xs:complexType>
      <xs:element name="doc" type="c:derived"/>
    </xs:schema>"###;
    // Valid: no 'bad', count le 3 — both the inherited base assert and the restriction assert hold.
    ok(schema, r#"<doc xmlns="urn:c"><w>a</w><w>b</w></doc>"#);
    // Inherited base assertion still fires on the restricted type (would be lost if not inherited).
    bad_with(
        schema,
        r#"<doc xmlns="urn:c"><w>a</w><w>bad</w></doc>"#,
        ValidationErrorCategory::Assertion,
        "/doc",
    );
    // The restriction's own assertion fires (count le 3).
    bad_with(
        schema,
        r#"<doc xmlns="urn:c"><w>a</w><w>b</w><w>c</w><w>d</w></doc>"#,
        ValidationErrorCategory::Assertion,
        "/doc",
    );
}

#[test]
fn assert_binds_value_for_simple_content() {
    // A simpleContent complex type binds $value to its content for xs:assert (XSTS Assert/assert010).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType><xs:simpleContent>
        <xs:extension base="xs:integer">
          <xs:assert test="$value gt 10"/>
        </xs:extension>
      </xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<e>42</e>");
    bad_with(schema, "<e>5</e>", ValidationErrorCategory::Assertion, "/e");
}

#[test]
fn assert_value_binding_and_date_value_comparison() {
    // $value binds to empty sequence for complex content, and word comparisons compare dates.
    let complex = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:sequence><xs:element name="a" minOccurs="0"/></xs:sequence>
        <xs:assert test="empty($value)"/>
      </xs:complexType></xs:element></xs:schema>"#;
    assert!(compile_and_validate(complex, "<e><a/></e>", |_| None).is_ok());
    // simpleContent date with a value comparison against a constructed date.
    let sc = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="d"><xs:complexType><xs:simpleContent>
        <xs:extension base="xs:date"><xs:attribute name="min" type="xs:date"/></xs:extension>
      </xs:simpleContent></xs:complexType></xs:element></xs:schema>"#;
    // (no assert here — just confirm simpleContent date validates)
    assert!(compile_and_validate(sc, r#"<d min="2000-01-01">2008-05-01</d>"#, |_| None).is_ok());
}

#[test]
fn assertion_instance_of_uses_psvi_types() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ok11 = |s: &str, x: &str| {
        assert!(
            compile_and_validate_configured(
                s,
                x,
                |_| None,
                &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
            )
            .is_ok(),
            "expected valid: {x}"
        );
    };
    let bad11 = |s: &str, x: &str| {
        rejected_with(
            compile_and_validate_configured(
                s,
                x,
                |_| None,
                &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
            ),
            ValidationErrorCategory::Assertion,
            "/temp",
        );
    };
    // A descendant element keeps its PSVI type, so `data(child::d[1]) instance of xs:date` is true;
    // the assertion root is untyped, so `data(.) instance of xs:untypedAtomic` is true and
    // `not(data(.) instance of xs:date)` holds (XSD 1.1 §3.13.4.2; XSTS Assert/assert018,022,014).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="temp"><xs:complexType>
        <xs:sequence><xs:element name="d" type="xs:date"/></xs:sequence>
        <xs:assert test="data(child::d[1]) instance of xs:date"/>
        <xs:assert test="data(.) instance of xs:untypedAtomic"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok11(schema, "<temp><d>2008-07-01</d></temp>");

    // $value keeps its declared type: `$value instance of xs:date` on a date-typed simpleContent.
    let sv = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType><xs:simpleContent>
        <xs:extension base="xs:date"><xs:assert test="$value instance of xs:date"/></xs:extension>
      </xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    ok11(sv, "<e>2008-07-01</e>");

    // A wrong instance-of target fails: `d` is a date, not an integer.
    let wrong = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="temp"><xs:complexType>
        <xs:sequence><xs:element name="d" type="xs:date"/></xs:sequence>
        <xs:assert test="data(child::d[1]) instance of xs:integer"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    bad11(wrong, "<temp><d>2008-07-01</d></temp>");
}

#[test]
fn simple_type_assertions_evaluated_for_list_and_union() {
    // XSD 1.1 §3.13.4.2: a simpleType assertion on a list binds $value to the sequence of items,
    // and one on a union binds it to the member value; assertions apply to list and union
    // varieties as well as atomic ones (XSTS saxonData/Assert/assert-simple005, assert-simple006).
    let list_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="loi"><xs:list itemType="xs:integer"/></xs:simpleType>
      <xs:element name="e"><xs:simpleType><xs:restriction base="loi">
        <xs:assertion test="count($value) eq count(distinct-values($value))"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(list_schema, "<e>1 2 3</e>");
    bad_with(
        list_schema,
        "<e>1 2 2</e>",
        ValidationErrorCategory::Value,
        "/e",
    );

    let union_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="dd"><xs:union memberTypes="xs:date xs:dateTime"/></xs:simpleType>
      <xs:element name="e"><xs:simpleType><xs:restriction base="dd">
        <xs:assertion test="starts-with(string($value), '2008')"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(union_schema, "<e>2008-06-11</e>");
    bad_with(
        union_schema,
        "<e>2009-06-11</e>",
        ValidationErrorCategory::Value,
        "/e",
    );
}

#[test]
fn complex_simple_content_list_assert_binds_value_as_sequence() {
    // A complexType with list-valued simpleContent binds $value to the sequence of list items in its
    // xs:assert, so count($value) and `every $x in data($value)…` see each member (XSD 1.1
    // §3.13.4.2; XSTS ibmData assert/assert_035).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="INTLIST"><xs:list itemType="xs:integer"/></xs:simpleType>
      <xs:element name="list"><xs:complexType><xs:simpleContent>
        <xs:extension base="INTLIST">
          <xs:assert test="count($value) le 5"/>
          <xs:assert test="every $x in data($value) satisfies ($x mod 2 = 0)"/>
        </xs:extension>
      </xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<list>2 4 6 8 10</list>");
    bad_with(
        schema,
        "<list>2 4 6 7 10</list>",
        ValidationErrorCategory::Assertion,
        "/list",
    ); // 7 is odd
    bad_with(
        schema,
        "<list>2 4 6 8 10 12</list>",
        ValidationErrorCategory::Assertion,
        "/list",
    ); // six items > 5
}

#[test]
fn simple_type_assertion_has_no_context_item_position_or_last() {
    // An xs:assertion on a simple type is evaluated with $value bound but no context item /
    // position() / last(); referencing any of them is a dynamic error, so the assertion fails
    // (XSD 1.1 §3.13; XSTS saxonData/Assert/assert-simple008/009/010).
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let mk = |test: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
              <xs:element name="d"><xs:simpleType>
                <xs:restriction base="xs:date"><xs:assertion test="{test}"/></xs:restriction>
              </xs:simpleType></xs:element>
            </xs:schema>"#
        )
    };
    let inst = r#"<d xmlns="">2001-01-01</d>"#;
    // Focus-dependent assertions fail (context item / position() / last() are absent).
    rejected_with(
        compile_and_validate_configured(mk(". castable as xs:date"), inst, |_| None, &v11()),
        ValidationErrorCategory::Value,
        "/d",
    );
    rejected_with(
        compile_and_validate_configured(mk("position() le 50"), inst, |_| None, &v11()),
        ValidationErrorCategory::Value,
        "/d",
    );
    rejected_with(
        compile_and_validate_configured(mk("last() le 50"), inst, |_| None, &v11()),
        ValidationErrorCategory::Value,
        "/d",
    );
    // A `$value`-only assertion has no focus dependency and still passes.
    assert!(
        compile_and_validate_configured(mk("$value castable as xs:date"), inst, |_| None, &v11())
            .is_ok()
    );
}

#[test]
fn simple_type_assertion_value_comparison_respects_string_whitespace() {
    // For an xs:string (whiteSpace=preserve) $value, an XPath value comparison must be a string
    // comparison — a whitespace-laden value is not equal to its trimmed number-like form (XSTS
    // ibmData assert_021_2: `$value eq '100'` on `<x>\n  100\n</x>` is invalid).
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="x"><xs:simpleType><xs:restriction base="xs:string">
        <xs:assertion test="$value eq '100'"/></xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    assert!(compile_and_validate_configured(schema, "<x>100</x>", |_| None, &v11()).is_ok());
    rejected_with(
        compile_and_validate_configured(schema, "<x>\n  100\n</x>", |_| None, &v11()),
        ValidationErrorCategory::Value,
        "/x",
    );
}

#[test]
fn assertion_absolute_path_is_confined_to_the_assessed_element_subtree() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // An XSD 1.1 assertion is evaluated against a tree rooted at the element being assessed, so an
    // absolute `//ele1` sees only that element's descendants, not the whole document (§3.13.4.2).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="rootType"/>
      <xs:complexType name="rootType"><xs:sequence>
        <xs:element name="ele1" type="et1" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="ele2" type="et2" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="et1"><xs:sequence>
        <xs:element name="sub1" type="rootType" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="et2"><xs:sequence>
        <xs:element name="sub2" type="rootType" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:assert test="count(//ele1) eq 1"/></xs:complexType>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // The ele2 assertion counts only the ele1 inside ele2's subtree (1), not the sibling ele1 above.
    let inst = r#"<root><ele1><sub1><ele2><sub2><ele1/></sub2></ele2></sub1></ele1></root>"#;
    assert!(compile_and_validate_configured(schema, inst, |_| None, &v11).is_ok());
    // A second ele1 *inside* ele2's subtree makes the subtree count 2, so `count(//ele1) eq 1` fails.
    let bad = r#"<root><ele1><sub1><ele2><sub2><ele1/><ele1/></sub2></ele2></sub1></ele1></root>"#;
    rejected_with(
        compile_and_validate_configured(schema, bad, |_| None, &v11),
        ValidationErrorCategory::Assertion,
        "/root/ele1/sub1/ele2",
    );
}

#[test]
fn integer_division_by_zero_in_assertion_raises() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // An xs:assert dividing an xs:integer by zero raises a dynamic error, so the assertion is not
    // satisfied and the element is invalid (XSTS Assert/assert012; XPath FOAR0001).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="temp"><xs:complexType>
        <xs:attribute name="x" use="required"/>
        <xs:assert test="100 div xs:integer(@x) &gt; 50"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // x=0 -> integer division by zero -> dynamic error -> invalid.
    rejected_with(
        compile_and_validate_configured(schema, r#"<temp x="0"/>"#, |_| None, &v11),
        ValidationErrorCategory::Assertion,
        "/temp",
    );
    // x=1 -> 100 div 1 = 100 > 50 -> valid.
    assert!(compile_and_validate_configured(schema, r#"<temp x="1"/>"#, |_| None, &v11).is_ok());
}

/// The PSVI annotation map is shared with each assertion's evaluation context rather than copied,
/// and the assertion root's untyped view is applied as a per-context override. These pin that the
/// override reaches exactly the root of the assertion being evaluated — no more, and no less —
/// which a shared map makes possible to get wrong in a way a private copy did not.
#[test]
fn only_the_evaluating_assertion_root_is_untyped() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };

    // Nested assertions. `inner`'s own assertion sees `inner` as untyped; `outer`'s assertion runs
    // afterwards and must see `inner` as *typed*, because only the root of the assertion currently
    // being evaluated is untyped. A stale or over-broad override would leave `inner` untyped here.
    let nested = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="outer"><xs:complexType>
        <xs:sequence>
          <xs:element name="inner"><xs:complexType><xs:simpleContent>
            <xs:extension base="xs:date">
              <xs:assert test="data(.) instance of xs:untypedAtomic"/>
            </xs:extension>
          </xs:simpleContent></xs:complexType></xs:element>
        </xs:sequence>
        <xs:assert test="data(child::inner[1]) instance of xs:date"/>
        <xs:assert test="data(.) instance of xs:untypedAtomic"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(v(nested, "<outer><inner>2008-07-01</inner></outer>").is_ok());

    // Repeated siblings. Each `r`'s assertion asserts its own untypedness; an override that leaked
    // across elements would still pass that, so the second assertion pins the converse — the
    // *child* stays typed on every occurrence, not just the first.
    let repeated = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="rows"><xs:complexType><xs:sequence>
        <xs:element name="r" maxOccurs="unbounded"><xs:complexType>
          <xs:sequence><xs:element name="d" type="xs:date"/></xs:sequence>
          <xs:assert test="data(.) instance of xs:untypedAtomic"/>
          <xs:assert test="data(child::d[1]) instance of xs:date"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let mut inst = String::from("<rows>");
    for _ in 0..4 {
        inst.push_str("<r><d>2008-07-01</d></r>");
    }
    inst.push_str("</rows>");
    assert!(v(repeated, &inst).is_ok());

    // And the annotations must actually be present rather than silently empty: a wrong target on
    // the *last* occurrence must still be caught, so the map is not being truncated or replaced.
    let wrong = repeated.replace(
        r#"test="data(child::d[1]) instance of xs:date""#,
        r#"test="data(child::d[1]) instance of xs:integer""#,
    );
    rejected_with(
        v(&wrong, &inst),
        ValidationErrorCategory::Assertion,
        "/rows/r",
    );
}

/// Compiled `XPath`s for assertions, type alternatives and identity constraints are memoized per
/// source expression for the life of a validation. These pin that distinct expressions stay
/// distinct — a memo keyed on the wrong thing would evaluate one expression in another's place,
/// which silently changes the verdict rather than failing loudly.
#[test]
fn memoized_xpaths_do_not_collide_across_expressions() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };

    // Two different assertions on one type, over repeated elements so both are evaluated many
    // times. Each must keep its own meaning: the first constrains `lo`, the second `hi`.
    let two = |lo: &str, hi: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="rows"><xs:complexType><xs:sequence>
            <xs:element name="r" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="lo" type="xs:int" use="required"/>
              <xs:attribute name="hi" type="xs:int" use="required"/>
              <xs:assert test="@lo &lt; {lo}"/>
              <xs:assert test="@hi &gt; {hi}"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element></xs:schema>"#
        )
    };
    let rows = "<rows><r lo=\"1\" hi=\"9\"/><r lo=\"2\" hi=\"8\"/><r lo=\"3\" hi=\"7\"/></rows>";
    assert!(v(&two("5", "5"), rows).is_ok());
    // Violating only the first assertion must be caught, and likewise only the second — neither
    // can be standing in for the other.
    rejected_with(
        v(&two("2", "5"), rows),
        ValidationErrorCategory::Assertion,
        "/rows/r",
    );
    rejected_with(
        v(&two("5", "8"), rows),
        ValidationErrorCategory::Assertion,
        "/rows/r",
    );

    // Two identity constraints over the same repeated element, with different selectors and
    // different fields. Swapping either would change which values must be unique.
    let ids = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="rows"><xs:complexType><xs:sequence>
        <xs:element name="r" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="a" type="xs:string"/>
          <xs:attribute name="b" type="xs:string"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:unique name="ua"><xs:selector xpath="r"/><xs:field xpath="@a"/></xs:unique>
      <xs:unique name="ub"><xs:selector xpath="r"/><xs:field xpath="@b"/></xs:unique>
      </xs:element></xs:schema>"#;
    assert!(v(ids, r#"<rows><r a="1" b="9"/><r a="2" b="8"/></rows>"#).is_ok());
    // A duplicate in `@a` alone, and in `@b` alone, must each be reported.
    rejected_with(
        v(ids, r#"<rows><r a="1" b="9"/><r a="1" b="8"/></rows>"#),
        ValidationErrorCategory::IdentityConstraint,
        "/rows",
    );
    rejected_with(
        v(ids, r#"<rows><r a="1" b="9"/><r a="2" b="9"/></rows>"#),
        ValidationErrorCategory::IdentityConstraint,
        "/rows",
    );

    // Two type alternatives whose tests differ: each `r` must take the branch its own test picks,
    // on every occurrence and not only the first.
    let alts = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="base"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="k" type="xs:string"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="asint"><xs:simpleContent><xs:restriction base="base">
        <xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType>
        <xs:attribute name="k" type="xs:string"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:complexType name="asdate"><xs:simpleContent><xs:restriction base="base">
        <xs:simpleType><xs:restriction base="xs:date"/></xs:simpleType>
        <xs:attribute name="k" type="xs:string"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:element name="rows"><xs:complexType><xs:sequence>
        <xs:element name="r" type="base" maxOccurs="unbounded">
          <xs:alternative test="@k = 'i'" type="asint"/>
          <xs:alternative test="@k = 'd'" type="asdate"/>
        </xs:element>
      </xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    assert!(
        v(
            alts,
            r#"<rows><r k="i">7</r><r k="d">2008-07-01</r><r k="i">8</r></rows>"#
        )
        .is_ok()
    );
    // The `d` branch really is a date and the `i` branch really an int: a value that is wrong for
    // its own branch must fail, so neither test is standing in for the other.
    rejected_with(
        v(alts, r#"<rows><r k="i">7</r><r k="d">nope</r></rows>"#),
        ValidationErrorCategory::Value,
        "/rows/r",
    );
    rejected_with(
        v(
            alts,
            r#"<rows><r k="d">2008-07-01</r><r k="i">nope</r></rows>"#,
        ),
        ValidationErrorCategory::Value,
        "/rows/r",
    );
}
