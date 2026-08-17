//! Validation findings: `ValidationErrors`, error kinds and categories, positions, and rendering.
#![expect(
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{ORDER_SCHEMA, TestXsdError, compile_and_validate, ok};
#[cfg(feature = "std")]
use exemel::ErrorCategory;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "serde")]
use exemel::xsd::Schema;
use exemel::xsd::{ValidationErrorCategory, ValidationErrorKind};
use std::error::Error;

#[test]
fn display_renders_one_message_per_line() {
    let errors = match compile_and_validate(
        ORDER_SCHEMA,
        "<order><id>bad</id><item><sku>x</sku><qty>bad</qty></item></order>",
        |_| None,
    )
    .unwrap_err()
    {
        TestXsdError::Invalid(errors) => errors,
        other => panic!("expected validation findings, got {other:?}"),
    };
    let rendered: Vec<_> = errors.iter().map(ToString::to_string).collect();
    assert!(errors.len() >= 2, "{errors:?}");
    assert_eq!(errors.to_string(), rendered.join("\n"));
    assert!(
        errors
            .iter()
            .any(|entry| entry.path() == Some("/order/item/qty")),
        "{errors:?}"
    );
    let entry = errors
        .as_slice()
        .iter()
        .find(|entry| entry.path() == Some("/order/id"))
        .expect("invalid id");
    assert!(entry.to_string().starts_with("/order/id: "));
    assert_ne!(entry.message(), "");
    assert_eq!(entry.kind(), ValidationErrorKind::Instance);
    assert_eq!(entry.category(), ValidationErrorCategory::Value);
    assert_eq!(entry.position(), None);
}

#[test]
fn validation_failures_expose_classification_and_position() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root" type="xs:int"/>
    </xs:schema>"#;
    let errors = match compile_and_validate(xsd, "<root>wrong</root>", |_| None).unwrap_err() {
        TestXsdError::Invalid(errors) => errors,
        other => panic!("expected invalid instance, got {other:?}"),
    };
    let entry = &errors.as_slice()[0];
    assert_eq!(entry.kind(), ValidationErrorKind::Instance);
    assert_eq!(entry.category(), ValidationErrorCategory::Value);
    assert_eq!(entry.path(), Some("/root"));
    assert_eq!(entry.position(), None);

    let error = compile_and_validate(xsd, "<root><", |_| None).unwrap_err();
    let TestXsdError::Parse(parse_error) = error else {
        panic!("expected parse error, got {error:?}")
    };
    assert!(parse_error.position().byte_offset > 0);

    let error = compile_and_validate("<not-schema/>", "<root/>", |_| None).unwrap_err();
    assert!(matches!(error, TestXsdError::Schema(_)), "{error:?}");
    #[cfg(feature = "std")]
    assert_ne!(errors.backtrace().to_string(), "");
}

#[test]
fn implements_std_error() {
    let errors =
        match compile_and_validate(xsd_for_error(), "<root>wrong</root>", |_| None).unwrap_err() {
            TestXsdError::Invalid(errors) => errors,
            other => panic!("expected validation findings, got {other:?}"),
        };

    // The point of the impl: `?` into a boxed error, and render through the trait object.
    let boxed: Box<dyn Error> = Box::new(errors);
    assert!(boxed.to_string().contains("/root: "));
    assert!(boxed.source().is_none());
}

#[test]
fn validation_findings_have_machine_readable_constraint_categories() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:sequence><xs:element name="id" type="xs:ID" maxOccurs="unbounded"/></xs:sequence>
        <xs:attribute name="required" type="xs:string" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    for (xml, category) in [
        ("<other/>", ValidationErrorCategory::MissingDeclaration),
        (
            "<root><id>a</id></root>",
            ValidationErrorCategory::Attribute,
        ),
        (
            r#"<root required="yes"/>"#,
            ValidationErrorCategory::ContentModel,
        ),
        (
            r#"<root required="yes"><id>1</id></root>"#,
            ValidationErrorCategory::Value,
        ),
        (
            r#"<root required="yes"><id>a</id><id>a</id></root>"#,
            ValidationErrorCategory::IdentityConstraint,
        ),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        let findings = schema
            .validate(&doc)
            .expect("assessment completed")
            .into_result()
            .unwrap_err();
        assert!(
            findings
                .iter()
                .any(|finding| finding.category() == category),
            "{xml}: {findings:?}"
        );
        assert!(findings.iter().all(|finding| finding.position().is_none()));
    }
}

