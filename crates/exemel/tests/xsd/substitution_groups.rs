//! Substitution groups: membership, head resolution, blocking, abstract heads, and member type
//! derivation.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    reason = "test code"
)]

use crate::support::{bad, compile_and_validate, compile_and_validate_configured, ok};
use exemel::xsd::{CompilationError, SchemaOptions, SchemaVersion};

const SUBST: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="shape" type="xs:string"/>
  <xs:element name="circle" type="xs:string" substitutionGroup="shape"/>
  <xs:element name="square" type="xs:string" substitutionGroup="shape"/>
  <xs:element name="canvas">
    <xs:complexType>
      <xs:sequence>
        <xs:element ref="shape" maxOccurs="unbounded"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn ur_type_cannot_substitute_for_a_narrower_complex_type() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default().with_version(version);
        for member in ["anyType", "anySimpleType"] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:complexType name="Narrow"><xs:complexContent>
                    <xs:restriction base="xs:anyType"/>
                  </xs:complexContent></xs:complexType>
                  <xs:element name="head" type="Narrow"/>
                  <xs:element name="member" type="xs:{member}" substitutionGroup="head"/>
                </xs:schema>"#
            );
            let result = crate::support::compile_str_with_options(&source, |_| None, &options);
            assert!(
                matches!(result, Err(CompilationError::Schema(_))),
                "{version:?} {member}: {result:?}"
            );
            let control = source.replace("type=\"Narrow\"", "type=\"xs:anyType\"");
            let result = crate::support::compile_str_with_options(control, |_| None, &options);
            assert!(result.is_ok(), "{version:?} {member}: {result:?}");
        }
    }
}

#[test]
fn restricted_union_facets_block_transitive_member_derivation_only_in_xsd11() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default().with_version(version);
        for restriction in [
            r#"<xs:restriction base="Inner"><xs:pattern value=".*Z"/></xs:restriction>"#,
            r#"<xs:restriction><xs:simpleType><xs:union memberTypes="xs:date xs:dateTime"/></xs:simpleType><xs:pattern value=".*Z"/></xs:restriction>"#,
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:simpleType name="Inner"><xs:union memberTypes="xs:date xs:dateTime"/></xs:simpleType>
                  <xs:simpleType name="Restricted">{restriction}</xs:simpleType>
                  <xs:simpleType name="Outer"><xs:union memberTypes="Restricted xs:time"/></xs:simpleType>
                  <xs:complexType name="Base"><xs:sequence>
                    <xs:element name="value" type="Outer"/>
                  </xs:sequence></xs:complexType>
                  <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base"><xs:sequence>
                    <xs:element name="value" type="xs:date"/>
                  </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
                </xs:schema>"#
            );
            let result = crate::support::compile_str_with_options(&source, |_| None, &options);
            if version == SchemaVersion::Xsd11 {
                assert!(
                    matches!(result, Err(CompilationError::Schema(_))),
                    "{version:?}: {result:?}"
                );
            } else {
                assert!(result.is_ok(), "{version:?}: {result:?}");
            }
            let control = source.replace(r#"<xs:pattern value=".*Z"/>"#, "");
            let result = crate::support::compile_str_with_options(control, |_| None, &options);
            assert!(result.is_ok(), "{version:?}: {result:?}");
        }
    }
}

#[test]
fn members_substitute_for_their_head_and_others_are_rejected() {
    ok(
        SUBST,
        "<canvas><circle>c</circle><square>s</square><shape>x</shape></canvas>",
    );
    bad(SUBST, "<canvas><triangle>t</triangle></canvas>"); // not in the substitution group
}

const ABSTRACT_ELEM: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="shape" type="xs:string" abstract="true"/>
  <xs:element name="circle" type="xs:string" substitutionGroup="shape"/>
  <xs:element name="canvas">
    <xs:complexType><xs:sequence>
      <xs:element ref="shape" maxOccurs="unbounded"/>
    </xs:sequence></xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn abstract_element_only_via_substitution() {
    ok(ABSTRACT_ELEM, "<canvas><circle>c</circle></canvas>");
    // The abstract head itself may not appear.
    bad(ABSTRACT_ELEM, "<canvas><shape>x</shape></canvas>");
}

