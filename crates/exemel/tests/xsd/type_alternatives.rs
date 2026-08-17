//! XSD 1.1 conditional type assignment (`xs:alternative`).
#![expect(
    clippy::assertions_on_result_states,
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{bad, messages, ok};
use exemel::ErrorCategory;

#[test]
fn alternative_budget_exhaustion_cannot_select_a_lax_fallback() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::{AssessmentError, ValidationErrorCategory};

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:anyType">
        <xs:alternative test="count(item[count(../item) > 0]) > 0" type="xs:error"/>
        <xs:alternative type="xs:anyType"/>
      </xs:element>
    </xs:schema>"#;
    let xml = format!("<root>{}</root>", "<item/>".repeat(100));
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let small = Document::parse(StringEventReader::from_str("<root><item/></root>")).unwrap();
    let schema = crate::support::compile_str(source, |_| None)
        .unwrap()
        .with_max_validation_work(1_000);
    let error = schema.validate(&instance).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    let AssessmentError::Processing(findings) = error else {
        panic!("budget failure must remain a processing error");
    };
    assert!(findings.iter().any(|finding| {
        finding.category() == ValidationErrorCategory::ResourceLimit
            && finding.message().contains("alternative")
    }));
    let strict = schema.validate(&small).unwrap();
    assert!(!strict.is_valid());
    assert!(strict.findings().iter().any(|finding| {
        finding.category() == ValidationErrorCategory::Type
            && finding.message().contains("xs:error")
    }));
    let enough = schema.with_max_validation_work(1_000_000);
    assert!(!enough.validate(&instance).unwrap().is_valid());

    let dynamic = source.replace("count(item[count(../item) > 0]) > 0", "$missing");
    let schema = crate::support::compile_str(&dynamic, |_| None).unwrap();
    assert!(schema.validate(&instance).unwrap().is_valid());
}

#[test]
fn alternative_work_is_shared_across_repeated_elements() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:anyType" maxOccurs="unbounded">
          <xs:alternative test="count(../item) > 0" type="xs:string"/>
          <xs:alternative type="xs:anyType"/>
        </xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let xml = format!("<root>{}</root>", "<item/>".repeat(80));
    let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    for (limit, succeeds) in [(3_000, false), (100_000, true)] {
        let schema = crate::support::compile_str(source, |_| None)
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
fn conditional_type_assignment_uses_first_matching_alternative() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="NumberItem"><xs:sequence>
        <xs:element name="kind" type="xs:string"/>
        <xs:element name="n" type="xs:int"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="TextItem"><xs:sequence>
        <xs:element name="kind" type="xs:string" minOccurs="0"/>
        <xs:element name="t" type="xs:string"/>
      </xs:sequence></xs:complexType>
      <xs:element name="item" type="xs:anyType">
        <xs:alternative test="kind = 'n'" type="NumberItem"/>
        <xs:alternative type="TextItem"/>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<item><kind>n</kind><n>7</n></item>");
    ok(schema, "<item><t>hello</t></item>");
    bad(schema, "<item><kind>n</kind><n>x</n></item>");
}

#[test]
fn conditional_type_assignment_sees_inherited_attributes() {
    // XSD 1.1 attribute inheritance: an inheritable="true" attribute on an ancestor is visible as
    // @name in a descendant's conditional-type-assignment test (XSTS CTA/cta0014).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType>
        <xs:sequence><xs:element ref="event" maxOccurs="unbounded"/></xs:sequence>
      </xs:complexType></xs:element>
      <xs:element name="event"><xs:complexType>
        <xs:sequence><xs:element ref="when"/></xs:sequence>
        <xs:attribute name="kind" inheritable="true"/>
      </xs:complexType></xs:element>
      <xs:element name="when" type="xs:anySimpleType">
        <xs:alternative test="@kind='date'" type="xs:date"/>
        <xs:alternative type="xs:gYearMonth"/>
      </xs:element>
    </xs:schema>"#;
    // The inherited @kind on <event> selects xs:date for the nested <when>.
    ok(
        schema,
        r#"<doc><event kind="date"><when>2010-10-16</when></event></doc>"#,
    );
    // A value invalid for the selected xs:date is rejected.
    bad(
        schema,
        r#"<doc><event kind="date"><when>not-a-date</when></event></doc>"#,
    );
    // Without the inherited @kind, the default gYearMonth applies (a date is invalid gYearMonth).
    bad(
        schema,
        r#"<doc><event><when>2010-10-16</when></event></doc>"#,
    );
}