fn xsd_for_error() -> &'static str {
    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root" type="xs:int"/></xs:schema>"#
}

fn rejection_message(schema: &str, xml: &str) -> String {
    let err = compile_and_validate(schema, xml, |_| None).expect_err("expected invalid");
    err.to_string()
}

#[test]
fn reports_assertion_alternative_identity_and_content_errors() {
    let assertions = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="BadAssert">
        <xs:assert test="["/>
      </xs:complexType>
      <xs:complexType name="FalseAssert">
        <xs:assert test="false()"/>
      </xs:complexType>
      <xs:element name="a" type="BadAssert"/>
      <xs:element name="f" type="FalseAssert"/>
    </xs:schema>"#;
    assert!(rejection_message(assertions, "<a/>").contains("invalid xs:assert"));
    assert!(rejection_message(assertions, "<f/>").contains("evaluated to false"));

    // A malformed `xs:alternative` test is a syntactically invalid XPath, so the schema is rejected
    // at compile time (XSD 1.1 §3.4.3).
    let bad_alternative = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="alt" type="xs:anyType">
        <xs:alternative test="[" type="xs:string"/>
        <xs:alternative type="xs:string"/>
      </xs:element>
    </xs:schema>"#;
    assert!(rejection_message(bad_alternative, "<alt>text</alt>").contains("alternative"));

    let contents = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Empty"/>
      <xs:complexType name="OpenEmpty">
        <xs:openContent><xs:any namespace="##other" processContents="skip"/></xs:openContent>
      </xs:complexType>
      <xs:complexType name="Simple">
        <xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent>
      </xs:complexType>
      <xs:element name="empty" type="Empty"/>
      <xs:element name="open" type="OpenEmpty"/>
      <xs:element name="simple" type="Simple"/>
      <xs:element name="n" type="xs:int" fixed="5"/>
    </xs:schema>"###;
    assert!(rejection_message(contents, "<empty><child/></empty>").contains("declared empty"));
    assert!(rejection_message(contents, "<empty>text</empty>").contains("character content"));
    assert!(rejection_message(contents, "<simple><child/></simple>").contains("simple-content"));
    assert!(rejection_message(contents, "<simple>not-int</simple>").contains("valid Int"));
    assert!(rejection_message(contents, "<n>6</n>").contains("fixed value"));
    ok(contents, r#"<open xmlns:e="urn:e"><e:any/></open>"#);
    assert!(rejection_message(contents, "<open><local/></open>").contains("not allowed"));

    let identity = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:sequence>
          <xs:element name="id" type="xs:string" minOccurs="0" maxOccurs="2"/>
          <xs:element name="ref" type="xs:string" minOccurs="0"/>
        </xs:sequence></xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
        <xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="id"/></xs:key>
        <xs:unique name="u"><xs:selector xpath="row"/><xs:field xpath="id"/></xs:unique>
        <xs:keyref name="kr" refer="k"><xs:selector xpath="row"/><xs:field xpath="ref"/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    assert!(
        rejection_message(identity, "<root><row><ref>x</ref></row></root>")
            .contains("missing a field")
    );
    assert!(
        rejection_message(identity, "<root><row><id>a</id><id>b</id></row></root>")
            .contains("more than one node")
    );
    assert!(
        rejection_message(identity, "<root><row><id>a</id><ref>b</ref></row></root>")
            .contains("no matching key")
    );
}

#[test]
fn reports_attribute_wildcard_list_union_and_xsi_type_errors() {
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:simpleType name="smallList"><xs:list itemType="xs:int"/></xs:simpleType>
      <xs:simpleType name="intOrBool"><xs:union memberTypes="xs:int xs:boolean"/></xs:simpleType>
      <xs:complexType name="Base"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
      <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Base">
        <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
      </xs:extension></xs:complexContent></xs:complexType>
      <xs:complexType name="Abs" abstract="true"/>
      <xs:element name="typed" type="Base" block="extension"/>
      <xs:element name="box"><xs:complexType><xs:sequence>
        <xs:element name="nums" type="smallList"/>
        <xs:element name="pick" type="intOrBool"/>
        <xs:any namespace="##local" processContents="strict" minOccurs="0"/>
        <xs:any namespace="urn:other" processContents="lax" minOccurs="0"/>
      </xs:sequence>
      <xs:attribute name="fixed" type="xs:boolean" fixed="true"/>
      <xs:attribute name="gone" use="prohibited"/>
      </xs:complexType></xs:element>
      <xs:element name="known" type="xs:int"/>
    </xs:schema>"###;
    ok(
        schema,
        r#"<box xmlns:o="urn:other" fixed="1"><nums>1 2</nums><pick>true</pick><known>5</known><o:unknown/></box>"#,
    );
    assert!(
        rejection_message(
            schema,
            r#"<box fixed="false"><nums>1</nums><pick>1</pick></box>"#
        )
        .contains("fixed value")
    );
    assert!(
        rejection_message(
            schema,
            r#"<box gone="x"><nums>1</nums><pick>1</pick></box>"#
        )
        .contains("gone")
    );
    assert!(
        rejection_message(
            schema,
            r#"<box other="x"><nums>1</nums><pick>1</pick></box>"#
        )
        .contains("undeclared attribute")
    );
    assert!(
        rejection_message(schema, r#"<box><nums>1 x</nums><pick>1</pick></box>"#)
            .contains("valid Int")
    );
    assert!(
        rejection_message(schema, r#"<box><nums>1</nums><pick>maybe</pick></box>"#)
            .contains("any member")
    );
    assert!(
        rejection_message(
            schema,
            r#"<box><nums>1</nums><pick>1</pick><unknown/></box>"#
        )
        .contains("strict wildcard")
    );
    assert!(rejection_message(
        schema,
        r#"<typed xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Ext"><a/><b/></typed>"#,
    )
    .contains("blocked"));
    assert!(
        rejection_message(
            schema,
            r#"<typed xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Abs"/>"#,
        )
        .contains("abstract")
    );
    assert!(rejection_message(
        schema,
        r#"<typed xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:string">text</typed>"#,
    )
    .contains("not derived"));
}

#[test]
fn reports_content_model_and_schema_errors() {
    let nil_and_abstract = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="nil" type="xs:string"/>
      <xs:element name="abs" type="xs:string" abstract="true"/>
      <xs:complexType name="Base"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
      <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Base">
        <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
      </xs:extension></xs:complexContent></xs:complexType>
      <xs:element name="typed" type="Base"/>
    </xs:schema>"#;
    assert!(rejection_message(
        nil_and_abstract,
        r#"<nil xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true">text</nil>"#,
    )
    .contains("non-nillable"));
    assert!(rejection_message(nil_and_abstract, "<abs/>").contains("abstract"));
    ok(
        nil_and_abstract,
        r#"<typed xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Ext"><a/><b/></typed>"#,
    );

    let models = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:m" xmlns="urn:m" xmlns:o="urn:o" elementFormDefault="qualified">
      <xs:defaultOpenContent mode="interleave" appliesToEmpty="true"><xs:any namespace="##other" processContents="skip"/></xs:defaultOpenContent>
      <xs:element name="substHead" type="xs:string"/>
      <xs:element name="substMember" type="xs:string" substitutionGroup="substHead"/>
      <xs:element name="seq"><xs:complexType><xs:sequence>
        <xs:element name="a" type="xs:string" minOccurs="0"/>
        <xs:element name="b" type="xs:string"/>
        <xs:element ref="substHead" maxOccurs="2"/>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="choice"><xs:complexType><xs:choice>
        <xs:element name="c1" type="xs:string"/>
        <xs:element name="c2" type="xs:string"/>
      </xs:choice></xs:complexType></xs:element>
      <xs:element name="all"><xs:complexType><xs:all>
        <xs:element name="x" type="xs:string"/>
        <xs:element name="y" type="xs:string" minOccurs="0"/>
      </xs:all></xs:complexType></xs:element>
      <xs:element name="openOnly"><xs:complexType/></xs:element>
    </xs:schema>"###;
    ok(
        models,
        r#"<seq xmlns="urn:m" xmlns:o="urn:o"><o:extra/><b/><substMember/><substHead/></seq>"#,
    );
    assert!(
        rejection_message(models, r#"<seq xmlns="urn:m"><substHead/><b/></seq>"#)
            .contains("content model")
    );
    assert!(
        rejection_message(
            models,
            r#"<seq xmlns="urn:m"><b/><substHead/><substHead/><substHead/></seq>"#
        )
        .contains("more than")
    );
    assert!(
        rejection_message(models, r#"<choice xmlns="urn:m"><c1/><c2/></choice>"#)
            .contains("choice")
    );
    ok(models, r#"<all xmlns="urn:m"><y/><x/></all>"#);
    assert!(rejection_message(models, r#"<all xmlns="urn:m"><y/></all>"#).contains("fewer"));
    ok(
        models,
        r#"<openOnly xmlns="urn:m" xmlns:o="urn:o"><o:any/></openOnly>"#,
    );

    let identity_errors = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"/></xs:sequence></xs:complexType>
        <xs:unique name="badSel"><xs:selector xpath="["/><xs:field xpath="."/></xs:unique>
        <xs:unique name="badField"><xs:selector xpath="row"/><xs:field xpath="["/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let identity_msg = rejection_message(identity_errors, "<root><row/></root>");
    assert!(identity_msg.contains("selector has an invalid XPath"));
    assert!(identity_msg.contains("field has an invalid XPath"));

    let derived_simple = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Digits"><xs:restriction base="xs:string">
        <xs:pattern value="\d+"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="OneOrTwo"><xs:restriction base="Digits">
        <xs:enumeration value="1"/><xs:enumeration value="2"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="ListEnum"><xs:list itemType="xs:int"/></xs:simpleType>
      <xs:simpleType name="UnionEnum"><xs:union memberTypes="xs:int xs:boolean"/></xs:simpleType>
      <xs:element name="v"><xs:complexType><xs:sequence>
        <xs:element name="d" type="OneOrTwo"/>
        <xs:element name="l"><xs:simpleType><xs:restriction base="ListEnum">
          <xs:length value="2"/><xs:enumeration value="1 2"/><xs:pattern value="\d \d"/>
        </xs:restriction></xs:simpleType></xs:element>
        <xs:element name="u"><xs:simpleType><xs:restriction base="UnionEnum">
          <xs:enumeration value="1"/><xs:enumeration value="true"/>
        </xs:restriction></xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(derived_simple, "<v><d>1</d><l>1 2</l><u>true</u></v>");
    assert!(
        rejection_message(derived_simple, "<v><d>3</d><l>1 2</l><u>true</u></v>")
            .contains("enumerated")
    );
    assert!(
        rejection_message(derived_simple, "<v><d>x</d><l>1 2</l><u>true</u></v>")
            .contains("enumerated")
    );
    assert!(
        rejection_message(derived_simple, "<v><d>1</d><l>1</l><u>true</u></v>").contains("length")
    );
    assert!(
        rejection_message(derived_simple, "<v><d>1</d><l>1 2</l><u>false</u></v>")
            .contains("enumerated")
    );
}

#[test]
fn reports_group_ref_simple_content_and_builtin_errors() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="g"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:group>
      <xs:complexType name="WithGroup"><xs:group ref="g"/></xs:complexType>
      <xs:complexType name="WithSimple"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="code" type="xs:string"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:element name="root" type="WithGroup"/>
      <xs:element name="simple" type="WithSimple"/>
      <xs:element name="d" type="xs:date"/>
      <xs:element name="gym" type="xs:gYearMonth"/>
      <xs:element name="gmd" type="xs:gMonthDay"/>
      <xs:element name="dur" type="xs:duration"/>
    </xs:schema>"#;
    ok(schema, "<root><a>x</a></root>");
    ok(schema, r#"<simple code="c">text</simple>"#);
    ok(schema, "<d>2023-04-30+01:00</d>");
    assert_ne!(rejection_message(schema, "<gym>2026-01+0x:00</gym>"), "");
    assert_ne!(rejection_message(schema, "<gmd>--01-01+0x:00</gmd>"), "");
    assert_ne!(rejection_message(schema, "<dur>PT1.</dur>"), "");
}

#[test]
fn nonconformance_is_a_completed_assessment() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd;

    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:int"/></xs:schema>"#;
    let schema =
        xsd::Schema::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
    let invalid =
        ReadOnlyDocument::parse(StringEventReader::from_str("<r>not-an-integer</r>")).unwrap();
    let report = schema.validate(&invalid).unwrap();
    assert!(!report.is_valid());
    assert_ne!(report.findings(), []);
    let psvi = schema.validate_psvi(&invalid).unwrap();
    assert!(!psvi.is_valid());
    assert!(psvi.value().is_none());
    let checked = xsd::SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let mut events = checked.validate_events();
    let mut reader = StringEventReader::from_str("<r>not-an-integer</r>");
    while let Some(event) = reader.next_event() {
        events.push(&event.unwrap()).unwrap();
    }
    assert!(!events.finish().unwrap().is_valid());
    #[cfg(feature = "std")]
    {
        let mut bytes = checked.byte_validator();
        bytes.push(b"<r>not-an-integer</r>").unwrap();
        assert!(!bytes.finish().unwrap().is_valid());
        let mut bytes = checked.byte_validator();
        bytes.push(b"<r>not-an-integer</r>").unwrap();
        let error = bytes.push(b"<second/>").unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(bytes.finish().unwrap_err().to_string(), error.to_string());
    }
}

#[test]
#[should_panic(expected = "not an operational abort")]
fn rejection_helpers_refuse_a_resource_limit_abort() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType>
        <xs:sequence minOccurs="2" maxOccurs="40">
          <xs:element name="a" type="xs:string" maxOccurs="unbounded"/>
        </xs:sequence>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    crate::support::bad_instance(schema, &format!("<r>{}</r>", "<a/>".repeat(513)));
}

#[cfg(feature = "serde")]
#[test]
fn reports_serialize_their_validity_and_findings() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::stream::adapters::StringEventReader;
    use serde_json::json;

    let parse = |xml| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let schema = Schema::compile(parse(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:int"/></xs:schema>"#,
    ))
    .unwrap()
    .into_result()
    .unwrap();

    let valid = schema.validate_psvi(&parse("<r>7</r>")).unwrap();
    assert_eq!(
        serde_json::to_value(&valid).unwrap(),
        json!({ "valid": true, "findings": [] })
    );

    let report = schema.validate(&parse("<r>x</r>")).unwrap();
    let [finding] = report.findings() else {
        panic!("expected one finding: {:?}", report.findings());
    };
    let expected = json!({
        "kind": "Instance",
        "category": "Value",
        "position": null,
        "path": "/r",
        "message": finding.message(),
    });
    assert_eq!(
        serde_json::to_value(&report).unwrap(),
        json!({ "valid": false, "findings": [expected] })
    );
    let errors = report.into_result().unwrap_err();
    assert_eq!(serde_json::to_value(&errors).unwrap(), json!([expected]));
}

#[test]
fn validation_report_supports_iteration_slice_access_and_display() {
    use exemel::xsd::{Schema, ValidationError};

    let parse = |xml| ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let schema = Schema::compile(parse(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:int"/></xs:schema>"#,
    ))
    .unwrap()
    .into_result()
    .unwrap();

    let valid = schema.validate(&parse("<r>7</r>")).unwrap();
    assert_eq!(valid.to_string(), "valid (0 findings)");
    assert_eq!(valid.iter().count(), 0);
    let valid_slice: &[ValidationError] = valid.as_ref();
    assert_eq!(valid_slice, []);
    assert_eq!((&valid).into_iter().count(), 0);
    assert_eq!(valid.into_iter().count(), 0);

    let invalid = schema.validate(&parse("<r>bad</r>")).unwrap();
    let expected_finding = invalid.findings()[0].to_string();
    assert_eq!(
        invalid.to_string(),
        format!("invalid (1 findings)\n{expected_finding}")
    );
    assert_eq!(invalid.iter().count(), 1);
    let as_slice: &[ValidationError] = invalid.as_ref();
    assert_eq!(as_slice.len(), 1);
    assert_eq!(as_slice[0].path(), Some("/r"));
    let ref_items: Vec<_> = (&invalid).into_iter().map(ToString::to_string).collect();
    assert_eq!(ref_items, vec![expected_finding.clone()]);
    let owned_items: Vec<_> = invalid.into_iter().map(|e| e.to_string()).collect();
    assert_eq!(owned_items, vec![expected_finding]);
}