// A prefixed substitutionGroup head (e.g. an imported head) lives in the prefix's namespace, not the
// referencing schema's target namespace. The member must be registered under the head's real
// namespace so it substitutes at validation time (XSTS Additional_w3c/addB132 / test66745).
const SUBST_IMP_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns="urn:main" xmlns:imp="urn:imp" targetNamespace="urn:main">
  <xs:import namespace="urn:imp" schemaLocation="imp.xsd"/>
  <xs:element name="member" type="xs:string" substitutionGroup="imp:head"/>
</xs:schema>"#;

const SUBST_IMP_IMP: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
    xmlns="urn:imp" targetNamespace="urn:imp">
  <xs:element name="head" type="xs:string"/>
  <xs:element name="doc"><xs:complexType><xs:sequence>
    <xs:element ref="head" maxOccurs="unbounded"/>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

#[test]
fn imported_substitution_group_head_resolves_by_namespace() {
    let resolver = |loc: &str| (loc == "imp.xsd").then(|| SUBST_IMP_IMP.to_string());
    // The main `member` substitutes the imported `imp:head`, so it may appear where `imp:head` is
    // referenced.
    let inst = r#"<i:doc xmlns:i="urn:imp" xmlns:m="urn:main"><m:member>x</m:member><i:head>y</i:head></i:doc>"#;
    assert!(compile_and_validate(SUBST_IMP_MAIN, inst, resolver).is_ok());
}

