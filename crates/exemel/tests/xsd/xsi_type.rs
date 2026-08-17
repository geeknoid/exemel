//! Instance type substitution with `xsi:type`.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad_with, compile_and_validate_configured, invalid_findings, messages, ok, rejected_with,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;
use exemel::xsd::ValidationErrorCategory;

#[test]
fn same_local_xsi_types_do_not_bypass_expanded_name_derivation() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:a="urn:a" xmlns:b="urn:b" targetNamespace="urn:a">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:simpleType name="T"><xs:restriction base="xs:string">
        <xs:enumeration value="allowed"/>
      </xs:restriction></xs:simpleType>
      <xs:simpleType name="string"><xs:restriction base="xs:string">
        <xs:enumeration value="allowed"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="root" type="a:T"/>
      <xs:element name="builtinCollision" type="a:string"/>
    </xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
      <xs:simpleType name="T"><xs:restriction base="xs:string"/></xs:simpleType>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(imported.to_string())).unwrap();
    for (element, xsi_type, text, valid) in [
        ("root", "b:T", "forged", false),
        ("root", "alias:T", "allowed", true),
        ("root", "xs:nonexistent", "allowed", false),
        ("root", "missing:T", "allowed", false),
        ("builtinCollision", "xs:string", "forged", false),
        ("builtinCollision", "alias:string", "allowed", true),
    ] {
        let xml = format!(
            r#"<a:{element} xmlns:a="urn:a" xmlns:alias="urn:a"
          xmlns:b="urn:b" xmlns:xs="http://www.w3.org/2001/XMLSchema"
          xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
          xsi:type="{xsi_type}">{text}</a:{element}>"#
        );
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn same_local_cross_namespace_derivation_honors_block_and_abstract() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:a="urn:a" targetNamespace="urn:a">
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:complexType name="T"><xs:attribute name="required" use="required"/></xs:complexType>
      <xs:element name="open" type="a:T"/>
      <xs:element name="blocked" type="a:T" block="extension"/>
    </xs:schema>"#;
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:a="urn:a" targetNamespace="urn:b">
      <xs:import namespace="urn:a"/>
      <xs:complexType name="T"><xs:complexContent><xs:extension base="a:T"/></xs:complexContent></xs:complexType>
      <xs:complexType name="Abstract" abstract="true"><xs:complexContent><xs:extension base="a:T"/></xs:complexContent></xs:complexType>
    </xs:schema>"#;
    let schema = crate::support::compile_str(main, |_| Some(imported.to_string())).unwrap();
    for (element, name, valid) in [
        ("open", "T", true),
        ("blocked", "T", false),
        ("open", "Abstract", false),
    ] {
        let xml = format!(
            r#"<a:{element} xmlns:a="urn:a" xmlns:b="urn:b"
          xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="b:{name}" required="yes"/>"#
        );
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

const BLOCK_XSI: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="Base"><xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence></xs:complexType>
  <xs:complexType name="Ext">
    <xs:complexContent>
      <xs:extension base="Base"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:extension>
    </xs:complexContent>
  </xs:complexType>
  <xs:element name="e" type="Base" block="extension"/>
</xs:schema>"#;

#[test]
fn block_prevents_xsi_type_extension() {
    // xsi:type using an extension-derived type is blocked on element `e`.
    bad_with(
        BLOCK_XSI,
        r#"<e xsi:type="Ext" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><a>1</a><b>2</b></e>"#,
        ValidationErrorCategory::Type,
        "/e",
    );
}

#[test]
fn type_and_root_resolution_are_namespace_aware() {
    // A named type referenced by xsi:type must resolve in the namespace the QName names, not merely
    // by local name (the component tables are namespace-naive) — XSTS SType/st_targetNS00101m.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:a" xmlns:a="urn:a">
        <xs:simpleType name="Code"><xs:restriction base="xs:string"><xs:pattern value="[0-9]+"/></xs:restriction></xs:simpleType>
    </xs:schema>"#;
    // A document element with no declaration but a resolvable xsi:type is assessed against it.
    ok(
        schema,
        r#"<v xmlns="urn:a" xmlns:a="urn:a" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="a:Code">42</v>"#,
    );
    // The pattern is enforced through the xsi:type.
    bad_with(
        schema,
        r#"<v xmlns="urn:a" xmlns:a="urn:a" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="a:Code">no</v>"#,
        ValidationErrorCategory::Value,
        "/v",
    );
    // xsi:type="Code" with the default namespace pointing at urn:b (where no such type exists)
    // must NOT resolve to urn:a's Code by local name.
    bad_with(
        schema,
        r#"<v xmlns="urn:b" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Code">42</v>"#,
        ValidationErrorCategory::MissingDeclaration,
        "/v",
    );
}

#[test]
fn explicit_any_type_and_xsi_type_resolution() {
    // An element explicitly typed xs:anyType accepts any content (the ur-type), and an xsi:type
    // QName is collapsed before resolution (XSTS SimpleType_w3c/stZ050, ElemDecl/typeDef00601m).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="item" type="xs:anyType"/>
    </xs:schema>"#;
    ok(schema, r#"<item a="1">text <child/></item>"#);
    // xsi:type with surrounding whitespace still resolves (here to xs:int).
    ok(
        schema,
        "<item xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\"\n  xs:int\n  \">42</item>",
    );
    let bad_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="v" type="xs:int"/>
    </xs:schema>"#;
    // A whitespace-collapsed xsi:type is still type-checked: "x" is not a valid int.
    bad_with(
        bad_schema,
        "<v xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\" xs:int \">x</v>",
        ValidationErrorCategory::Value,
        "/v",
    );
}

#[test]
fn any_type_is_not_derived_from_any_simple_type() {
    // xsi:type="xs:anyType" is invalid on an xs:anySimpleType-typed element: anyType is the
    // ur-type (anySimpleType's supertype), not validly derived from it (XSTS SimpleType_w3c/stZ056).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="item" type="xs:anySimpleType"/>
    </xs:schema>"#;
    // A simple xsi:type is a valid derivation of anySimpleType.
    ok(
        schema,
        "<item xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\"xs:boolean\">true</item>",
    );
    // xs:anyType is not.
    bad_with(
        schema,
        "<item xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\"xs:anyType\">123</item>",
        ValidationErrorCategory::Type,
        "/item",
    );
}

#[test]
fn may_name_a_member_of_a_nested_union() {
    // An xsi:type may name a member of a union *transitively* — including a member of a member
    // union — since union membership composes (XSTS ibmData/S3_16_2/s3_16_2v07).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="u" xmlns:u="u" elementFormDefault="qualified">
      <xs:simpleType name="inner1"><xs:restriction base="xs:integer"/></xs:simpleType>
      <xs:simpleType name="inner2"><xs:restriction base="xs:date"/></xs:simpleType>
      <xs:simpleType name="mid"><xs:union memberTypes="u:inner1 u:inner2"/></xs:simpleType>
      <xs:simpleType name="outer"><xs:union memberTypes="u:mid xs:string"/></xs:simpleType>
      <xs:element name="doc">
        <xs:complexType><xs:sequence>
          <xs:element name="v" type="u:outer" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // inner1 is a member of mid, which is a member of outer: naming it via xsi:type is valid.
    let inst = r#"<doc xmlns="u" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <v xsi:type="inner1">5</v><v xsi:type="inner2">1999-12-31</v></doc>"#;
    assert!(crate::support::compile_and_validate(schema, inst, |_| None).is_ok());
    // A type unrelated to any (nested) union member cannot be named via xsi:type.
    let bad = r#"<doc xmlns="u" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
        <v xsi:type="xs:dateTime">1999-12-31T00:00:00</v></doc>"#;
    rejected_with(
        crate::support::compile_and_validate(schema, bad, |_| None),
        ValidationErrorCategory::Type,
        "/doc/v",
    );
}

#[test]
fn atomic_type_derives_from_any_atomic_type() {
    // Every atomic type derives from xs:anyAtomicType, so an atomic xsi:type is valid on an
    // anyAtomicType-declared element; a list/union type is not (it derives from anySimpleType)
    // (XSTS saxonData/Simple/simple050.v02).
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="e" type="xs:anyAtomicType"/>
    </xs:schema>"#;
    let inst = r#"<e xsi:type="xs:date" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xmlns:xs="http://www.w3.org/2001/XMLSchema">2010-11-10</e>"#;
    assert!(compile_and_validate_configured(schema, inst, |_| None, &v11()).is_ok());
    // The complex ur-type xs:anyType is not atomic, so it cannot substitute for anyAtomicType.
    let bad = r#"<e xsi:type="xs:anyType" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    rejected_with(
        compile_and_validate_configured(schema, bad, |_| None, &v11()),
        ValidationErrorCategory::Type,
        "/e",
    );
}

#[test]
fn declaration_less_root_xsi_type_resolves_in_its_own_namespace() {
    use exemel::xsd::SchemaOptions;
    // Two namespaces each define a simpleType named `Test`; the document element has no declaration
    // and an unprefixed xsi:type="Test" bound (via the default namespace) to the FIRST namespace, so
    // the value must be assessed against that namespace's `Test`, not the same-local-name type in
    // the other namespace (XSTS SType/st_targetNS00101m).
    let a = r#"<xsd:schema xmlns="A" xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="A">
      <xsd:simpleType name="Test"><xsd:restriction base="xsd:string">
        <xsd:pattern value="1|2"/></xsd:restriction></xsd:simpleType>
    </xsd:schema>"#;
    let b = r#"<xsd:schema xmlns="B" xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="B">
      <xsd:simpleType name="Test"><xsd:restriction base="xsd:string">
        <xsd:pattern value="3|4"/></xsd:restriction></xsd:simpleType>
    </xsd:schema>"#;
    let resolve = move |loc: &str| (loc == "b.xsd").then(|| b.to_string());
    // "1" matches A's Test (pattern 1|2) and must not be assessed against B's Test (pattern 3|4).
    let ok = r#"<test xmlns="A" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="A a.xsd B b.xsd" xsi:type="Test">1</test>"#;
    assert!(compile_and_validate_configured(a, ok, resolve, &SchemaOptions::default()).is_ok());
    // "3" is invalid for A's Test even though it would match B's Test.
    let bad = r#"<test xmlns="A" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="A a.xsd B b.xsd" xsi:type="Test">3</test>"#;
    rejected_with(
        compile_and_validate_configured(a, bad, resolve, &SchemaOptions::default()),
        ValidationErrorCategory::Value,
        "/test",
    );
}

#[test]
fn block_restriction_forbids_complex_xsi_type_restricting_anytype() {
    // An element with block="restriction" and the implicit ur-type xs:anyType forbids an xsi:type
    // whose derivation chain to anyType includes a restriction step — even a complex type reached by
    // extension from a base that itself restricts anyType (XSTS Particles_w3c/particlesIg003).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="u" xmlns:x="u" elementFormDefault="qualified">
      <xs:complexType name="base"><xs:choice>
        <xs:element name="e1"/><xs:element name="e2"/>
      </xs:choice></xs:complexType>
      <xs:complexType name="ext"><xs:complexContent><xs:extension base="x:base"/></xs:complexContent></xs:complexType>
      <xs:element name="doc"><xs:complexType><xs:choice>
        <xs:element name="e2" block="restriction"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    // e2 (implicit anyType, block="restriction") with xsi:type="x:ext": ext extends base, base
    // restricts anyType -> blocked -> invalid.
    let inst = r#"<x:doc xmlns:x="u" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><x:e2 xsi:type="x:ext"><x:e1/></x:e2></x:doc>"#;
    rejected_with(
        crate::support::compile_and_validate(schema, inst, |_| None),
        ValidationErrorCategory::Type,
        "/doc/e2",
    );
    // A complex xsi:type that *extends* anyType directly (no restriction in the chain) is allowed.
    let schema_ext_any = schema.replace(
        r#"<xs:extension base="x:base"/>"#,
        r#"<xs:extension base="xs:anyType"><xs:sequence><xs:element name="e1" minOccurs="0"/></xs:sequence></xs:extension>"#,
    );
    let inst_ok = r#"<x:doc xmlns:x="u" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><x:e2 xsi:type="x:ext"/></x:doc>"#;
    assert!(crate::support::compile_and_validate(&schema_ext_any, inst_ok, |_| None).is_ok());
}

#[test]
fn fixed_xsi_type_value_must_match_the_instance() {
    // A declared type may pin the xsi:type attribute to a fixed QName value; even though xsi:type
    // overrides the type, the instance's xsi:type must equal that fixed value (XSTS Complex/complex005).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:import namespace="http://www.w3.org/2001/XMLSchema-instance"/>
      <xs:element name="root"><xs:complexType><xs:simpleContent>
        <xs:extension base="xs:decimal"><xs:attribute ref="xsi:type" fixed="xs:integer"/></xs:extension>
      </xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    // xsi:type="whole" is validly derived from the declared type but differs from the fixed
    // "amount", so the fixed value is the instance's only defect.
    let fixed_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:import namespace="http://www.w3.org/2001/XMLSchema-instance"/>
      <xs:complexType name="amount"><xs:simpleContent>
        <xs:extension base="xs:decimal"><xs:attribute ref="xsi:type" fixed="amount"/></xs:extension>
      </xs:simpleContent></xs:complexType>
      <xs:complexType name="whole"><xs:simpleContent>
        <xs:restriction base="amount"><xs:fractionDigits value="0"/></xs:restriction>
      </xs:simpleContent></xs:complexType>
      <xs:element name="root" type="amount"/>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    assert!(
        crate::support::compile_and_validate(
            fixed_schema,
            &format!(r#"<root {xsi} xsi:type="amount">1.5</root>"#),
            |_| None
        )
        .is_ok()
    );
    let bad = format!(r#"<root {xsi} xsi:type="whole">1234</root>"#);
    let findings = invalid_findings(crate::support::compile_and_validate(
        fixed_schema,
        &bad,
        |_| None,
    ));
    assert_eq!(findings.len(), 1, "expected one finding; got {findings:?}");
    assert!(
        findings
            .iter()
            .all(|finding| finding.message().contains("must equal")),
        "expected only fixed-value findings; got {findings:?}"
    );
    rejected_with(
        crate::support::compile_and_validate(fixed_schema, &bad, |_| None),
        ValidationErrorCategory::Type,
        "/root",
    );
    // xsi:type=xs:integer matches the fixed value, but a simple type is not validly derived from the
    // element's complex (simpleContent) declared type -> still invalid.
    let bad2 = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema" xsi:type="xs:integer">1234</root>"#;
    rejected_with(
        crate::support::compile_and_validate(schema, bad2, |_| None),
        ValidationErrorCategory::Type,
        "/root",
    );
}

/// An element with no type of its own has the implicit ur-type xs:anyType; a `block="restriction"`
/// on such an element forbids a simple xsi:type substitution, since a simple type derives from
/// xs:anyType by restriction (XSTS Element_w3c/elemT026-029).
#[test]
fn restriction_is_blocked_on_implicit_any_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    let schema = format!(
        "<xs:schema {ns}><xs:element name=\"e\" block=\"restriction\"/><xs:simpleType name=\"S\"><xs:restriction base=\"xs:int\"/></xs:simpleType></xs:schema>"
    );
    // A simple xsi:type is blocked by block="restriction" on an implicit-anyType element.
    rejected_with(
        crate::support::compile_and_validate(
            &schema,
            r#"<e xsi:type="S" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">1</e>"#,
            |_| None,
        ),
        ValidationErrorCategory::Type,
        "/e",
    );
}

/// An `xsi:type` substitution is blocked when any derivation step from the xsi:type down to the
/// declared type uses a method in the declared type's `block` (prohibited substitutions), not only
/// the outermost step (XSD cvc-elt.4.3; XSTS suntest/test002,003).
#[test]
fn declared_type_block_applies_over_the_full_chain() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="foo" targetNamespace="foo" elementFormDefault="qualified""#;
    let types = r#"
      <xs:complexType name="B" block="extension"><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:complexType>
      <xs:complexType name="Dr"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:complexType name="De"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>
      <xs:complexType name="Der"><xs:complexContent><xs:restriction base="De"><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="item" type="B"/></xs:sequence></xs:complexType></xs:element>"#;
    let schema = format!("<xs:schema {ns}>{types}</xs:schema>");
    let inst = |ty: &str| {
        format!(
            r#"<root xmlns="foo" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><item xsi:type="{ty}"><f/></item></root>"#
        )
    };
    // A restriction of B is allowed; B blocks only extension.
    assert!(crate::support::compile_and_validate(&schema, &inst("Dr"), |_| None).is_ok());
    // De extends B directly -> blocked.
    rejected_with(
        crate::support::compile_and_validate(&schema, &inst("De"), |_| None),
        ValidationErrorCategory::Type,
        "/root/item",
    );
    // Der restricts De which extends B: the extension step deep in the chain is blocked.
    rejected_with(
        crate::support::compile_and_validate(&schema, &inst("Der"), |_| None),
        ValidationErrorCategory::Type,
        "/root/item",
    );
}

/// The schema's `blockDefault` supplies the block (prohibited substitutions) for an element or
/// complex type that has no `block` of its own, governing xsi:type substitution (XSD; XSTS
/// ComplexType_w3c/ctI038, ctI042).
#[test]
fn block_default_governs_xsi_type() {
    let ns = r##"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="foo" targetNamespace="foo" elementFormDefault="qualified" blockDefault="#all""##;
    let types = r#"
      <xs:complexType name="B"><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:complexType>
      <xs:complexType name="De"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>
      <xs:complexType name="Dr"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="f" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:element name="item" type="B"/></xs:sequence></xs:complexType></xs:element>"#;
    let schema = format!("<xs:schema {ns}>{types}</xs:schema>");
    let inst = |ty: &str| {
        format!(
            r#"<root xmlns="foo" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><item xsi:type="{ty}"><f/></item></root>"#
        )
    };
    // blockDefault="#all" on B blocks both extension and restriction substitutions.
    rejected_with(
        crate::support::compile_and_validate(&schema, &inst("De"), |_| None),
        ValidationErrorCategory::Type,
        "/root/item",
    );
    rejected_with(
        crate::support::compile_and_validate(&schema, &inst("Dr"), |_| None),
        ValidationErrorCategory::Type,
        "/root/item",
    );
    // The declared type itself is always allowed.
    assert!(crate::support::compile_and_validate(&schema, &inst("B"), |_| None).is_ok());
}

/// A substitution-group head that blocks substitution is a valid schema; the block only prevents
/// substitution at instance time (XSTS Element_w3c/elemT044). And an xsi:type that is a built-in
/// restriction of the declared type (xs:integer of xs:decimal) is accepted (XSTS elemZ002).
#[test]
fn substitution_block_schema_valid_and_builtin_xsi_type_derivation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Head blocks substitution but declaring a member is still a valid schema; the head itself validates.
    let s1 = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="test" minOccurs="0"/></xs:sequence></xs:complexType></xs:element><xs:element name="test" type="xs:int" block="restriction extension substitution"/><xs:element name="sa" substitutionGroup="test"/></xs:schema>"#
    );
    assert!(
        crate::support::compile_and_validate(&s1, "<root><test>1</test></root>", |_| None).is_ok()
    );
    // The blocked member may not substitute at instance time.
    rejected_with(
        crate::support::compile_and_validate(&s1, "<root><sa>1</sa></root>", |_| None),
        ValidationErrorCategory::ContentModel,
        "/root",
    );

    // xsi:type=xs:integer on an xs:decimal-declared element: integer restricts decimal -> valid.
    let s2 = format!(r#"<xs:schema {ns}><xs:element name="d" type="xs:decimal"/></xs:schema>"#);
    assert!(
        crate::support::compile_and_validate(
            &s2,
            &format!(r#"<d {xsi} xsi:type="xs:integer">3</d>"#),
            |_| None
        )
        .is_ok()
    );
    // xsi:type=xs:string is not derived from xs:decimal -> invalid.
    rejected_with(
        crate::support::compile_and_validate(
            &s2,
            &format!(r#"<d {xsi} xsi:type="xs:string">x</d>"#),
            |_| None,
        ),
        ValidationErrorCategory::Type,
        "/d",
    );
}

/// A member of a (plain) union declared type is a valid xsi:type; a restriction of a member is a
/// restriction derivation blocked by block="restriction" (XSTS Element_w3c/elemT071-074).
#[test]
fn union_member_is_accepted_unless_blocked() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    let types = r#"
      <xs:simpleType name="A"><xs:restriction base="xs:int"><xs:enumeration value="1"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="R-A"><xs:restriction base="A"/></xs:simpleType>
      <xs:simpleType name="U"><xs:union memberTypes="A xs:string"/></xs:simpleType>
      <xs:element name="e" type="U"/>
      <xs:element name="f" type="U" block="restriction"/>"#;
    let schema = format!("<xs:schema {ns}>{types}</xs:schema>");
    // xsi:type=A is a direct member of union U -> valid.
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<e {xsi} xsi:type="A">1</e>"#),
            |_| { None }
        )
        .is_ok()
    );
    // xsi:type=R-A restricts member A -> allowed when not blocked...
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<e {xsi} xsi:type="R-A">1</e>"#),
            |_| None
        )
        .is_ok()
    );
    // ...but blocked by block="restriction".
    rejected_with(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<f {xsi} xsi:type="R-A">1</f>"#),
            |_| None,
        ),
        ValidationErrorCategory::Type,
        "/f",
    );
}