#[test]
fn conditional_type_assignment_inline_type_and_xs_error() {
    // An <xs:alternative> may carry an inline complexType, and a selected xs:error makes the
    // element invalid (XSTS CTA/cta0010).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="chap">
        <xs:alternative test="@lang='de'">
          <xs:complexType><xs:sequence><xs:element name="de"/></xs:sequence>
            <xs:attribute name="lang"/></xs:complexType>
        </xs:alternative>
        <xs:alternative type="xs:error"/>
      </xs:element>
    </xs:schema>"#;
    // lang='de' selects the inline type requiring a <de> child.
    ok(schema, r#"<chap lang="de"><de/></chap>"#);
    bad(schema, r#"<chap lang="de"><fr/></chap>"#);
    // No matching alternative falls to xs:error -> always invalid.
    bad(schema, r#"<chap lang="en"><de/></chap>"#);
}

#[test]
fn type_alternative_must_derive_from_declared_type() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // An alternative type not validly derived from the element's declared type is a schema error
    // (XSD 1.1 Type Alternative constraint; XSTS typeAlternatives/s3_12si03).
    assert!(
        c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:integer">
        <xs:alternative test="@k='s'" type="xs:string"/>
      </xs:element>
    </xs:schema>"#)
        .is_err()
    );
    // An alternative derived from the declared type is valid (xs:int restricts xs:integer).
    assert!(
        c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:integer">
        <xs:alternative test="@k='i'" type="xs:int"/>
      </xs:element>
    </xs:schema>"#)
        .is_ok()
    );
    // A union declared type admits its member types as alternatives (XSTS CTA/cta0014).
    assert!(
        c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="u"><xs:union memberTypes="xs:date xs:time"/></xs:simpleType>
      <xs:element name="root" type="u">
        <xs:alternative test="@k='d'" type="xs:date"/>
      </xs:element>
    </xs:schema>"#)
        .is_ok()
    );
}

#[test]
fn type_alternative_derivation_follows_inline_restriction_bases() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |base: &str| {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Small"><xs:restriction>
        <xs:simpleType><xs:restriction base="{base}"/></xs:simpleType>
      </xs:restriction></xs:simpleType>
      <xs:element name="named" type="xs:integer">
        <xs:alternative test="@k" type="Small"/>
      </xs:element>
      <xs:element name="inline" type="xs:integer">
        <xs:alternative test="@k"><xs:simpleType><xs:restriction>
          <xs:simpleType><xs:restriction base="{base}"/></xs:simpleType>
        </xs:restriction></xs:simpleType></xs:alternative>
      </xs:element>
    </xs:schema>"#
        );
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // A restriction without a `base` attribute restricts its inline simple type, so derivation
    // continues through that type to its named base.
    assert!(c11("xs:int").is_ok());
    let error = c11("xs:string").unwrap_err().to_string();
    assert!(error.contains("xs:alternative type"), "{error}");
    assert!(error.contains("xs:alternative inline type"), "{error}");
}

#[test]
fn xs_alternative_test_must_be_valid_xpath() {
    // XSD 1.1 §3.4.3: an xs:alternative/@test that is not a syntactically valid XPath expression
    // makes the schema invalid (XSTS typeAlternatives/s3_12si04, s3_12si05).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = |test: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root" type="xs:string">
            <xs:alternative test="{test}" type="xs:string"/>
          </xs:element>
        </xs:schema>"#
        )
    };
    let v11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // Uppercase AND is invalid XPath.
    assert!(v11(&schema("@x &lt; 5 AND @x &gt; 0")).is_err());
    // Unbalanced parentheses.
    assert!(v11(&schema("((7&gt;=6)")).is_err());
    // A valid expression compiles.
    assert!(v11(&schema("@x &lt; 5 and @x &gt; 0")).is_ok());
}

#[test]
fn cta_restriction_alternative_type_must_derive_from_base_alternative() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // In a complexContent restriction, an element's type-alternative selected by a given test must
    // be validly derived from the base element's alternative for the same test; widening (e.g. a
    // dateTime-based type where the base uses a dateTimeStamp-based type) is invalid (XSTS CTA/cta0043).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:complexType name="chapType"><xs:sequence>
        <xs:element name="stamp">
          <xs:alternative test="@t='dts'" type="dtsAttr"/>
        </xs:element>
      </xs:sequence></xs:complexType>
      <xs:complexType name="appendixType"><xs:complexContent><xs:restriction base="chapType"><xs:sequence>
        <xs:element name="stamp">
          <xs:alternative test="@t='dts'" type="dtAttr"/>
        </xs:element>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="dtsAttr"><xs:simpleContent><xs:extension base="xs:dateTimeStamp">
        <xs:attribute name="t" type="xs:NCName"/></xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="dtAttr"><xs:simpleContent><xs:extension base="xs:dateTime">
        <xs:attribute name="t" type="xs:NCName"/></xs:extension></xs:simpleContent></xs:complexType>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_err(),
        "widening alternative is invalid"
    );
    // If the restriction reuses the same (dateTimeStamp-based) alternative type, it is valid.
    let ok = schema.replace(
        r#"<xs:alternative test="@t='dts'" type="dtAttr"/>
        </xs:element>
      </xs:sequence></xs:restriction>"#,
        r#"<xs:alternative test="@t='dts'" type="dtsAttr"/>
        </xs:element>
      </xs:sequence></xs:restriction>"#,
    );
    assert!(
        crate::support::compile_str_with_options(&ok, |_| None, &v11).is_ok(),
        "same alternative type is valid"
    );
}

#[test]
fn cta_test_cannot_cast_to_a_complex_type() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // The target of an XPath `cast as` must be an atomic type; a CTA test that casts to a complex
    // type the schema declares is a static error (XSTS typeAlternatives/s3_12ii06).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="messageType" mixed="true">
        <xs:attribute name="kind"/>
        <xs:anyAttribute processContents="skip"/>
      </xs:complexType>
      <xs:complexType name="messageTypeString"><xs:simpleContent>
        <xs:restriction base="messageType"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction>
      </xs:simpleContent></xs:complexType>
      <xs:element name="root" type="messageType">
        <xs:alternative test="@kind cast as messageTypeString='string'" type="messageTypeString"/>
      </xs:element>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_err(),
        "cast to complex type is invalid"
    );
    // Casting to an atomic type is fine.
    let ok = schema.replace("cast as messageTypeString", "cast as xs:string");
    assert!(
        crate::support::compile_str_with_options(&ok, |_| None, &v11).is_ok(),
        "cast to atomic type is valid"
    );
}

#[test]
fn conditional_type_assignment_to_error_is_rejected_explicitly() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="value">
        <xs:alternative test="@bad = 'yes'" type="xs:error"/>
        <xs:alternative type="xs:string"/>
      </xs:element>
    </xs:schema>"#;
    let errors = messages(xsd, r#"<value bad="yes">x</value>"#);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("conditional type assignment selected xs:error"))
    );
}