#[test]
fn substitution_group_head_and_local_particle_scope() {
    // A member may substitute for a head whose type is the (implicit) ur-type anyType, but only
    // through an element *reference* — a local element sharing the head's name does not accept
    // substitutes (XSTS ElemDecl/typeDef00205m, Element_w3c/elemZ023).
    let ref_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="head"/>
        </xs:sequence></xs:complexType></xs:element>
        <xs:element name="head"/>
        <xs:element name="mem" type="xs:int" substitutionGroup="head"/>
    </xs:schema>"#;
    // `head` is untyped (ur-type anyType); `mem` (int) is validly derived and substitutes via ref.
    ok(ref_schema, r#"<root xmlns="urn:a"><mem>1</mem></root>"#);

    let local_schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="head" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:element>
        <xs:element name="head"/>
        <xs:element name="mem" type="xs:int" substitutionGroup="head"/>
    </xs:schema>"#;
    // Here root contains a *local* `head`; the global head's substitute must not appear.
    bad(local_schema, r#"<root xmlns="urn:a"><mem>1</mem></root>"#);
    ok(local_schema, r#"<root xmlns="urn:a"><head>x</head></root>"#);
}

#[test]
fn substitution_group_member_with_inline_derived_type() {
    // A substitution-group member whose (possibly anonymous) type is validly derived from the
    // head's type may substitute, unless the head blocks that derivation method (XSD Element
    // Declaration; XSTS suntest/xsd008, ElemDecl/disallowedSubst00105).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
        <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element ref="head" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType></xs:element>
        <xs:complexType name="headType"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
        <xs:element name="head" type="headType" block="extension"/>
        <xs:element name="restMember" substitutionGroup="head">
            <xs:complexType><xs:complexContent>
                <xs:restriction base="headType"><xs:sequence><xs:element name="a"/></xs:sequence></xs:restriction>
            </xs:complexContent></xs:complexType>
        </xs:element>
        <xs:element name="extMember" substitutionGroup="head">
            <xs:complexType><xs:complexContent>
                <xs:extension base="headType"><xs:sequence><xs:element name="b"/></xs:sequence></xs:extension>
            </xs:complexContent></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // A restriction-derived member substitutes for the head.
    ok(
        schema,
        r#"<root xmlns="urn:a"><restMember><a/></restMember></root>"#,
    );
    // The head blocks extension, so an extension-derived member may not substitute.
    bad(
        schema,
        r#"<root xmlns="urn:a"><extMember><a/><b/></extMember></root>"#,
    );
}

#[test]
fn substitution_member_may_have_a_derived_builtin_simple_type() {
    // A substitution-group member whose type derives from the head's type through the built-in
    // simple-type hierarchy (xs:byte from xs:decimal) is validly derived (XSTS Wild/wild064).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" type="xs:decimal"/>
      <xs:element name="g" substitutionGroup="e" type="xs:byte"/>
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element ref="e" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<doc><g>5</g><e>1.5</e></doc>");
}

#[test]
fn abstract_substitution_member_does_not_shadow_local_element() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // An abstract element is excluded from the actual substitution group in XSD 1.0, so it must not
    // shadow a concrete same-named local declaration in a content model. Here a choice of
    // (ref e | local e1) where the global e1 substitutes e but is abstract: an instance <e1> must
    // match the concrete local e1, not be rejected as "abstract" (XSTS
    // substitution-groups/sg-abstract-upa). (XSD 1.1 puts the abstract element in the group, making
    // the particles compete — a UPA violation — so this is a 1.0-only judgement.)
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:t" xmlns:t="urn:t" elementFormDefault="qualified">
      <xs:element name="e" type="xs:string"/>
      <xs:element name="e1" substitutionGroup="t:e" abstract="true"/>
      <xs:element name="test" type="t:T"/>
      <xs:complexType name="T"><xs:choice>
        <xs:element ref="t:e"/>
        <xs:element name="e1" type="xs:string"/>
      </xs:choice></xs:complexType>
    </xs:schema>"#;
    let v10 = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    assert!(v10(r#"<test xmlns="urn:t"><e1>text</e1></test>"#).is_ok());
    assert!(v10(r#"<test xmlns="urn:t"><e>text</e></test>"#).is_ok());
}

#[test]
fn substitution_member_complex_type_for_simple_ur_head() {
    // A substitution-group member's type must derive from the head's. The simple ur-type
    // xs:anySimpleType admits only simple types: under XSD 1.1 any complex member is invalid, but
    // under XSD 1.0 a complex member with simpleContent stays valid while one with element content
    // is invalid (XSTS SimpleType_w3c/stZ047, stZ048, stZ055).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = |member: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="item" type="xs:anySimpleType"/>
          <xs:element name="a" type="m" substitutionGroup="item"/>
          {member}
        </xs:schema>"#
        )
    };
    let simple_content = schema(
        r#"<xs:complexType name="m"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#,
    );
    let element_content = schema(
        r#"<xs:complexType name="m"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:complexType>"#,
    );
    let v10 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let v11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // Element-content complex member: invalid in both versions.
    assert!(v10(&element_content).is_err());
    assert!(v11(&element_content).is_err());
    // simpleContent complex member: valid in 1.0, invalid in 1.1.
    assert!(v10(&simple_content).is_ok());
    assert!(v11(&simple_content).is_err());
}

#[test]
fn element_substitutes_for_union_typed_head_via_named_member() {
    // Type Derivation OK (Simple) clause 2.2.4: a type is validly derived from a union base when it
    // is one of the union's *named* member types, so an `xs:integer`-typed element may be a
    // substitution-group member of a head typed as a union that lists `xs:integer`
    // (XSTS Particles_w3c/particlesZ012).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="u" xmlns:u="u" elementFormDefault="qualified">
      <xs:simpleType name="uni">
        <xs:union memberTypes="xs:float xs:integer"/>
      </xs:simpleType>
      <xs:element name="head" type="u:uni"/>
      <xs:element name="mem" type="xs:integer" substitutionGroup="u:head"/>
      <xs:element name="doc">
        <xs:complexType><xs:sequence>
          <xs:element ref="u:head" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    // `mem` (integer) substitutes for `head` (union of float|integer): the schema is valid and an
    // instance using the substitute is valid.
    let inst = r#"<doc xmlns="u"><mem>5</mem><head>1.5</head></doc>"#;
    assert!(crate::support::compile_and_validate(schema, inst, |_| None).is_ok());
    // A member whose type is NOT derived from any union member (xs:date) cannot substitute; the
    // schema-component check surfaces during validation.
    let bad = schema.replace(
        r#"<xs:element name="mem" type="xs:integer" substitutionGroup="u:head"/>"#,
        r#"<xs:element name="mem" type="xs:date" substitutionGroup="u:head"/>"#,
    );
    assert!(
        crate::support::compile_and_validate(
            &bad,
            r#"<doc xmlns="u"><head>1.5</head></doc>"#,
            |_| None
        )
        .is_err_and(crate::support::is_schema_error)
    );
}

#[test]
fn undeclared_substitution_group_head_is_diagnosed_when_an_unresolved_import_could_have_held_it() {
    // With no import, `compile` rejects the dangling head outright. With one whose location cannot
    // be resolved, it cannot know whether the head is missing or merely elsewhere, so it defers —
    // and the schema-check pass, which sees the assembled schema, is the only thing that reports it.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:o="urn:other">
      <xs:import namespace="urn:other"/>
      <xs:element name="member" type="xs:string" substitutionGroup="o:missing"/>
      <xs:element name="r" type="xs:string"/>
    </xs:schema>"#;
    let err = compile_and_validate(schema, "<r>x</r>", |_| None)
        .map_or_else(|e| format!("{e}"), |()| String::new());
    assert!(err.contains("which is not declared"), "{err}");

    // An element with the same local name declared in the *wrong* namespace (here the absent
    // namespace, not `urn:other`) must NOT satisfy `substitutionGroup="o:missing"`.
    let wrong_ns = schema.replace(
        r#"<xs:element name="r" type="xs:string"/>"#,
        r#"<xs:element name="missing" type="xs:string"/><xs:element name="r" type="xs:string"/>"#,
    );
    let wrong_err = compile_and_validate(wrong_ns, "<r>x</r>", |_| None)
        .map_or_else(|e| format!("{e}"), |()| String::new());
    assert!(wrong_err.contains("which is not declared"), "{wrong_err}");

    // When `urn:other` IS actually loaded and declares `missing`, validation succeeds.
    let imported_main = schema.replace(
        r#"<xs:import namespace="urn:other"/>"#,
        r#"<xs:import namespace="urn:other" schemaLocation="other.xsd"/>"#,
    );
    let other_xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other">
      <xs:element name="missing" type="xs:string"/>
    </xs:schema>"#;
    assert!(
        compile_and_validate(imported_main, "<r>x</r>", |uri| {
            (uri == "other.xsd").then(|| other_xsd.to_string())
        })
        .is_ok()
    );
}

/// A substitution-group member's type must be validly derived from the head element's type
/// (XSD Substitution Group OK; XSTS Additional_w3c/addB141 cluster).
#[test]
fn substitution_group_member_type_derivation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A string-typed member may not substitute an int-typed head (string is not derived from int).
    assert!(c(r#"<xs:element name="e1" type="xs:int"/><xs:element name="e2" type="xs:string" substitutionGroup="e1"/>"#).is_err());
    // A member restricting the head's type is a valid substitute.
    assert!(c(r#"<xs:element name="e1" type="xs:integer"/><xs:element name="e2" type="xs:int" substitutionGroup="e1"/>"#).is_ok());
    // Every simple type derives from xs:anySimpleType, so any typed member may substitute an
    // anySimpleType-typed head (XSTS SimpleType_w3c/stZ043 cluster).
    assert!(c(r#"<xs:element name="h" type="xs:anySimpleType"/><xs:element name="m" type="xs:int" substitutionGroup="h"/>"#).is_ok());
    // A typeless member inherits the head's type (no derivation error); the inherited type is then
    // enforced on the instance (XSTS ElemDecl/typeDef00204m, Element_w3c/elemT016).
    let inherit = format!(
        "<xs:schema {ns}><xs:element name=\"h\" type=\"xs:boolean\"/><xs:element name=\"m\" substitutionGroup=\"h\"/></xs:schema>"
    );
    assert!(c(r#"<xs:element name="h" type="xs:boolean"/><xs:element name="m" substitutionGroup="h"/>"#).is_ok());
    assert!(crate::support::compile_and_validate(&inherit, "<m>true</m>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&inherit, "<m>Yes</m>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // The diagnostic names the failed derivation.
    crate::support::bad_schema(
        &format!(
            r#"<xs:schema {ns}><xs:element name="e1" type="xs:int"/><xs:element name="e2" type="xs:string" substitutionGroup="e1"/></xs:schema>"#
        ),
        "not derived from head type",
    );
    // The derivation walk follows a chain of user simple types to its built-in root.
    crate::support::bad_schema(
        &format!(
            r#"<xs:schema {ns}>
              <xs:simpleType name="Text"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="Text2"><xs:restriction base="Text"/></xs:simpleType>
              <xs:element name="e1" type="xs:int"/>
              <xs:element name="e2" type="Text2" substitutionGroup="e1"/>
            </xs:schema>"#
        ),
        "not derived from head type",
    );
}

/// A substitution-group member may not reach the head's type through a derivation method that the
/// head element's `final` blocks (XSD Substitution Group OK; XSTS ElemDecl/substGrpExcl00202m).
#[test]
fn substitution_group_final_exclusions() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="H"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>"#;
    // Head is final for extension; a member whose inline type extends H is an illegal substitute.
    assert!(c(&format!(r#"{base}<xs:element name="Head" type="H" final="extension"/><xs:element name="M" substitutionGroup="Head"><xs:complexType><xs:complexContent><xs:extension base="H"><xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType></xs:element>"#)).is_err());
    // A same-type member (no derivation) is a valid substitute even when the head is final.
    assert!(c(&format!(r#"{base}<xs:element name="Head" type="H" final="extension"/><xs:element name="M" type="H" substitutionGroup="Head"/>"#)).is_ok());
    // Without the head's final, the extending member is a valid substitute.
    assert!(c(&format!(r#"{base}<xs:element name="Head" type="H"/><xs:element name="M" substitutionGroup="Head"><xs:complexType><xs:complexContent><xs:extension base="H"><xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType></xs:element>"#)).is_ok());
}

/// A substitution group may not be cyclic, and xs:redefine may only redefine type/group/
/// attributeGroup components (XSTS suntest/xsd009, xsd010, xsd003).
#[test]
fn substitution_cycle_and_redefine_element() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A two-element substitution-group cycle is invalid.
    assert!(c(r#"<xs:element name="a" type="xs:string" substitutionGroup="b"/><xs:element name="b" type="xs:string" substitutionGroup="a"/>"#).is_err());
    // A non-cyclic substitution group is valid.
    assert!(c(r#"<xs:element name="head" type="xs:string"/><xs:element name="a" type="xs:string" substitutionGroup="head"/>"#).is_ok());
    // Redefining an element is invalid.
    let el = |_: &str| {
        crate::support::compile_str(
            &format!(
                "<xs:schema {ns}><xs:redefine schemaLocation=\"b.xsd\"><xs:element name=\"root\"/></xs:redefine></xs:schema>"
            ),
            |_| {
                Some(format!(
                    "<xs:schema {ns}><xs:element name=\"root\" type=\"xs:string\"/></xs:schema>"
                ))
            },
        )
    };
    assert!(el("").is_err());
}

#[test]
fn substitution_member_blocked_by_head_final_restriction_simple_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="sd"><xs:restriction base="xs:string"><xs:maxLength value="4"/></xs:restriction></xs:simpleType><xs:simpleType name="ss"><xs:restriction base="sd"><xs:minLength value="1"/></xs:restriction></xs:simpleType>"#;
    // Head element is final="restriction"; member type ss restriction-derives from head type sd ->
    // the substitution is blocked (XSTS Element_w3c/elemS001, elemS005).
    let bad = format!(
        r#"{types}<xs:element name="h" final="restriction" type="sd"/><xs:element name="m" substitutionGroup="h" type="ss"/>"#
    );
    assert!(c(&bad).is_err());
    // Without the head's final, the same substitution is valid.
    let good = format!(
        r#"{types}<xs:element name="h" type="sd"/><xs:element name="m" substitutionGroup="h" type="ss"/>"#
    );
    assert!(c(&good).is_ok());
}

/// An XSD 1.1 element may name several substitution-group heads (a whitespace-separated list); a
/// member registered under two heads that both appear in one content model is a UPA violation, and
/// the member validly substitutes for either head (XSTS All/all242, substitutionGroup/s2_2_2v01).
#[test]
fn element_may_belong_to_multiple_substitution_groups() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let compile11 = |doc: &str| {
        crate::support::compile_str_with_options(
            doc,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // `q` substitutes for both `o` and `p`; an all-group containing both is ambiguous (UPA).
    let upa = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:complexType name=\"b\"><xs:all>\
          <xs:element ref=\"o\"/><xs:element ref=\"p\"/></xs:all></xs:complexType>\
        <xs:element name=\"o\" type=\"xs:integer\"/><xs:element name=\"p\" type=\"xs:integer\"/>\
        <xs:element name=\"q\" type=\"xs:integer\" substitutionGroup=\"o p\"/></xs:schema>";
    assert!(compile11(upa).is_err());

    // The member validly substitutes for either head in an instance.
    let ok = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"doc\"><xs:complexType><xs:sequence><xs:element ref=\"o\"/></xs:sequence></xs:complexType></xs:element>\
        <xs:element name=\"o\" type=\"xs:integer\"/><xs:element name=\"p\" type=\"xs:integer\"/>\
        <xs:element name=\"q\" type=\"xs:integer\" substitutionGroup=\"o p\"/></xs:schema>";
    assert!(crate::support::compile_and_validate(ok, "<doc><q>1</q></doc>", |_| None).is_ok());
}

/// A substitution-group member whose type reaches the head's type by a method the head *type's*
/// `block` disallows may not substitute, even when the head element itself has no block (XSD
/// Substitution Group OK; XSTS ElemDecl/disallowedSubst00503m3-5).
#[test]
fn substitution_blocked_by_head_type_block() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="d" targetNamespace="d" elementFormDefault="qualified""#;
    let types = r#"
      <xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="t:Head" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element>
      <xs:element name="Head" type="t:Type"/>
      <xs:complexType name="Type" block="restriction"/>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="t:Type"/></xs:complexContent></xs:complexType>
      <xs:element name="Member1" type="t:Derived" substitutionGroup="t:Head"/>"#;
    let schema = format!(r#"<xs:schema {ns} xmlns:t="d">{types}</xs:schema>"#);
    // Member1's type restricts Type, which blocks restriction -> Member1 cannot substitute.
    assert!(
        crate::support::compile_and_validate(
            &schema,
            r#"<root xmlns="d"><Member1/></root>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // Head itself is always allowed.
    assert!(
        crate::support::compile_and_validate(&schema, r#"<root xmlns="d"><Head/></root>"#, |_| {
            None
        })
        .is_ok()
    );
}

/// A substitution-group member whose type is a complex type with simpleContent extending the head's
/// simple type is validly derived (extension is not blocked by block="restriction") (XSTS
/// Element_w3c/elemT062, elemT064).
#[test]
fn substitution_member_complex_extends_simple_head() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let types = r#"
      <xs:element name="root"><xs:complexType><xs:sequence><xs:element ref="head" minOccurs="0"/></xs:sequence></xs:complexType></xs:element>
      <xs:simpleType name="A"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:complexType name="E-A"><xs:simpleContent><xs:extension base="A"><xs:attribute name="att" type="xs:int"/></xs:extension></xs:simpleContent></xs:complexType>
      <xs:element name="head" type="A" block="restriction"/>
      <xs:element name="m" type="E-A" substitutionGroup="head"/>"#;
    let schema = format!("<xs:schema {ns}>{types}</xs:schema>");
    // E-A extends A (not restriction) so m may substitute for head.
    assert!(
        crate::support::compile_and_validate(&schema, r#"<root><m att="1">2</m></root>"#, |_| None)
            .is_ok()
    );
}

/// A substitution-group head named by an unprefixed `QName` inside a chameleon include is resolved
/// against the *including* schema's target namespace when the member's own namespace has no such
/// declaration, so the member inherits the head's type rather than degrading to `xs:anyType`.
#[test]
fn substitution_group_head_falls_back_to_the_target_namespace() {
    const MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t">
      <xs:include schemaLocation="chameleon.xsd"/>
      <xs:element name="H" type="xs:int"/>
    </xs:schema>"#;

    fn resolver(location: &str) -> Option<String> {
        (location == "chameleon.xsd").then(|| {
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="M" substitutionGroup="H"/>
            </xs:schema>"#
                .to_string()
        })
    }

    compile_and_validate(MAIN, r#"<M xmlns="urn:t">42</M>"#, resolver)
        .expect("the member inherits the head's xs:int type");

    let errors = compile_and_validate(MAIN, r#"<M xmlns="urn:t">nope</M>"#, resolver)
        .expect_err("an xs:anyType fallback would have accepted this");
    assert_eq!(
        crate::support::invalid_messages(errors),
        ["/M: \"nope\" is not a valid Int"]
    );
}

const CROSS_NS_SUB_OTHER: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
  targetNamespace="urn:other" elementFormDefault="qualified">
  <xs:element name="h" type="xs:int"/>
</xs:schema>"#;

const CROSS_NS_SUB_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
  xmlns:o="urn:other" targetNamespace="urn:main" elementFormDefault="qualified">
  <xs:import namespace="urn:other" schemaLocation="other.xsd"/>
  <xs:element name="m" substitutionGroup="o:h"/>
  <xs:element name="v">
    <xs:complexType><xs:sequence><xs:element ref="o:h"/></xs:sequence></xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn cross_namespace_substitution_member_inherits_head_type() {
    let resolve = |uri: &str| (uri == "other.xsd").then(|| CROSS_NS_SUB_OTHER.to_string());
    // `m` has no `type`, so it inherits the head's `xs:int`; `abc` must be rejected. The head
    // lookup key is built from the *head element's own* namespace (not the referencing schema's
    // targetNamespace), so a cross-namespace head is found and `m` does not silently degrade to
    // `xs:anyType`.
    let bad = r#"<t:v xmlns:t="urn:main" xmlns:o="urn:other"><t:m>abc</t:m></t:v>"#;
    let result = crate::support::compile_and_validate(CROSS_NS_SUB_MAIN, bad, resolve);
    assert!(result.is_err(), "`abc` is not an xs:int");

    let good = r#"<t:v xmlns:t="urn:main" xmlns:o="urn:other"><t:m>42</t:m></t:v>"#;
    let result = crate::support::compile_and_validate(CROSS_NS_SUB_MAIN, good, resolve);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn substitution_group_head_is_resolved_by_expanded_name() {
    // Both namespaces declare an element called `e`. Resolving the head by local name compared
    // `foo:e1` against *bar*'s `e` (type xs:string) instead of `foo:e` (typeless), rejecting a
    // valid schema. XSTS Element_w3c/elemZ022a pins this.
    const IMPORTED: &str = r#"<schema targetNamespace="bar" xmlns="http://www.w3.org/2001/XMLSchema" xmlns:foo="foo">
      <import namespace="foo"/>
      <element name="e" substitutionGroup="foo:e" type="string"/>
    </schema>"#;
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="foo" xmlns="foo" xmlns:bar="bar">
      <xs:import namespace="bar" schemaLocation="imp.xsd"/>
      <xs:element name="e"/>
      <xs:element name="e1" type="xs:int" substitutionGroup="e"/>
    </xs:schema>"#;
    let result = crate::support::compile_str(main, |uri: &str| {
        (uri == "imp.xsd").then(|| IMPORTED.to_string())
    });
    assert!(result.is_ok(), "{result:?}");
}