/// Any xsi:type is valid on an element declared as xs:anyType/xs:anySimpleType (every type derives
/// from the ur-types), and an xsi:type on an identity-constraint field element overrides the
/// declared type for value comparison (XSTS Additional_w3c/addB028, IdConstrDefs/fields00203m2).
#[test]
fn any_type_accepts_any_and_field_typing_follows_xsi_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // xsi:type=boolean on an xs:anyType element is valid.
    let s1 = format!(r#"<xs:schema {ns}><xs:element name="e" type="xs:anyType"/></xs:schema>"#);
    assert!(
        crate::support::compile_and_validate(
            &s1,
            &format!(r#"<e {xsi} xsi:type="xs:boolean">true</e>"#),
            |_| None
        )
        .is_ok()
    );

    // A unique field of anySimpleType with xsi:type=decimal compares numerically: 3.0 == 3.
    let s2 = format!(
        r#"<xs:schema {ns} xmlns:t="u" targetNamespace="u" elementFormDefault="qualified"><xs:element name="root"><xs:complexType><xs:sequence><xs:element name="number" type="xs:anySimpleType" maxOccurs="unbounded"/></xs:sequence></xs:complexType><xs:unique name="U"><xs:selector xpath="./t:number"/><xs:field xpath="."/></xs:unique></xs:element></xs:schema>"#
    );
    rejected_with(
        crate::support::compile_and_validate(
            &s2,
            &format!(
                r#"<root xmlns="u"><number {xsi} xsi:type="xs:decimal">3.0</number><number {xsi} xsi:type="xs:decimal">3</number></root>"#
            ),
            |_| None,
        ),
        ValidationErrorCategory::IdentityConstraint,
        "/root",
    );
}

#[test]
fn declared_type_block_set_is_honored() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
      <xs:complexType name="Base" block="restriction"><xs:sequence/></xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent>
        <xs:restriction base="Base"><xs:sequence/></xs:restriction>
      </xs:complexContent></xs:complexType>
      <xs:element name="root" type="Base"/>
    </xs:schema>"#;
    let errors = messages(
        xsd,
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="Derived"/>"#,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("xsi:type substitution by Restriction is blocked")),
        "{errors:?}"
    );
}
