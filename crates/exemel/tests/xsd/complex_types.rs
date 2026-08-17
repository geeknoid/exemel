//! Complex type definitions: derivation by extension and restriction, simple content, empty
//! content, and the particle restriction rules.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_raw_string_hashes,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad, compile_and_validate, compile_and_validate_configured, compile_str, invalid_messages,
    messages, ok,
};
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;

#[test]
fn simple_content_reuse_preserves_fragmented_fixed_default_and_assertion_values() {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document;
    #[cfg(not(feature = "readwrite-dom"))]
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;

    for (constraint, assertion) in [
        ("", ""),
        ("fixed='12.30'", ""),
        ("default='12.30'", ""),
        ("fixed='12.30'", "<xs:assert test='$value gt 0'/>"),
    ] {
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:complexType name='Amount'><xs:simpleContent><xs:extension base='xs:decimal'>\
             <xs:attribute name='currency' type='xs:string' use='required'/>{assertion}\
             </xs:extension></xs:simpleContent></xs:complexType>\
             <xs:element name='price' type='Amount' {constraint}/></xs:schema>"
        );
        let schema = crate::support::compile_str(&source, |_| None).unwrap();
        let fixed = constraint.starts_with("fixed");
        for (text, valid) in [
            ("12.30", true),
            ("12<!--part-->.<![CDATA[300]]>", true),
            ("12<!--part-->.31", !fixed),
            ("bad<!--part-->value", false),
            ("", !constraint.is_empty()),
        ] {
            let xml = format!("<price currency='USD'>{text}</price>");
            let instance = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let report = schema.validate(&instance).unwrap();
            assert_eq!(report.is_valid(), valid, "{constraint} {xml}: {report:?}");
            #[cfg(feature = "readonly-dom")]
            {
                let read_only = ReadOnlyDocument::from_document(&instance).unwrap();
                let report = schema.validate(&read_only).unwrap();
                assert_eq!(report.is_valid(), valid, "{constraint} {xml}: {report:?}");
            }
        }
    }
}

#[test]
fn simple_content_restriction_overlays_required_prohibited_and_narrowed_attributes() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="a" type="xs:string"/>
      </xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="Derived"><xs:simpleContent><xs:restriction base="Base">
        <xs:attribute name="a" type="xs:token" use="required"/>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:element name="e" type="Derived"/>
    </xs:schema>"#;
    ok(schema, r#"<e a="x">t</e>"#);
    bad(schema, "<e>t</e>");
    let prohibited = schema.replace(
        r#"type="xs:token" use="required""#,
        r#"type="xs:token" use="prohibited""#,
    );
    ok(&prohibited, "<e>t</e>");
    bad(&prohibited, r#"<e a="x">t</e>"#);
    let required_base = schema.replace(
        r#"name="a" type="xs:string""#,
        r#"name="a" type="xs:string" use="required""#,
    );
    ok(&required_base, r#"<e a="x">t</e>"#);
    let narrowed = schema.replace(r#"type="xs:token""#, r#"type="xs:NCName""#);
    ok(&narrowed, r#"<e a="name">t</e>"#);
    bad(&narrowed, r#"<e a="two words">t</e>"#);
}

#[test]
fn restriction_attributes_reach_extensions_and_nested_anonymous_types() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:attribute name="kept" use="required"/></xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base"/></xs:complexContent></xs:complexType>
      <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Derived"><xs:attribute name="extra"/></xs:extension></xs:complexContent></xs:complexType>
      <xs:complexType name="Holder"><xs:sequence><xs:element name="child"><xs:complexType>
        <xs:complexContent><xs:restriction base="Base"/></xs:complexContent>
      </xs:complexType></xs:element></xs:sequence></xs:complexType>
      <xs:element name="e" type="Ext"/><xs:element name="holder" type="Holder"/>
    </xs:schema>"#;
    ok(schema, r#"<e kept="x" extra="y"/>"#);
    bad(schema, r#"<e extra="y"/>"#);
    ok(schema, r#"<holder><child kept="x"/></holder>"#);
    bad(schema, "<holder><child/></holder>");
}

#[test]
fn anonymous_alternative_restrictions_inherit_required_attributes() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Base"><xs:attribute name="kept" use="required"/></xs:complexType>
      <xs:element name="e" type="Base"><xs:alternative><xs:complexType>
        <xs:complexContent><xs:restriction base="Base"/></xs:complexContent>
      </xs:complexType></xs:alternative></xs:element>
    </xs:schema>"#;
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        compile_and_validate_configured(schema, r#"<e kept="x"/>"#, |_| None, &options).is_ok()
    );
    let error = compile_and_validate_configured(schema, "<e/>", |_| None, &options).unwrap_err();
    assert!(
        invalid_messages(error)
            .iter()
            .any(|message| message.contains("kept"))
    );
}

const SIMPLE_CONTENT_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="price">
    <xs:complexType>
      <xs:simpleContent>
        <xs:extension base="xs:decimal">
          <xs:attribute name="currency" type="xs:string" use="required"/>
        </xs:extension>
      </xs:simpleContent>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn simple_content_validates_text_and_attribute() {
    assert!(
        compile_and_validate(
            SIMPLE_CONTENT_SCHEMA,
            r#"<price currency="USD">9.99</price>"#,
            |_| None
        )
        .is_ok()
    );
    let e = invalid_messages(
        compile_and_validate(SIMPLE_CONTENT_SCHEMA, r#"<price>9.99</price>"#, |_| None)
            .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("currency")), "{e:?}");
    let e = invalid_messages(
        compile_and_validate(
            SIMPLE_CONTENT_SCHEMA,
            r#"<price currency="USD">nine</price>"#,
            |_| None,
        )
        .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("Decimal")), "{e:?}");
}

const DERIVATION: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="Base">
    <xs:sequence>
      <xs:element name="a" type="xs:string"/>
    </xs:sequence>
    <xs:attribute name="x" type="xs:int"/>
  </xs:complexType>
  <xs:element name="derived">
    <xs:complexType>
      <xs:complexContent>
        <xs:extension base="Base">
          <xs:sequence>
            <xs:element name="b" type="xs:string"/>
          </xs:sequence>
          <xs:attribute name="y" type="xs:int"/>
        </xs:extension>
      </xs:complexContent>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn complex_content_extension() {
    ok(
        DERIVATION,
        r#"<derived x="1" y="2"><a>A</a><b>B</b></derived>"#,
    );
    bad(DERIVATION, r#"<derived><b>B</b><a>A</a></derived>"#); // base content must come first
    bad(
        DERIVATION,
        r#"<derived x="notint"><a>A</a><b>B</b></derived>"#,
    ); // inherited attr typed
}

#[test]
fn extension_unions_open_content_wildcards() {
    // Base B allows open content in http://open.com/; extension R allows open content in any other
    // namespace except http://disallowed.com/. The effective open content is the union, so an
    // http://open.com/ element (admitted by the base wildcard) is allowed (XSTS Open/open047).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="B">
        <xs:openContent mode="interleave">
          <xs:any namespace="http://open.com/" processContents="skip"/>
        </xs:openContent>
        <xs:sequence>
          <xs:element name="a" maxOccurs="unbounded"/>
          <xs:element name="b" minOccurs="0" type="xs:int"/>
        </xs:sequence>
      </xs:complexType>
      <xs:complexType name="R">
        <xs:complexContent><xs:extension base="B">
          <xs:openContent mode="interleave">
            <xs:any notNamespace="http://open.com/ http://disallowed.com/" processContents="skip"/>
          </xs:openContent>
          <xs:sequence/>
        </xs:extension></xs:complexContent>
      </xs:complexType>
      <xs:element name="doc" type="R"/>
    </xs:schema>"#;
    ok(
        schema,
        r#"<doc><a/><b>23</b><x xmlns="http://open.com/"/></doc>"#,
    );
    // An element in the disallowed namespace is admitted by neither wildcard.
    bad(
        schema,
        r#"<doc><a/><y xmlns="http://disallowed.com/"/></doc>"#,
    );
}

#[test]
fn extension_takes_default_open_content_unless_explicit() {
    // An extension with no xs:openContent inherits the schema default (suffix); with an interleave
    // base that is an invalid mode change, so the schema is rejected (XSTS Open/open030).
    let takes_default = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:defaultOpenContent mode="suffix">
        <xs:any namespace="http://open.com/" processContents="lax"/>
      </xs:defaultOpenContent>
      <xs:complexType name="B">
        <xs:openContent mode="interleave"><xs:any namespace="http://closed.com/" processContents="lax"/></xs:openContent>
        <xs:sequence><xs:element name="a"/></xs:sequence>
      </xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:extension base="B">
        <xs:sequence><xs:element name="d" minOccurs="0"/></xs:sequence>
      </xs:extension></xs:complexContent></xs:complexType>
      <xs:element name="doc" type="R"/>
    </xs:schema>"#;
    crate::support::bad_schema(takes_default, "interleave open content to suffix");

    // An explicit xs:openContent mode="none" suppresses the default, so the extension keeps the
    // base's open content and the schema is valid (XSTS Open/open031).
    let explicit_none = takes_default.replace(
        r#"<xs:extension base="B">
        <xs:sequence>"#,
        r#"<xs:extension base="B">
        <xs:openContent mode="none"/>
        <xs:sequence>"#,
    );
    ok(&explicit_none, "<doc><a/></doc>");
}

#[test]
fn restriction_open_content_suffix_to_interleave_requires_empty_model() {
    let mk = |derived_seq: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="B">
            <xs:openContent mode="suffix"><xs:any namespace="http://open.com/" processContents="lax"/></xs:openContent>
            <xs:sequence>
              <xs:element name="a" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence>
          </xs:complexType>
          <xs:complexType name="R"><xs:complexContent><xs:restriction base="B">
            <xs:openContent mode="interleave"><xs:any namespace="http://open.com/" processContents="lax"/></xs:openContent>
            {derived_seq}
          </xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="doc" type="R"/>
        </xs:schema>"#
        )
    };
    // Widening suffix -> interleave with a required element is an invalid restriction (open019).
    crate::support::bad_schema(
        &mk(r#"<xs:sequence><xs:element name="a"/></xs:sequence>"#),
        "may not widen suffix open content",
    );
    // With an empty content model there is nothing to interleave with, so it is valid (open020).
    ok(&mk("<xs:sequence/>"), "<doc/>");
}

const ABSTRACT_TYPE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="Shape" abstract="true">
    <xs:sequence><xs:element name="id" type="xs:int"/></xs:sequence>
  </xs:complexType>
  <xs:complexType name="Circle">
    <xs:complexContent>
      <xs:extension base="Shape">
        <xs:sequence><xs:element name="r" type="xs:int"/></xs:sequence>
      </xs:extension>
    </xs:complexContent>
  </xs:complexType>
  <xs:element name="shape" type="Shape"/>
</xs:schema>"#;

#[test]
fn abstract_type_requires_xsi_type() {
    // Abstract declared type needs an xsi:type naming a concrete derived type.
    ok(
        ABSTRACT_TYPE,
        r#"<shape xsi:type="Circle" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><id>1</id><r>2</r></shape>"#,
    );
    // No xsi:type -> the abstract type cannot be instantiated.
    bad(ABSTRACT_TYPE, "<shape><id>1</id></shape>");
}

const FINAL_DERIV: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="Base" final="extension">
    <xs:sequence><xs:element name="a" type="xs:int"/></xs:sequence>
  </xs:complexType>
  <xs:complexType name="Ext">
    <xs:complexContent>
      <xs:extension base="Base"><xs:sequence><xs:element name="b" type="xs:int"/></xs:sequence></xs:extension>
    </xs:complexContent>
  </xs:complexType>
  <xs:element name="e" type="Ext"/>
</xs:schema>"#;

#[test]
fn final_blocks_derivation() {
    let e = compile_and_validate(FINAL_DERIV, "<e><a>1</a><b>2</b></e>", |_| None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("final"), "{e:?}");
}

#[test]
fn complex_restriction_inherits_base_attribute_uses() {
    // A complexContent restriction's {attribute uses} are the base's, overlaid by the
    // restriction's: unmentioned base attributes are inherited, a same-named local attribute
    // narrows, and use="prohibited" removes one (XSD §3.4.2; XSTS suntest/test009).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="base">
            <xs:attribute name="a" type="xs:string"/>
            <xs:attribute name="b" type="xs:string"/>
            <xs:attribute name="c" type="xs:string"/>
        </xs:complexType>
        <xs:element name="deflt">
            <xs:complexType><xs:complexContent>
                <xs:restriction base="base"/>
            </xs:complexContent></xs:complexType>
        </xs:element>
        <xs:element name="prohibit">
            <xs:complexType><xs:complexContent>
                <xs:restriction base="base">
                    <xs:attribute name="c" use="prohibited"/>
                </xs:restriction>
            </xs:complexContent></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // The restriction with no explicit attributes inherits a, b, c from the base.
    ok(schema, r#"<deflt a="x" b="y" c="z"/>"#);
    // Inherited attributes a and b are allowed; prohibited c is rejected.
    ok(schema, r#"<prohibit a="x" b="y"/>"#);
    bad(schema, r#"<prohibit a="x" c="z"/>"#);
}

#[test]
fn simple_content_named_simple_base_is_preserved() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="MyInt"><xs:restriction base="xs:int"/></xs:simpleType>
      <xs:element name="v"><xs:complexType><xs:simpleContent><xs:extension base="MyInt"/></xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<v>7</v>");
    bad(schema, "<v>abc</v>");
}

#[test]
fn all_group_restriction_by_substitution_group_members() {
    use exemel::xsd::SchemaOptions;
    // XSD 1.1 §3.9.6 clause 2.1: a base all-group element that is a substitution-group affiliation
    // acts as a choice of its members. A restriction may replace it with its members, whose summed
    // occurrences must fit the base element's range (Occurrence Range OK; XSTS saxonData
    // All/all221 valid, all224 invalid).
    let schema = |a1max: &str, a2max: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="b"><xs:all>
        <xs:element ref="a" minOccurs="10" maxOccurs="20"/>
        <xs:element name="q" minOccurs="0" maxOccurs="5"/>
      </xs:all></xs:complexType>
      <xs:complexType name="r"><xs:complexContent>
        <xs:restriction base="b"><xs:all>
          <xs:element ref="A1" minOccurs="6" maxOccurs="{a1max}"/>
          <xs:element ref="A2" minOccurs="6" maxOccurs="{a2max}"/>
        </xs:all></xs:restriction>
      </xs:complexContent></xs:complexType>
      <xs:element name="doc" type="r"/>
      <xs:element name="a"/>
      <xs:element name="A1" substitutionGroup="a"/>
      <xs:element name="A2" substitutionGroup="a"/>
    </xs:schema>"#
        )
    };
    // Valid: summed max 8+8=16 <= base max 20, summed min 6+6=12 >= base min 10.
    assert!(
        crate::support::compile_str_with_options(
            schema("8", "8"),
            |_| None,
            &SchemaOptions::default()
        )
        .is_ok()
    );
    // Invalid: summed max 15+15=30 > base max 20.
    assert!(
        crate::support::compile_str_with_options(
            schema("15", "15"),
            |_| None,
            &SchemaOptions::default()
        )
        .is_err()
    );
}

#[test]
fn choice_restricting_all_is_valid_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A derived xs:choice restricting a base xs:all has no structural case in XSD 1.0 (invalid), but
    // under XSD 1.1's semantic restriction it is valid when every branch is subsumed by the base all
    // (each produced element within range, all base-required elements covered; XSTS saxonData
    // All/all231,all232).
    let schema = |body: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="b"><xs:all>
        <xs:element name="a" minOccurs="0" maxOccurs="5"/>
        <xs:element name="b" minOccurs="1" maxOccurs="5"/>
        <xs:element name="c" minOccurs="0" maxOccurs="unbounded"/>
      </xs:all></xs:complexType>
      <xs:complexType name="r"><xs:complexContent>
        <xs:restriction base="b"><xs:choice>{body}</xs:choice></xs:restriction>
      </xs:complexContent></xs:complexType>
      <xs:element name="doc" type="r"/>
    </xs:schema>"#
        )
    };
    let v = |s: String, ver: SchemaVersion| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(ver),
        )
    };
    // Both branches cover the required "b" within range -> valid under 1.1, invalid under 1.0.
    let ok_body = r#"<xs:sequence><xs:element name="c" minOccurs="1" maxOccurs="1"/><xs:element name="b" minOccurs="3" maxOccurs="4"/></xs:sequence><xs:sequence><xs:element name="a" minOccurs="1" maxOccurs="1"/><xs:element name="b" minOccurs="3" maxOccurs="4"/></xs:sequence>"#;
    assert!(v(schema(ok_body), SchemaVersion::Xsd11).is_ok());
    assert!(v(schema(ok_body), SchemaVersion::Xsd10).is_err());
    // A branch that omits the required "b" is not subsumed -> invalid even under 1.1.
    let bad_body = r#"<xs:element name="a" minOccurs="0" maxOccurs="5"/><xs:element name="c"/>"#;
    assert!(v(schema(bad_body), SchemaVersion::Xsd11).is_err());
}

#[test]
fn simple_content_restriction_of_mixed_emptiable_base() {
    // XSD §3.4.6 clause 2.2.2.2: a simpleContent restriction may derive from a complex base with
    // mixed content whose particle is emptiable — the restriction reduces it to simple content
    // (XSTS CTA/cta0001, typeAlternatives/s3_12v01).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="base" mixed="true">
        <xs:sequence><xs:any processContents="skip" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
        <xs:attribute name="k" type="xs:string"/>
      </xs:complexType>
      <xs:complexType name="derived"><xs:simpleContent>
        <xs:restriction base="base"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction>
      </xs:simpleContent></xs:complexType>
    </xs:schema>"#;
    assert!(crate::support::compile_str(schema, |_| None).is_ok());
    // A non-mixed element-only base is still rejected (its content is not reducible to simple).
    let bad_base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="base"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:complexType>
      <xs:complexType name="derived"><xs:simpleContent>
        <xs:restriction base="base"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction>
      </xs:simpleContent></xs:complexType>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad_base, |_| None).is_err());
}

#[test]
fn xsd11_restriction_by_language_inclusion() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 §3.4.6.4 (cos-content-act-restrict): a restriction is valid when the derived content
    // model's language is a subset of the base's, even when the structural heuristic cannot see it —
    // here `a?` restricting `(a|b)?` (XSTS Particles_w3c/particlesHa161). Invalid under XSD 1.0's
    // structural §3.9.6 (element-vs-choice occurrence).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="base"><xs:sequence>
        <xs:choice minOccurs="0">
          <xs:element name="a" type="xs:string"/>
          <xs:element name="b" type="xs:string"/>
        </xs:choice>
      </xs:sequence></xs:complexType>
      <xs:complexType name="derived"><xs:complexContent>
        <xs:restriction base="base"><xs:sequence>
          <xs:element name="a" type="xs:string" minOccurs="0"/>
        </xs:sequence></xs:restriction>
      </xs:complexContent></xs:complexType>
      <xs:element name="doc" type="derived"/>
    </xs:schema>"#;
    let v11 = crate::support::compile_str_with_options(
        schema,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    );
    assert!(
        v11.is_ok(),
        "1.1 accepts a?-restricts-(a|b)? by language inclusion: {v11:?}"
    );
    // A restriction that introduces an element absent from the base is still rejected under 1.1.
    let bad = schema.replace(
        r#"<xs:element name="a" type="xs:string" minOccurs="0"/>
        </xs:sequence></xs:restriction>"#,
        r#"<xs:element name="c" type="xs:string" minOccurs="0"/>
        </xs:sequence></xs:restriction>"#,
    );
    assert!(
        crate::support::compile_str_with_options(
            &bad,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_err()
    );
}

#[test]
fn xsd11_all_extension_merges_unordered() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 cos-ct-extends: extending an xs:all base with an xs:all merges into ONE unordered all
    // group (not two ordered blocks), preserving the base group's minOccurs (XSTS All/all314).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="ProductType"><xs:all minOccurs="0">
        <xs:element name="child1"/>
      </xs:all></xs:complexType>
      <xs:complexType name="ExtendedProductType"><xs:complexContent>
        <xs:extension base="ProductType"><xs:all minOccurs="0">
          <xs:element name="child2"/>
        </xs:all></xs:extension>
      </xs:complexContent></xs:complexType>
      <xs:element name="product" type="ExtendedProductType"/>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(
        v("<product><child1/><child2/></product>").is_ok(),
        "in order"
    );
    assert!(
        v("<product><child2/><child1/></product>").is_ok(),
        "reversed (unordered all)"
    );
    assert!(v("<product/>").is_ok(), "empty (group minOccurs=0)");
    assert!(
        v("<product><child1/></product>").is_err(),
        "child1 alone: child2 missing"
    );
    assert!(
        v("<product><child2/></product>").is_err(),
        "child2 alone: child1 missing"
    );
}

#[test]
fn simple_content_restriction_inline_simple_type_is_the_value_type() {
    // A simpleContent restriction of a (mixed) complex base whose value type is narrowed by an
    // inline <xs:simpleType> uses that inline type as the content value type (XSTS CTA/cta0001).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="msg" mixed="true">
        <xs:sequence><xs:any processContents="skip" minOccurs="0" maxOccurs="unbounded"/></xs:sequence>
        <xs:attribute name="kind" type="xs:string"/>
      </xs:complexType>
      <xs:complexType name="msgDate">
        <xs:simpleContent>
          <xs:restriction base="msg">
            <xs:simpleType><xs:restriction base="xs:date"/></xs:simpleType>
          </xs:restriction>
        </xs:simpleContent>
      </xs:complexType>
      <xs:element name="m" type="msg">
        <xs:alternative test="@kind='date'" type="msgDate"/>
      </xs:element>
    </xs:schema>"#;
    // With @kind='date' the msgDate alternative selects and validates the content as xs:date.
    ok(schema, r#"<m kind="date">2007-11-11</m>"#);
    bad(schema, r#"<m kind="date">not-a-date</m>"#);
}

#[test]
fn element_restriction_name_and_type_ok() {
    // §3.9.6 Elt:Elt NameAndTypeOK: in a complexContent restriction, a same-named element's type
    // must be validly derived from the base element's type.
    let ct = |defs: &str, c1_base: &str, c1_derived: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{defs}
          <xs:complexType name="B"><xs:choice><xs:element name="c1" type="{c1_base}"/></xs:choice></xs:complexType>
          <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="{c1_derived}"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="doc" type="R"/>
        </xs:schema>"#
        )
    };
    let ok_schema = |s: &str| {
        assert!(
            crate::support::compile_str(s, |_| None).is_ok(),
            "expected valid schema"
        );
    };
    let bad_schema = |s: &str| {
        assert!(
            crate::support::compile_str(s, |_| None).is_err(),
            "expected invalid schema"
        );
    };
    // A union with *inline* members: a separate restriction of integer is not derived from either
    // anonymous member (nor from the union) -> invalid (XSTS Particles_w3c/particlesIk025).
    let inline_union = r#"<xs:simpleType name="U"><xs:union><xs:simpleType><xs:restriction base="xs:integer"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
      <xs:simpleType name="S"><xs:restriction base="xs:integer"/></xs:simpleType>"#;
    bad_schema(&ct(inline_union, "U", "S"));
    // A union with *named* members: a type derived from a member (xs:int from xs:integer) is a valid
    // restriction (XSTS Simple/simple012 "union subtype is substitutable").
    let named_union =
        r#"<xs:simpleType name="U"><xs:union memberTypes="xs:integer xs:string"/></xs:simpleType>"#;
    ok_schema(&ct(named_union, "U", "xs:int"));
    // An anySimpleType base admits any restricting type (XSTS SimpleType_w3c/stZ067).
    ok_schema(&ct("", "xs:anySimpleType", "xs:string"));
    // xs:ENTITY validly derives from xs:string (alias built-in derivation; particlesHa120).
    ok_schema(&ct("", "xs:string", "xs:ENTITY"));
}

#[test]
fn restriction_nonpointless_group_cannot_restrict_element() {
    // §3.9.6 Particle Valid (Restriction): a single-particle group whose own occurrence is not {1,1}
    // is not a pointless wrapper, so it cannot map onto a single base element — no valid restriction
    // exists in XSD 1.0 (XSTS Particles_w3c/particlesHb011).
    let c = |branch: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="B"><xs:choice>
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice></xs:complexType>
          <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice>
            {branch}
          </xs:choice></xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="doc" type="R"/>
        </xs:schema>"#
        )
    };
    let compile = |s: &str| crate::support::compile_str(s, |_| None);
    // A sequence{1,2} branch (non-unit occurrence) restricting element a is invalid.
    assert!(
        compile(&c(
            r#"<xs:sequence maxOccurs="2"><xs:element name="a" type="xs:string"/></xs:sequence>"#
        ))
        .is_err()
    );
    // A pointless {1,1} single-particle sequence wrapping element a is a valid restriction.
    assert!(
        compile(&c(
            r#"<xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence>"#
        ))
        .is_ok()
    );
}

#[test]
fn restriction_pointless_particle_flatten_exposes_arity_mismatch() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // §3.9.6 pointless-particle elimination: the derived choice's single {1,1} branch is a {1,1}
    // sequence, which flattens into the enclosing sequence, so its three optional elements become
    // top-level derived particles the base's single choice slot cannot absorb -> invalid under XSD
    // 1.0's syntactic Recurse, but valid under XSD 1.1's semantic subsumption (XSTS
    // Particles_w3c/particlesZ023).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="A" type="xs:string"/>
      <xs:element name="B" type="xs:string"/>
      <xs:complexType name="base"><xs:sequence>
        <xs:element ref="A"/><xs:element ref="B"/>
        <xs:choice>
          <xs:sequence>
            <xs:element name="AAA" minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="BBB" minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="CCC" minOccurs="0" maxOccurs="unbounded"/>
          </xs:sequence>
          <xs:sequence>
            <xs:element name="AAAA" minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="BBBB" minOccurs="0" maxOccurs="unbounded"/>
          </xs:sequence>
        </xs:choice>
      </xs:sequence></xs:complexType>
      <xs:complexType name="derived"><xs:complexContent><xs:restriction base="base"><xs:sequence>
        <xs:element ref="A"/><xs:element ref="B"/>
        <xs:choice>
          <xs:sequence>
            <xs:element name="AAA" minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="BBB" minOccurs="0" maxOccurs="unbounded"/>
            <xs:element name="CCC" minOccurs="0" maxOccurs="unbounded"/>
          </xs:sequence>
        </xs:choice>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="doc" type="derived"/>
    </xs:schema>"#;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v10).is_err(),
        "invalid under XSD 1.0"
    );
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "valid under XSD 1.1"
    );
}

#[test]
fn restriction_of_all_must_cover_required_members() {
    // A restriction of a base xs:all must keep every required (minOccurs>0) member producible;
    // dropping a required base element makes L(derived) not a subset of L(base) (XSTS All/all214).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = |derived: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="b"><xs:all>
            <xs:element name="a" minOccurs="0" maxOccurs="5"/>
            <xs:element name="b" minOccurs="1" maxOccurs="5"/>
            <xs:element name="c" minOccurs="2" maxOccurs="unbounded"/>
            <xs:element name="d" minOccurs="1"/>
          </xs:all></xs:complexType>
          <xs:complexType name="r"><xs:complexContent><xs:restriction base="b">
            {derived}
          </xs:restriction></xs:complexContent></xs:complexType>
        </xs:schema>"#
        )
    };
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // Derived sequence drops required 'd' -> invalid.
    let drops_d = r#"<xs:sequence><xs:element name="b" minOccurs="2" maxOccurs="4"/><xs:element name="c" minOccurs="2" maxOccurs="4"/></xs:sequence>"#;
    assert!(crate::support::compile_str_with_options(schema(drops_d), |_| None, &v11()).is_err());
    // Derived that keeps b, c, d is fine.
    let keeps = r#"<xs:sequence><xs:element name="b" minOccurs="2" maxOccurs="4"/><xs:element name="c" minOccurs="2" maxOccurs="4"/><xs:element name="d"/></xs:sequence>"#;
    assert!(crate::support::compile_str_with_options(schema(keeps), |_| None, &v11()).is_ok());
}

#[test]
fn extension_appends_elements_after_a_nullable_base_wildcard() {
    // A complexContent extension whose base content is `any*` (nullable) and which appends a
    // sequence must let the base wildcard match zero children so the appended elements are matched
    // by name; the reachability matcher must propagate the "consumed nothing" outcome of a required
    // group wrapping only optional particles (XSTS ibmData/S3_12/s3_12v09).
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:complexType name="base"><xs:sequence>
        <xs:any processContents="lax" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="der"><xs:complexContent>
        <xs:extension base="base"><xs:sequence>
          <xs:element name="a" type="xs:string"/>
          <xs:element name="b" type="xs:string"/>
        </xs:sequence></xs:extension>
      </xs:complexContent></xs:complexType>
      <xs:element name="e" type="der"/>
    </xs:schema>"#;
    // The base any* matches zero, then a, b match the appended particles.
    assert!(
        compile_and_validate_configured(schema, r#"<e><a>x</a><b>y</b></e>"#, |_| None, &v11())
            .is_ok()
    );
    // The any* may also absorb a leading foreign element before a, b.
    assert!(
        compile_and_validate_configured(schema, r#"<e><z/><a>x</a><b>y</b></e>"#, |_| None, &v11())
            .is_ok()
    );
    // Missing the required trailing `b` is still invalid.
    assert!(
        compile_and_validate_configured(schema, r#"<e><a>x</a></e>"#, |_| None, &v11())
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn empty_content_type_forbids_whitespace_text() {
    // A non-mixed *empty* content type (an empty sequence with no open content) forbids all
    // character content, whitespace included (cvc-complex-type 2.1; XSTS saxonData/Open/open012.n3).
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:sequence/></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(compile_and_validate_configured(schema, "<doc/>", |_| None, &v11()).is_ok());
    assert!(
        compile_and_validate_configured(schema, "<doc>\n  </doc>", |_| None, &v11())
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A mixed empty type permits character content.
    let mixed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType mixed="true"><xs:sequence/></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(compile_and_validate_configured(mixed, "<doc>  text </doc>", |_| None, &v11()).is_ok());
}

#[test]
fn simple_content_restriction_of_complex_base_applies_its_facets() {
    // A simpleContent restriction of a complex base narrows the base's simple value with its own
    // facets; the enumeration must be enforced, not discarded (XSTS ibmData/S3_12/s3_12ii03).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="x" type="S"/>
      <xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string">
        <xs:attribute name="k" type="xs:string"/></xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="S"><xs:simpleContent><xs:restriction base="B">
        <xs:enumeration value="square"/></xs:restriction></xs:simpleContent></xs:complexType>
    </xs:schema>"#;
    assert!(
        crate::support::compile_and_validate(schema, r#"<x k="a">square</x>"#, |_| None).is_ok()
    );
    assert!(
        crate::support::compile_and_validate(schema, r#"<x k="a">notsquare</x>"#, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn restriction_may_name_a_substitution_group_member_of_a_base_head() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A complexContent restriction may introduce an element that is a substitution-group member of a
    // base element head; the member need not be declared globally in the derived model, and a local
    // declaration of the member's name counts (XSD 1.1, bug 5296; XSTS All/all226).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:complexType name="b"><xs:all>
        <xs:element ref="a" minOccurs="10" maxOccurs="unbounded"/>
        <xs:element name="b" minOccurs="0" maxOccurs="5"/>
        <xs:element name="c" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="d" minOccurs="0" maxOccurs="1"/>
      </xs:all></xs:complexType>
      <xs:complexType name="r"><xs:complexContent><xs:restriction base="b"><xs:all>
        <xs:element name="A1" minOccurs="6" maxOccurs="15"/>
        <xs:element name="A2" minOccurs="6" maxOccurs="15"/>
        <xs:element name="c" minOccurs="21" maxOccurs="22"/>
      </xs:all></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="a"/>
      <xs:element name="A1" substitutionGroup="a"/>
      <xs:element name="A2" substitutionGroup="a"/>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok());
    // Elements that are NOT members of any base head are still rejected.
    let bad = schema
        .replace(
            r#"<xs:element name="A1" substitutionGroup="a"/>"#,
            r#"<xs:element name="A1"/>"#,
        )
        .replace(
            r#"<xs:element name="A2" substitutionGroup="a"/>"#,
            r#"<xs:element name="A2"/>"#,
        );
    assert!(crate::support::compile_str_with_options(&bad, |_| None, &v11).is_err());
}

#[test]
fn sequence_with_nested_choice_may_restrict_a_base_all() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A derived sequence (with a nested choice of base all-members) restricting a base xs:all is a
    // valid restriction under XSD 1.1 semantic subsumption (XSTS All/all234).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:complexType name="b"><xs:all>
        <xs:element name="a" minOccurs="0" maxOccurs="5"/>
        <xs:element name="b" minOccurs="1" maxOccurs="5"/>
        <xs:element name="c" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="d" minOccurs="0" maxOccurs="1"/>
      </xs:all></xs:complexType>
      <xs:complexType name="r"><xs:complexContent><xs:restriction base="b"><xs:sequence>
        <xs:element name="b" minOccurs="1" maxOccurs="3"/>
        <xs:choice>
          <xs:element name="d" minOccurs="1" maxOccurs="1"/>
          <xs:element name="c" minOccurs="1" maxOccurs="1"/>
          <xs:element name="a" minOccurs="1" maxOccurs="1"/>
        </xs:choice>
        <xs:element name="b" minOccurs="1" maxOccurs="2"/>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok());
    // A nested choice branch naming an element absent from the base all is still rejected.
    let bad = schema.replace(
        r#"<xs:element name="a" minOccurs="1" maxOccurs="1"/>"#,
        r#"<xs:element name="zzz" minOccurs="1" maxOccurs="1"/>"#,
    );
    assert!(crate::support::compile_str_with_options(&bad, |_| None, &v11).is_err());
}

#[test]
fn element_restricting_choice_branch_honors_the_1_0_single_branch_occurrence() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A derived element restricting a base repeating choice maps (XSD 1.0 RecurseAsIfGroup) to a
    // SINGLE branch, so its max must fit that branch's max — not the choice-repeated total. So
    // element(0..unbounded) restricting choice(0..unbounded){element(1), any} is invalid in XSD 1.0
    // but valid under XSD 1.1 semantic subsumption (XSTS Particles_w3c/particlesZ001).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="u" xmlns:u="u">
      <xs:complexType name="Base"><xs:sequence>
        <xs:choice minOccurs="0" maxOccurs="unbounded">
          <xs:element name="element"/><xs:element name="any"/>
        </xs:choice></xs:sequence></xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="u:Base"><xs:sequence>
        <xs:element name="element" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v10).is_err(),
        "invalid restriction in 1.0"
    );
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "valid restriction in 1.1"
    );
}

#[test]
fn sequence_group_restricting_a_multi_branch_choice_must_produce_the_whole_branch() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A derived choice with a single repeated group-ref branch collapses to that group, which must
    // then restrict the base choice branch-by-branch (MapAndSum): a base branch that is a sequence
    // with a required member the derived group cannot wholly produce makes it invalid in XSD 1.0
    // (valid in 1.1 by semantic subsumption) — XSTS Group_w3c/groupH021v.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="A"><xs:choice>
        <xs:group ref="x" maxOccurs="unbounded"/>
        <xs:group ref="y" maxOccurs="unbounded"/>
      </xs:choice></xs:complexType>
      <xs:group name="x"><xs:sequence>
        <xs:element name="x1"/><xs:element name="x2"/>
      </xs:sequence></xs:group>
      <xs:group name="y"><xs:choice>
        <xs:element name="y1"/><xs:element name="y2"/>
      </xs:choice></xs:group>
      <xs:element name="elem"><xs:complexType><xs:complexContent><xs:restriction base="A">
        <xs:choice><xs:group ref="x" maxOccurs="unbounded"/></xs:choice>
      </xs:restriction></xs:complexContent></xs:complexType></xs:element>
    </xs:schema>"#;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v10).is_err(),
        "invalid restriction in 1.0"
    );
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "valid restriction in 1.1"
    );
}

#[test]
fn simplecontent_restriction_may_not_stay_anysimpletype_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 (W3C bug 14559): a simpleContent restriction may not leave the content type as the ur
    // simple type xs:anySimpleType. t1 extends anySimpleType (content = anySimpleType); t2 restricts
    // t1 without narrowing -> invalid in 1.1, valid in 1.0 (XSTS SimpleType_w3c/stZ007).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="t1"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
      <xs:complexType name="t2"><xs:simpleContent><xs:restriction base="t1"/></xs:simpleContent></xs:complexType>
      <xs:element name="e" type="t2"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_ok()
    );
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_err()
    );

    // A restriction that DOES narrow to a definite simple type (an inline simpleType) is valid.
    let narrowed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="t1"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>
      <xs:complexType name="t2"><xs:simpleContent><xs:restriction base="t1">
        <xs:simpleType><xs:restriction base="xs:string"><xs:maxLength value="5"/></xs:restriction></xs:simpleType>
      </xs:restriction></xs:simpleContent></xs:complexType>
      <xs:element name="e" type="t2"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            narrowed,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
}

#[test]
fn xsd10_mapandsum_occurrence_sum_rejects_single_branch_choice_restriction() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.0 §3.9.6 MapAndSum clause 2: when a derived sequence restricts a base choice, the pair
    // (R.min * n, R.max * n) (n = number of derived particles) must be a valid occurrence
    // restriction of the base choice's (min, max). A derived single-branch choice collapses to a
    // repeated group whose summed minimum (0) is below the base choice's minimum (1) -> invalid in
    // XSD 1.0, valid in XSD 1.1's semantic subset (XSTS Particles_w3c/particlesZ024).
    let schema = r#"<xs:schema targetNamespace="u" xmlns="u" xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:group name="G1"><xs:sequence>
        <xs:element name="AA" minOccurs="0" maxOccurs="unbounded"/>
        <xs:element name="BB" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:group>
      <xs:group name="G2"><xs:sequence>
        <xs:element name="CC" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:group>
      <xs:complexType name="base"><xs:sequence>
        <xs:element name="A"/>
        <xs:choice>
          <xs:group ref="G1" minOccurs="0" maxOccurs="unbounded"/>
          <xs:group ref="G2" minOccurs="0" maxOccurs="unbounded"/>
        </xs:choice>
      </xs:sequence></xs:complexType>
      <xs:complexType name="derived"><xs:complexContent><xs:restriction base="base"><xs:sequence>
        <xs:element name="A"/>
        <xs:choice><xs:group ref="G1" minOccurs="0"/></xs:choice>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="doc" type="derived"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
}

#[test]
fn final_base_is_diagnosed_by_the_schema_check_pass_for_simple_content_restriction() {
    // `compile` rejects a final base for complexContent extension and restriction and for
    // simpleContent *extension*, but not for simpleContent *restriction* — for which the
    // schema-check pass is the only diagnosis.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="B" final="restriction">
        <xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent>
      </xs:complexType>
      <xs:complexType name="D">
        <xs:simpleContent><xs:restriction base="B"/></xs:simpleContent>
      </xs:complexType>
      <xs:element name="r" type="D"/>
    </xs:schema>"#;
    let err = compile_and_validate(schema, "<r>x</r>", |_| None)
        .map_or_else(|e| format!("{e}"), |()| String::new());
    assert!(err.contains("(base is final)"), "{err}");

    // The same derivation from a base that is not final is accepted, so the test is discriminating
    // rather than merely observing that the schema is rejected for some other reason.
    assert!(
        compile_and_validate(
            schema.replace(r#" final="restriction""#, ""),
            "<r>x</r>",
            |_| None
        )
        .is_ok()
    );
}

/// Derivation Valid (Extension): a `simpleType` whose `{final}` contains `extension` may not be the
/// base of a `simpleContent` extension (XSTS SimpleType_w3c/stZ041, 1.1 Simple/simple004,005). The
/// `final` value itself stays tolerated (Bugzilla 4064) — only the *extension of it* is rejected.
#[test]
fn simple_type_final_extension_blocks_simple_content_extension() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // `myType` is final for extension → extending it via simpleContent is a schema error.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:simpleType name="myType" final="extension"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:complexType name="ct"><xs:simpleContent><xs:extension base="myType"><xs:anyAttribute/></xs:extension></xs:simpleContent></xs:complexType>
            <xs:element name="e" type="ct"/>
        </xs:schema>"#
    ), |_| None)
    .is_err());
    // Without the `final`, the very same extension is valid.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:simpleType name="myType"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:complexType name="ct"><xs:simpleContent><xs:extension base="myType"><xs:anyAttribute/></xs:extension></xs:simpleContent></xs:complexType>
            <xs:element name="e" type="ct"/>
        </xs:schema>"#
    ), |_| None)
    .is_ok());
    // `final="restriction"` blocks restriction, not extension, so a simpleContent extension of a
    // type that is final only for restriction stays valid.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:simpleType name="myType" final="restriction"><xs:restriction base="xs:string"/></xs:simpleType>
            <xs:complexType name="ct"><xs:simpleContent><xs:extension base="myType"/></xs:simpleContent></xs:complexType>
        </xs:schema>"#
    ), |_| None)
    .is_ok());
}

/// complexType/@mixed and complexContent/@mixed, when both present, must agree (XSTS
/// Complex/complex001).
#[test]
fn complex_type_and_complex_content_mixed_must_agree() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:complexType name="B"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            <xs:complexType name="D" mixed="false"><xs:complexContent mixed="true">
              <xs:restriction base="B"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:restriction>
            </xs:complexContent></xs:complexType>
        </xs:schema>"#
    ), |_| None)
    .is_err());
    // Agreeing values (both mixed) are fine.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:complexType name="B" mixed="true"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>
            <xs:complexType name="D" mixed="true"><xs:complexContent mixed="true">
              <xs:restriction base="B"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:restriction>
            </xs:complexContent></xs:complexType>
        </xs:schema>"#
    ), |_| None)
    .is_ok());
}

/// A simpleContent restriction may not relax a required base attribute to optional (Attribute Use
/// restriction; XSTS Particles_w3c/particlesZ030_d).
#[test]
fn simple_content_restriction_may_not_relax_required_attribute() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}>
            <xs:complexType name="cs"><xs:simpleContent><xs:extension base="xs:string">
              <xs:attribute name="a" use="required"/>
            </xs:extension></xs:simpleContent></xs:complexType>
            <xs:complexType name="csD"><xs:simpleContent><xs:restriction base="cs">
              <xs:attribute name="a" use="optional"/>
            </xs:restriction></xs:simpleContent></xs:complexType>
        </xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
    // Keeping the attribute required is valid.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}>
            <xs:complexType name="cs"><xs:simpleContent><xs:extension base="xs:string">
              <xs:attribute name="a" use="required"/>
            </xs:extension></xs:simpleContent></xs:complexType>
            <xs:complexType name="csD"><xs:simpleContent><xs:restriction base="cs">
              <xs:attribute name="a" use="required"/>
            </xs:restriction></xs:simpleContent></xs:complexType>
        </xs:schema>"#
            ),
            |_| None
        )
        .is_ok()
    );
}

/// In a complexContent restriction, a derived element's type must derive from the base element's
/// type by *restriction* — NameAndTypeOK disallows extension (XSTS Particles_w3c/particlesIj008).
#[test]
fn element_type_in_restriction_may_not_use_extension() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // `bar` extends `foo`; using it where the base element has type `foo` is invalid in a restriction.
    let schema = |derived_type: &str| {
        format!(
            r#"<xs:schema {ns} targetNamespace="urn:t" xmlns:t="urn:t">
                 <xs:complexType name="foo"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
                 <xs:complexType name="bar"><xs:complexContent><xs:extension base="t:foo">
                   <xs:sequence><xs:element name="b"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>
                 <xs:complexType name="rfoo"><xs:complexContent><xs:restriction base="t:foo">
                   <xs:sequence><xs:element name="a"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
                 <xs:complexType name="B"><xs:choice><xs:element name="c" type="t:foo"/></xs:choice></xs:complexType>
                 <xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B">
                   <xs:choice><xs:element name="c" type="{derived_type}"/></xs:choice>
                 </xs:restriction></xs:complexContent></xs:complexType>
               </xs:schema>"#
        )
    };
    // Extension-derived type => invalid; restriction-derived (or the same) type => valid.
    assert!(crate::support::compile_str(schema("t:bar"), |_| None).is_err());
    assert!(crate::support::compile_str(schema("t:rfoo"), |_| None).is_ok());
    assert!(crate::support::compile_str(schema("t:foo"), |_| None).is_ok());
}

/// In a complexContent restriction, a derived element's `block` must be a superset of the base
/// element's. An element's {disallowed substitutions} has exactly three members, so `#all` equals
/// the explicit `substitution extension restriction`, which is therefore a valid superset of a base
/// `#all` (XSTS Particles_w3c/particlesIg004).
#[test]
fn element_block_all_equals_explicit_three_methods() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let schema = |derived_block: &str| {
        format!(
            r##"<xs:schema {ns} targetNamespace="urn:t" xmlns:t="urn:t">
                 <xs:complexType name="B"><xs:choice>
                   <xs:element name="e" block="#all"/>
                 </xs:choice></xs:complexType>
                 <xs:complexType name="R"><xs:complexContent>
                   <xs:restriction base="t:B"><xs:choice>
                     <xs:element name="e" block="{derived_block}"/>
                   </xs:choice></xs:restriction>
                 </xs:complexContent></xs:complexType>
               </xs:schema>"##
        )
    };
    // An element's {disallowed substitutions} has exactly three members, so `#all` is equivalent to
    // the explicit `substitution extension restriction`, which is therefore a valid superset of a
    // base `#all` (XSTS Particles_w3c/particlesIg004).
    assert!(
        crate::support::compile_str(schema("substitution extension restriction"), |_| { None })
            .is_ok()
    );
    // `#all` restricting `#all` is fine.
    assert!(crate::support::compile_str(schema("#all"), |_| None).is_ok());
    // Blocking only two of the three methods is not a superset of the base's `#all`.
    assert!(crate::support::compile_str(schema("extension restriction"), |_| None).is_err());
}

/// In a complexContent restriction, a derived element mapped onto a base `choice` (RecurseAsIfGroup)
/// must match one of the choice's branches; a non-substitutable element matching no branch is an
/// invalid restriction (XSTS Particles_w3c/particlesL009).
#[test]
fn element_restricting_a_choice_must_match_a_branch() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let schema = |derived_first: &str| {
        format!(
            r#"<xs:schema {ns} targetNamespace="urn:t" xmlns:t="urn:t">
                 <xs:complexType name="B"><xs:sequence>
                   <xs:choice><xs:element name="c1"/><xs:element name="c2"/></xs:choice>
                   <xs:element name="d"/>
                 </xs:sequence></xs:complexType>
                 <xs:complexType name="R"><xs:complexContent>
                   <xs:restriction base="t:B"><xs:sequence>
                     <xs:element name="{derived_first}"/>
                     <xs:element name="d"/>
                   </xs:sequence></xs:restriction>
                 </xs:complexContent></xs:complexType>
               </xs:schema>"#
        )
    };
    // `x` matches neither `c1` nor `c2` => invalid restriction of the choice.
    assert!(crate::support::compile_str(schema("x"), |_| None).is_err());
    // `c1` matches a branch => valid.
    assert!(crate::support::compile_str(schema("c1"), |_| None).is_ok());
}

/// Content-model subsumption (Particle Valid (Restriction)): a complexContent restriction may not
/// introduce an element the base does not permit, nor a wildcard broader than the base's; but
/// substitution-group members, maxOccurs=0 particles and imported bases stay valid (XSTS
/// Particles_w3c/particlesH*, particlesZ008, particlesJq010).
#[test]
fn content_model_restriction_subsumption() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Restriction introduces an element absent from the base.
    assert!(c(r#"<xs:complexType name="B"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="b"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // Valid narrowing restriction (drop one branch of a base choice).
    assert!(c(r#"<xs:complexType name="B"><xs:choice><xs:element name="a"/><xs:element name="b"/></xs:choice></xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="a"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
    // A phantom (maxOccurs=0) element is not treated as introduced content.
    assert!(c(r#"<xs:complexType name="B"><xs:sequence><xs:element name="a"/></xs:sequence></xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="a"/><xs:element name="z" minOccurs="0" maxOccurs="0"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
    // A substitution-group member may restrict its head.
    assert!(c(r#"<xs:element name="Head" abstract="true" type="xs:string"/>
      <xs:element name="Member" substitutionGroup="Head" type="xs:string"/>
      <xs:complexType name="B"><xs:sequence><xs:element ref="Head"/></xs:sequence></xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element ref="Member"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
}

/// A simpleContent derivation's base must have simple content, and the derivation may only add
/// attributes (a particle or a stray element is illegal) (XSTS ComplexType_w3c/ctE003,ctE011,ctD013).
#[test]
fn simple_content_derivation_rules() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Extension whose base is a complex type with element-only content.
    assert!(c(r#"<xs:complexType name="b"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType><xs:complexType name="d"><xs:simpleContent><xs:extension base="b"/></xs:simpleContent></xs:complexType>"#).is_err());
    // Extension of the ur-type anyType (complex content).
    assert!(c(r#"<xs:complexType name="d"><xs:simpleContent><xs:extension base="xs:anyType"/></xs:simpleContent></xs:complexType>"#).is_err());
    // A particle inside a simpleContent extension.
    assert!(c(r#"<xs:group name="g"><xs:sequence><xs:element name="e"/></xs:sequence></xs:group><xs:complexType name="d"><xs:simpleContent><xs:extension base="xs:string"><xs:group ref="g"/></xs:extension></xs:simpleContent></xs:complexType>"#).is_err());
    // A stray (non-facet) element inside a simpleContent restriction.
    assert!(c(r#"<xs:complexType name="b"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType><xs:complexType name="d"><xs:simpleContent><xs:restriction base="b"><xs:sequence/></xs:restriction></xs:simpleContent></xs:complexType>"#).is_err());
    // A well-formed simpleContent extension adding an attribute stays valid.
    assert!(c(r#"<xs:complexType name="d"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a"/></xs:extension></xs:simpleContent></xs:complexType>"#).is_ok());
}

/// A complexContent extension/restriction is a single content model: at most one model group and
/// at most one anyAttribute (XSTS ComplexType_w3c/ctG003,ctG004,ctG048).
#[test]
fn complex_content_single_content_model() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="b"><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType>"#;
    // Restriction with two model groups.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="x"/></xs:sequence><xs:choice><xs:element name="y"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Extension with two model groups.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:extension base="b"><xs:sequence><xs:element name="y"/></xs:sequence><xs:sequence><xs:element name="z"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#)).is_err());
    // Restriction with two anyAttribute.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="x"/></xs:sequence><xs:anyAttribute namespace="urn:a"/><xs:anyAttribute namespace="urn:b"/></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // A single model group stays valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:extension base="b"><xs:sequence><xs:element name="y"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A complexContent restriction whose minimum child count exceeds what the base can ever contain is
/// rejected (a sound necessary condition for Particle Valid (Restriction)) (XSTS
/// Particles_w3c/particlesHa021).
#[test]
fn restriction_cardinality_lower_bound() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Base permits exactly one element (a single wildcard); the restriction requires two.
    let base = "<xs:complexType name=\"b\"><xs:sequence><xs:any namespace=\"##any\"/></xs:sequence></xs:complexType>";
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e"/><xs:element name="e"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Restricting to a single element (within the base's one slot) stays valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A complexContent restriction may not make a non-nillable base element nillable (Element
/// Declarations Consistent) (XSTS Particles_w3c/particlesIa006).
#[test]
fn restriction_cannot_add_nillability() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" type="xs:string" nillable="false"/></xs:sequence></xs:complexType>"#;
    // Restriction turns the element nillable.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:string" nillable="true"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping it non-nillable stays valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// Structural Particle Valid (Restriction): a restriction may not reorder a base sequence, exceed a
/// base element's occurrence, lower a choice member's minimum below the base, nor introduce a
/// choice branch absent from the base (XSTS Particles_w3c/particlesIb004,particlesId003,particlesHb*).
#[test]
fn structural_particle_restriction() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Reordering a base sequence.
    let seqbase = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e1"/><xs:element name="e2"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{seqbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e2"/><xs:element name="e1"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Preserving order is valid.
    assert!(c(&format!(r#"{seqbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e1"/><xs:element name="e2"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
    // Exceeding a base element's maxOccurs.
    let occbase = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" maxOccurs="3"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{occbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" maxOccurs="5"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // A choice branch whose minimum drops below the base's.
    let choicebase = r#"<xs:complexType name="b"><xs:choice><xs:element name="e1" minOccurs="1"/><xs:element name="e2" minOccurs="1"/></xs:choice></xs:complexType>"#;
    assert!(c(&format!(r#"{choicebase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:choice><xs:element name="e1" minOccurs="0"/><xs:element name="e2" minOccurs="0"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Introducing a choice branch not present in the base.
    assert!(c(&format!(r#"{choicebase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:choice><xs:element name="e1"/><xs:element name="e9"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
}

/// Particle Valid (Restriction) is syntactic: a derived `all` may only restrict an `all`, and a
/// derived `choice` only a `choice`, so all→choice, all→sequence and choice→all are invalid, while
/// the valid sequence→choice / sequence→all mappings stay accepted (XSTS
/// Particles_w3c/particlesHb006,particlesHb007,particlesHb009; particlesV001,particlesU003).
#[test]
fn structural_particle_compositor_mapping() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let choicebase = r#"<xs:complexType name="b"><xs:choice><xs:element name="e1"/><xs:element name="e2"/></xs:choice></xs:complexType>"#;
    let choicebase2 = r#"<xs:complexType name="b"><xs:choice maxOccurs="2"><xs:element name="e1"/><xs:element name="e2"/></xs:choice></xs:complexType>"#;
    let allbase = r#"<xs:complexType name="b"><xs:all><xs:element name="e1"/><xs:element name="e2"/></xs:all></xs:complexType>"#;
    // all restricting a choice.
    assert!(c(&format!(r#"{choicebase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:all><xs:element name="e1"/><xs:element name="e2"/></xs:all></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // choice restricting an all.
    assert!(c(&format!(r#"{allbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:choice><xs:element name="e1"/><xs:element name="e2"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // sequence restricting a choice (whose occurrence admits both) is a valid mapping (MapAndSum).
    assert!(c(&format!(r#"{choicebase2}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e1"/><xs:element name="e2"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
    // sequence restricting an all is a valid mapping (RecurseUnordered).
    assert!(c(&format!(r#"{allbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e2"/><xs:element name="e1"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// NameAndTypeOK: a restriction may only retype a base element to a type derived from the base's
/// (following the built-in hierarchy and user restriction chains); unions and the ur-types stay
/// permissive (XSTS Particles_w3c/particlesIk002+, Additional_w3c/addB150).
#[test]
fn structural_element_type_derivation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:complexType>"#;
    // int is not derived from string.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:int"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // token is derived from string, so it is a valid retype.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:token"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
    // Retyping to a type derived from the ur-type stays valid.
    let anybase = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" type="xs:anyType"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{anybase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
    // A complex element type not derived from the base's complex type is rejected; retyping to an
    // *extension* of it is also rejected — NameAndTypeOK requires derivation by restriction only
    // (XSTS Particles_w3c/particlesIj003, particlesIj008).
    let ctbase = r#"<xs:complexType name="foo"><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType><xs:complexType name="bar"><xs:sequence><xs:element name="y"/></xs:sequence></xs:complexType><xs:complexType name="foo2"><xs:complexContent><xs:extension base="foo"><xs:sequence><xs:element name="z"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType><xs:complexType name="b"><xs:sequence><xs:element name="e" type="foo"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{ctbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="bar"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    assert!(c(&format!(r#"{ctbase}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="foo2"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Retyping to a genuine *restriction* of the base's complex type is accepted.
    let ctbase2 = r#"<xs:complexType name="foo"><xs:sequence><xs:element name="x"/></xs:sequence></xs:complexType><xs:complexType name="foo3"><xs:complexContent><xs:restriction base="foo"><xs:sequence><xs:element name="x"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType><xs:complexType name="b"><xs:sequence><xs:element name="e" type="foo"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{ctbase2}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="foo3"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// NameAndTypeOK block clause: a restriction may not drop a base element's disallowed substitutions
/// (XSTS Particles_w3c/particlesIg006).
#[test]
fn structural_element_block_superset() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" block="extension restriction"/></xs:sequence></xs:complexType>"#;
    // Derived drops "restriction" from the base's block set.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" block="extension"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping (or widening) the block set is valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" block="extension restriction substitution"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// In an `xs:all` restriction, a derived wildcard may not shadow a base explicit element (dropping
/// the element and re-admitting it through a lax/skip wildcard is not a valid restriction step),
/// unless the wildcard excludes the name via notQName; a sequence's ordering avoids the issue
/// (XSTS Wildcards_w3c/wild069, Wild/wild030, Wild/wild068).
#[test]
fn all_restriction_wildcard_shadows_base_element() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Base <all>{e?, f, any##local}; restriction <all>{f, any##local} -> the wildcard shadows e.
    assert!(c(r###"<xs:complexType name="b"><xs:all><xs:element name="e" type="xs:date" minOccurs="0"/><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax"/></xs:all></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:all><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax"/></xs:all></xs:restriction></xs:complexContent></xs:complexType>"###).is_err());
    // Same, but the wildcard excludes e via notQName -> valid.
    assert!(c(r###"<xs:complexType name="b"><xs:all><xs:element name="e" type="xs:date" minOccurs="0"/><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax"/></xs:all></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:all><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax" notQName="e"/></xs:all></xs:restriction></xs:complexContent></xs:complexType>"###).is_ok());
    // A sequence (ordered) does not shadow -> valid.
    assert!(c(r###"<xs:complexType name="b"><xs:sequence><xs:element name="e" type="xs:date" minOccurs="0"/><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax"/></xs:sequence></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="f" type="xs:integer"/><xs:any namespace="##local" processContents="lax"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"###).is_ok());
}

/// A complex type marked final for a derivation method may not be derived that way; a simpleContent
/// element type's value constraint must be valid against it (XSTS ComplexType_w3c/ctI006,
/// ElemDecl/valueConstraint00401).
#[test]
fn complex_type_final_and_simple_content_default() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Restricting a type final for restriction.
    assert!(c(r#"<xs:complexType name="b" final="restriction"><xs:sequence><xs:element name="e" minOccurs="0"/></xs:sequence></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // Extending a final="extension" complex type.
    assert!(c(r#"<xs:complexType name="b" final="extension"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType><xs:complexType name="d"><xs:complexContent><xs:extension base="b"><xs:sequence><xs:element name="f"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#).is_err());
    // An element default invalid against its simpleContent (boolean) type.
    assert!(c(r#"<xs:complexType name="answer"><xs:simpleContent><xs:extension base="xs:boolean"/></xs:simpleContent></xs:complexType><xs:element name="e" type="answer" default="Yes"/>"#).is_err());
    assert!(c(r#"<xs:complexType name="answer"><xs:simpleContent><xs:extension base="xs:boolean"/></xs:simpleContent></xs:complexType><xs:element name="e" type="answer" default="true"/>"#).is_ok());
}

/// A restriction may not permit fewer child occurrences than the base requires (XSTS
/// Particles_w3c/particlesJa003).
#[test]
fn restriction_min_cardinality_bound() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Base requires one element (a wildcard); the restriction makes its element optional.
    let base = "<xs:complexType name=\"b\"><xs:sequence><xs:any namespace=\"##any\"/></xs:sequence></xs:complexType>";
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" minOccurs="0"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping it required is valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A complexContent restriction may not change a base attribute from required to prohibited, nor
/// change its fixed value (XSD Attribute Use restriction; XSTS Attribute_w3c/attZ008,attZ012).
#[test]
fn attribute_restriction_use_and_fixed() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A required attribute may not be restricted to prohibited.
    assert!(c(r#"<xs:complexType name="B"><xs:attribute name="a" type="xs:string" use="required"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:attribute name="a" type="xs:string" use="prohibited"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // A fixed value may not change across a restriction.
    assert!(c(r#"<xs:complexType name="B"><xs:attribute name="a" type="xs:string" fixed="x"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:attribute name="a" type="xs:string" fixed="y"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // Keeping the same fixed value is valid.
    assert!(c(r#"<xs:complexType name="B"><xs:attribute name="a" type="xs:string" fixed="x"/></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:restriction base="B"><xs:attribute name="a" type="xs:string" fixed="x"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
}

/// ComplexType derivation-kind constraints: an extension may not turn a non-mixed base mixed
/// (ctF008/ctZ010a), a complexContent base must be a complex type (ctJ002), and a simpleContent
/// restriction base may not be a simple type (ctM001) (XSTS ComplexType_w3c).
#[test]
fn complex_type_derivation_kind_constraints() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // An extension of a non-mixed element-content base may not declare mixed="true".
    let elt = r#"<xs:complexType name="B"><xs:sequence><xs:element name="a" type="xs:string"/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{elt}<xs:complexType name="D"><xs:complexContent mixed="true"><xs:extension base="B"/></xs:complexContent></xs:complexType>"#)).is_err());
    // The same extension without adding mixed is valid.
    assert!(c(&format!(r#"{elt}<xs:complexType name="D"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>"#)).is_ok());
    // A complexContent base that is a simple type is invalid.
    assert!(c(r#"<xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="D"><xs:complexContent><xs:extension base="S"><xs:all><xs:element name="e" type="xs:string"/></xs:all></xs:extension></xs:complexContent></xs:complexType>"#).is_err());
    // A simpleContent restriction whose base is a plain simple type is invalid.
    assert!(c(r#"<xs:simpleType name="S"><xs:restriction base="xs:string"/></xs:simpleType><xs:complexType name="D"><xs:simpleContent><xs:restriction base="S"><xs:length value="5"/></xs:restriction></xs:simpleContent></xs:complexType>"#).is_err());
}

/// In a complexContent restriction, a derived element's type must derive from the base element's
/// type; a fresh list type is not derived from an unrelated named list (XSTS Particles_w3c/particlesIk).
#[test]
fn element_restriction_list_type_derivation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="L1"><xs:list itemType="xs:string"/></xs:simpleType><xs:simpleType name="L2"><xs:list itemType="xs:int"/></xs:simpleType>"#;
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="L1"/></xs:choice></xs:complexType>"#;
    // R restricts B but retypes c1 to an unrelated list L2 — invalid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="L2"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping the same element type is a valid restriction.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="L1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A complexContent restriction may not permit more total element occurrences than the base type's
/// maximum (XSTS Particles_w3c/particlesHa101).
#[test]
fn restriction_may_not_exceed_base_maximum() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // base allows exactly 2 children; derived can produce 3 -> invalid.
    let base = "<xs:complexType name=\"B\"><xs:sequence><xs:any namespace=\"##any\" minOccurs=\"2\" maxOccurs=\"2\"/></xs:sequence></xs:complexType>";
    assert!(c(&format!(r#"{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="e1" type="xs:string" minOccurs="2" maxOccurs="3"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // A derived model staying within the base maximum is valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence><xs:element name="e1" type="xs:string" minOccurs="2" maxOccurs="2"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// In a complexContent restriction, a list-typed derived element cannot restrict a base element
/// typed by a union of atomics (a list is not a member of such a union) (XSTS Particles_w3c/particlesIk008).
#[test]
fn element_restriction_list_not_union_member() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="U"><xs:union memberTypes="xs:float xs:integer"/></xs:simpleType><xs:simpleType name="L"><xs:list itemType="xs:string"/></xs:simpleType>"#;
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="U"/></xs:choice></xs:complexType>"#;
    // Retyping c1 to a list L (not a member of U) is invalid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="L"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping the union type is valid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="U"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A fresh union-typed derived element cannot restrict a base element typed by an unrelated union
/// (a fresh union is not a member of, nor derived from, the base union) (XSTS Particles_w3c/particlesIk011).
#[test]
fn element_restriction_fresh_union_not_derived() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="U1"><xs:union memberTypes="xs:integer xs:string"/></xs:simpleType><xs:simpleType name="U2"><xs:union memberTypes="xs:integer"/></xs:simpleType>"#;
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="U1"/></xs:choice></xs:complexType>"#;
    // Retyping c1 to an unrelated fresh union U2 is invalid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="U2"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping the union type is valid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="U1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// In a complexContent restriction, retyping an element to xs:anyType (a supertype) is not a valid
/// restriction of a union-typed base element (XSTS Particles_w3c/particlesIk015).
#[test]
fn element_restriction_to_anytype_from_union() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="U1"><xs:union memberTypes="xs:integer xs:string"/></xs:simpleType>"#;
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="U1"/></xs:choice></xs:complexType>"#;
    // Retyping c1 to anyType (a supertype of U1) is invalid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="xs:anyType"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Keeping the union type is valid.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="U1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A no-type derived element (implicit xs:anyType) is not a valid restriction of a typed base
/// element (XSTS Particles_w3c/particlesIk016).
#[test]
fn element_restriction_implicit_anytype() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let types = r#"<xs:simpleType name="U1"><xs:union memberTypes="xs:integer xs:string"/></xs:simpleType>"#;
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="U1"/></xs:choice></xs:complexType>"#;
    // R.c1 has no type -> implicit anyType -> invalid restriction of the union-typed base element.
    assert!(c(&format!(r#"{types}{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // A no-type element restricting a no-type base element is valid.
    let base2 = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1"/></xs:choice></xs:complexType>"#;
    assert!(c(&format!(r#"{base2}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

/// A complexContent restriction must preserve a base element's fixed value unchanged (XSD
/// NameAndTypeOK; XSTS Particles_w3c/particlesIk024).
#[test]
fn element_restriction_fixed_value_preserved() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="B"><xs:choice><xs:element name="c1" type="xs:string" fixed="xyz"/></xs:choice></xs:complexType>"#;
    // Changing the fixed value is invalid.
    assert!(c(&format!(r#"{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="xs:string" fixed="abc"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Dropping the fixed value is invalid.
    assert!(c(&format!(r#"{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="xs:string"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    // Preserving the fixed value is valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:choice><xs:element name="c1" type="xs:string" fixed="xyz"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
}

#[test]
fn extension_of_mixed_base_must_be_mixed() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:complexType name="b" mixed="true"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:complexType>"#;
    // Extension that adds a content particle but is not mixed -> invalid (XSTS ComplexType_w3c/ctZ010d).
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:extension base="b"><xs:sequence><xs:element name="e2" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#)).is_err());
    // The same extension marked mixed -> valid.
    assert!(c(&format!(r#"{base}<xs:complexType name="d" mixed="true"><xs:complexContent><xs:extension base="b"><xs:sequence><xs:element name="e2" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#)).is_ok());
    // An empty extension of a mixed base inherits its content type -> valid (XSTS ctZ012b).
    assert!(c(r#"<xs:complexType name="b" mixed="true"/><xs:complexType name="d"><xs:complexContent><xs:extension base="b"/></xs:complexContent></xs:complexType>"#).is_ok());
}

#[test]
fn element_restricting_choice_respects_branch_max() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |r: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:sequence><xs:choice><xs:element name="c1" minOccurs="2" maxOccurs="2"/><xs:element name="c2"/></xs:choice><xs:element name="d"/></xs:sequence></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:sequence>{r}<xs:element name="d"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // The base choice picks one branch once, so it yields at most two c1 elements; a derived
    // c1 with maxOccurs=3 cannot be produced (XSTS Particles_w3c/particlesL004).
    assert!(c(r#"<xs:element name="c1" minOccurs="3" maxOccurs="3"/>"#).is_err());
    // Two c1 (matching the branch's own bound) is a valid restriction.
    assert!(c(r#"<xs:element name="c1" minOccurs="2" maxOccurs="2"/>"#).is_ok());
}

#[test]
fn element_restricting_choice_branch_respects_block() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |bblock: &str, rblock: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:sequence><xs:choice><xs:element name="c1" block="{bblock}"/><xs:element name="c2"/></xs:choice></xs:sequence></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:sequence><xs:element name="c1" block="{rblock}"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // Restricting the c1 branch must keep a block superset: dropping the base's blocked derivation
    // re-enables it, which is invalid (XSTS Particles_w3c/particlesL014/L019/L022).
    assert!(c("#all", "extension").is_err());
    assert!(c("restriction", "extension").is_err());
    // Preserving (or widening) the block is valid.
    assert!(c("extension", "extension").is_ok());
    assert!(c("extension", "#all").is_ok());
}

#[test]
fn choice_restriction_order_independence_is_version_specific() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |branches: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:choice><xs:element name="c1"/><xs:element name="c2"/></xs:choice></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:choice>{branches}</xs:choice></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    // Reordering the base choice's branches is invalid under XSD 1.0's order-preserving RecurseLax
    // but valid under XSD 1.1's order-independent (semantic) restriction (XSTS
    // Particles_w3c/particlesT002).
    assert!(
        c(
            r#"<xs:element name="c2"/><xs:element name="c1"/>"#,
            SchemaVersion::Xsd10
        )
        .is_err()
    );
    assert!(
        c(
            r#"<xs:element name="c2"/><xs:element name="c1"/>"#,
            SchemaVersion::Xsd11
        )
        .is_ok()
    );
    // Dropping a branch (a subset in order) is valid in both.
    assert!(c(r#"<xs:element name="c1"/>"#, SchemaVersion::Xsd10).is_ok());
    assert!(
        c(
            r#"<xs:element name="c1"/><xs:element name="c2"/>"#,
            SchemaVersion::Xsd11
        )
        .is_ok()
    );
}

#[test]
fn all_restriction_order_independence_is_version_specific() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |members: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:all><xs:element name="a"/><xs:element name="b" minOccurs="0"/></xs:all></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:all>{members}</xs:all></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    // Reordering the members of an `all` restriction is order-independent in XSD 1.1 (valid) but
    // order-preserving in XSD 1.0 (invalid) (XSTS Particles_w3c/particlesS002).
    assert!(
        c(
            r#"<xs:element name="b" minOccurs="0"/><xs:element name="a"/>"#,
            SchemaVersion::Xsd11
        )
        .is_ok()
    );
    assert!(
        c(
            r#"<xs:element name="b" minOccurs="0"/><xs:element name="a"/>"#,
            SchemaVersion::Xsd10
        )
        .is_err()
    );
    // Same order and dropping the optional (emptiable) member b are valid in both.
    assert!(
        c(
            r#"<xs:element name="a"/><xs:element name="b" minOccurs="0"/>"#,
            SchemaVersion::Xsd11
        )
        .is_ok()
    );
    assert!(c(r#"<xs:element name="a"/>"#, SchemaVersion::Xsd10).is_ok());
}

#[test]
fn simple_content_list_cannot_restrict_atomic_base() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |inner: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:decimal"><xs:attribute name="a"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="R"><xs:simpleContent><xs:restriction base="t:B">{inner}</xs:restriction></xs:simpleContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // A list is not a valid restriction of a decimal (atomic) simple content (XSTS particlesZ018).
    assert!(c(r#"<xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType>"#).is_err());
    // An atomic restriction of the decimal base is valid.
    assert!(c(r#"<xs:simpleType><xs:restriction base="xs:integer"/></xs:simpleType>"#).is_ok());
}

#[test]
fn restriction_attribute_type_must_derive_from_base() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |atype: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:sequence><xs:element name="e"/></xs:sequence><xs:attribute name="a" type="xs:integer"/></xs:complexType><xs:simpleType name="u"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:sequence><xs:element name="e"/></xs:sequence><xs:attribute name="a" type="{atype}"/></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // Changing the integer attribute to a union (which does not restriction-derive from integer)
    // is invalid (XSTS Particles_w3c/particlesZ013).
    assert!(c("t:u").is_err());
    // Narrowing to a restriction-derivative of integer is valid.
    assert!(c("xs:positiveInteger").is_ok());
}

#[test]
fn element_restricting_base_sequence_covers_minimum() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |rmin: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:choice><xs:sequence minOccurs="2" maxOccurs="3"><xs:element name="c1"/><xs:element name="c2" minOccurs="0"/></xs:sequence><xs:element name="d1"/></xs:choice></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:choice><xs:element name="c1" minOccurs="{rmin}" maxOccurs="3"/><xs:element name="d1"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // The base branch sequence occurs >=2 times (each yielding one required c1), so a derived c1
    // mapped onto it must occur >=2 times; minOccurs=1 cannot cover it (XSTS particlesM001).
    assert!(c("1").is_err());
    assert!(c("2").is_ok());
}

#[test]
fn complex_content_restriction_of_simple_base_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    // Base has simple content; deriving via complexContent restriction is invalid (XSTS particlesZ039).
    let bad = format!(
        r#"<xs:schema {ns}><xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:sequence/></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
    );
    assert!(crate::support::compile_str(&bad, |_| None).is_err());
    // A simpleContent restriction of the same base is valid.
    let good = format!(
        r#"<xs:schema {ns}><xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a"/></xs:extension></xs:simpleContent></xs:complexType><xs:complexType name="R"><xs:simpleContent><xs:restriction base="t:B"><xs:minLength value="1"/></xs:restriction></xs:simpleContent></xs:complexType></xs:schema>"#
    );
    assert!(crate::support::compile_str(&good, |_| None).is_ok());
}

#[test]
fn element_restricting_choice_branch_cannot_drop_required_member() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="t" xmlns:t="t""#;
    let c = |branch: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType name="B"><xs:choice><xs:sequence maxOccurs="unbounded"><xs:element name="d1" minOccurs="0" maxOccurs="unbounded"/><xs:element name="d2" maxOccurs="unbounded"/></xs:sequence><xs:element name="alt"/></xs:choice></xs:complexType><xs:complexType name="R"><xs:complexContent><xs:restriction base="t:B"><xs:choice>{branch}</xs:choice></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // A lone d1 cannot restrict the base branch seq(d1?, d2+) because it cannot produce the
    // required d2 (XSTS Particles_w3c/particlesM034).
    assert!(c(r#"<xs:element name="d1" maxOccurs="unbounded"/>"#).is_err());
    // Keeping the base branch as a same-order sequence is valid.
    assert!(c(r#"<xs:sequence maxOccurs="unbounded"><xs:element name="d1" minOccurs="0" maxOccurs="unbounded"/><xs:element name="d2" maxOccurs="unbounded"/></xs:sequence>"#).is_ok());
}

/// An extension may not combine an `xs:all` group with other content (the effective
/// `sequence(base, extension)` would nest an `all`; XSD cos-all-limited; XSTS ModelGroups_w3c/mgA016).
/// An *empty* base/extension all leaves the other as the sole content model and stays valid
/// (mgO007/mgZ003).
#[test]
fn extension_may_not_combine_all_with_other_content() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |base: &str, ext: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:element name=\"root\" type=\"bar\"/><xs:complexType name=\"foo\">{base}</xs:complexType><xs:complexType name=\"bar\"><xs:complexContent><xs:extension base=\"foo\">{ext}</xs:extension></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // Non-empty all base + non-empty sequence extension -> `all` beside other content -> invalid in
    // both versions (the all+all case, valid in 1.1, is covered by
    // `all_base_may_be_extended_by_an_all_in_xsd11`).
    assert!(
        c(
            "<xs:all><xs:element name=\"a\"/></xs:all>",
            "<xs:sequence><xs:element name=\"b\"/></xs:sequence>"
        )
        .is_err()
    );
    // Empty base all + non-empty extension -> the extension is the sole content model -> valid.
    assert!(c("<xs:all/>", "<xs:all><xs:element name=\"b\"/></xs:all>").is_ok());
    // Empty extension -> the base is the sole content model -> valid.
    assert!(c("<xs:all><xs:element name=\"a\"/></xs:all>", "").is_ok());
}

/// XSD 1.1 allows extending an `all` base with an `all` extension (the two `all` groups merge);
/// XSD 1.0 forbids it (cos-all-limited), and both versions forbid an `all` beside a sequence/choice
/// (XSTS openContent/s3_4_1v06).
#[test]
fn all_base_may_be_extended_by_an_all_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let compile = |body: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    let all_ext_all = "<xs:complexType name=\"c\"><xs:all><xs:element name=\"x\"/></xs:all></xs:complexType>\
        <xs:complexType name=\"d\"><xs:complexContent><xs:extension base=\"c\">\
        <xs:all><xs:element name=\"z\"/></xs:all></xs:extension></xs:complexContent></xs:complexType>";
    // Valid in 1.1 (the alls merge), invalid in 1.0 (cos-all-limited).
    assert!(compile(all_ext_all, SchemaVersion::Xsd11).is_ok());
    assert!(compile(all_ext_all, SchemaVersion::Xsd10).is_err());
    // An `all` base extended by a sequence is invalid in both versions (all beside non-all).
    let all_ext_seq = "<xs:complexType name=\"c\"><xs:all><xs:element name=\"x\"/></xs:all></xs:complexType>\
        <xs:complexType name=\"d\"><xs:complexContent><xs:extension base=\"c\">\
        <xs:sequence><xs:element name=\"z\"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>";
    assert!(compile(all_ext_seq, SchemaVersion::Xsd11).is_err());
}

/// A complexContent restriction's XSD 1.1 open content must restrict the base's: it may not add open
/// content to a base that has none (and no content wildcard), widen the wildcard namespace, or weaken
/// processContents (XSTS Open/open016,open017,open018,open022).
#[test]
fn open_content_restriction_must_narrow_the_base() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |base: &str, derived_oc: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"B\">{base}</xs:complexType>\
             <xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\">\
             {derived_oc}<xs:sequence/></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    let oc = |mode: &str, nsc: &str, pc: &str| {
        format!(
            "<xs:openContent mode=\"{mode}\"><xs:any namespace=\"{nsc}\" processContents=\"{pc}\"/></xs:openContent>"
        )
    };
    // Base has no content and no open content -> adding open content is invalid (open016).
    assert!(c("", &oc("interleave", "##any", "lax")).is_err());
    // Base has a content wildcard -> the derived may turn it into open content (open022).
    assert!(c(
        "<xs:sequence><xs:any namespace=\"##any\" processContents=\"lax\" minOccurs=\"0\"/></xs:sequence>",
        &oc("interleave", "##any", "lax")
    )
    .is_ok());
    // Derived open-content wildcard wider than the base's -> invalid (open017).
    let base_oc = "<xs:openContent mode=\"interleave\"><xs:any namespace=\"##other\" processContents=\"lax\"/></xs:openContent><xs:sequence/>";
    assert!(c(base_oc, &oc("interleave", "##any", "lax")).is_err());
    // Derived weakens processContents (strict -> lax) -> invalid (open018).
    let base_strict = "<xs:openContent mode=\"interleave\"><xs:any namespace=\"##any\" processContents=\"strict\"/></xs:openContent><xs:sequence/>";
    assert!(c(base_strict, &oc("interleave", "##any", "lax")).is_err());
    // A genuine narrowing (##any -> ##other, same processContents) stays valid.
    assert!(c(base_strict, &oc("interleave", "##other", "strict")).is_ok());
}

/// An XSD 1.1 `xs:all` may restrict another `xs:all` by reordering its particles (the group is
/// unordered), narrowing each element's occurrence and dropping emptiable base elements (XSTS
/// All/all201, Particles_w3c/particlesS002). XSD 1.0 keeps the order-preserving mapping.
#[test]
fn all_group_restriction_is_order_independent_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let compile = |doc: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            doc,
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let schema = format!(
        "<xs:schema {ns}>\
         <xs:complexType name=\"b\"><xs:all>\
           <xs:element name=\"a\" minOccurs=\"0\" maxOccurs=\"5\"/>\
           <xs:element name=\"b\" minOccurs=\"1\" maxOccurs=\"5\"/>\
           <xs:element name=\"c\" minOccurs=\"2\" maxOccurs=\"unbounded\"/>\
           <xs:element name=\"d\"/></xs:all></xs:complexType>\
         <xs:complexType name=\"r\"><xs:complexContent><xs:restriction base=\"b\"><xs:all>\
           <xs:element name=\"d\"/>\
           <xs:element name=\"b\" minOccurs=\"3\" maxOccurs=\"4\"/>\
           <xs:element name=\"c\" minOccurs=\"2\" maxOccurs=\"4\"/></xs:all>\
         </xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
    );
    // Reordered all-restriction is valid in XSD 1.1 (base `a` is emptiable so it may be dropped).
    assert!(compile(&schema, SchemaVersion::Xsd11).is_ok());
    // Restricting a required base element to an occurrence wider than the base is still invalid.
    let bad = schema.replace(
        "<xs:element name=\"b\" minOccurs=\"3\" maxOccurs=\"4\"/>",
        "<xs:element name=\"b\" minOccurs=\"1\" maxOccurs=\"9\"/>",
    );
    assert!(compile(&bad, SchemaVersion::Xsd11).is_err());
}

/// Extending an XSD 1.1 `all` base by an `all` merges into a single unordered group, so the base and
/// extension members may interleave freely in an instance (XSTS All/all301, all304, all306).
#[test]
fn all_extension_merges_into_one_unordered_group() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:complexType name=\"b\"><xs:all>\
          <xs:element name=\"a\"/><xs:element name=\"b\"/></xs:all></xs:complexType>\
        <xs:complexType name=\"e\"><xs:complexContent><xs:extension base=\"b\"><xs:all>\
          <xs:element name=\"c\"/><xs:element name=\"d\"/></xs:all></xs:extension></xs:complexContent></xs:complexType>\
        <xs:element name=\"doc\" type=\"e\"/></xs:schema>";
    // Base (a,b) and extension (c,d) members interleave in any order.
    assert!(
        crate::support::compile_and_validate(schema, "<doc><c/><a/><d/><b/></doc>", |_| None)
            .is_ok()
    );
    assert!(
        crate::support::compile_and_validate(schema, "<doc><a/><b/><c/><d/></doc>", |_| None)
            .is_ok()
    );
    // A missing required member is still rejected.
    assert!(
        crate::support::compile_and_validate(schema, "<doc><a/><b/><c/></doc>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// A `mixed="true"` complex type with an empty content model permits character content, and a
/// `fixed` value constraint on such an element is enforced (XSTS ElemDecl/valueConstraint00801,
/// Wild/wild101 uses mixed empty `p`).
#[test]
fn mixed_empty_content_allows_text_and_enforces_fixed() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"p\" type=\"T\"/><xs:complexType name=\"T\" mixed=\"true\"/></xs:schema>";
    // Mixed empty content accepts character content.
    assert!(crate::support::compile_and_validate(schema, "<p>hello</p>", |_| None).is_ok());

    let fixed = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"r\" type=\"T\" fixed=\"alpha beta\"/>\
        <xs:complexType name=\"T\" mixed=\"true\"/></xs:schema>";
    assert!(crate::support::compile_and_validate(fixed, "<r>alpha beta</r>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(fixed, "<r>beta alpha</r>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn simple_content_reports_children_and_undeclared_attributes() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="value" type="xs:int"/>
    </xs:schema>"#;
    let errors = messages(xsd, r#"<value extra="x"><child/></value>"#);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("simple-typed element must not have child elements")),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("undeclared attribute 'extra'")),
        "{errors:?}"
    );
}

/// A derivation cycle reachable from, but not passing through, the type the walk starts at is
/// reported against the types that actually take part in it, not against the starting type.
#[test]
fn derivation_cycle_is_reported_against_its_own_members() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="A"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>
      <xs:complexType name="B"><xs:complexContent><xs:extension base="C"/></xs:complexContent></xs:complexType>
      <xs:complexType name="C"><xs:complexContent><xs:extension base="B"/></xs:complexContent></xs:complexType>
      <xs:element name="e" type="A"/>
    </xs:schema>"#;

    let errors =
        compile_and_validate(schema, "<e/>", |_| None).expect_err("B and C derive from each other");
    let crate::support::TestXsdError::Schema(error) = errors else {
        panic!("expected schema error, got {errors:?}");
    };
    assert_eq!(
        error.to_string(),
        "type \"B\" derives from itself; type \"C\" derives from itself",
        "A reaches the cycle but is not part of it, so it must not be blamed"
    );
}

#[test]
fn choice_wildcards_deduplicate_listed_namespaces_and_accept_not_namespace() {
    let duplicate_list = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:choice>
        <xs:any namespace="urn:a urn:a" processContents="skip"/>
        <xs:any namespace="urn:b" processContents="skip"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(duplicate_list, r#"<r><x xmlns="urn:a"/></r>"#);
    ok(duplicate_list, r#"<r><y xmlns="urn:b"/></r>"#);

    let not_list = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:choice>
        <xs:any notNamespace="urn:a" processContents="skip"/>
        <xs:any namespace="urn:a" processContents="skip"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        compile_and_validate_configured(not_list, r#"<r><x xmlns="urn:b"/></r>"#, |_| None, &v11)
            .is_ok()
    );
    assert!(
        compile_and_validate_configured(not_list, r#"<r><x xmlns="urn:a"/></r>"#, |_| None, &v11)
            .is_ok()
    );
}

#[test]
fn restriction_defers_unknown_imported_attribute_base_and_tracks_multi_step_substitution_chains() {
    // An attribute in the base complexType whose type comes from an unloaded import does not
    // cause a false derivation failure when restricted.
    let deferred_attr = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:ext="urn:ext">
      <xs:import namespace="urn:ext"/>
      <xs:complexType name="Base">
        <xs:attribute name="a" type="ext:Custom"/>
      </xs:complexType>
      <xs:complexType name="Derived"><xs:complexContent><xs:restriction base="Base">
        <xs:attribute name="a" type="xs:int"/>
      </xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="r" type="Derived"/>
    </xs:schema>"#;
    ok(deferred_attr, r#"<r a="7"/>"#);

    // Multi-step complex derivation chain (Leaf restricts Mid extends Base) must detect the
    // intermediate extension when the substitution-group head declares `final="extension"`.
    let chain = |head_final: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                targetNamespace="urn:c" xmlns:c="urn:c">
              <xs:complexType name="Base"><xs:sequence>
                <xs:element name="a" type="xs:string"/>
              </xs:sequence></xs:complexType>
              <xs:complexType name="Mid"><xs:complexContent><xs:extension base="c:Base">
                <xs:sequence><xs:element name="b" type="xs:string" minOccurs="0"/></xs:sequence>
              </xs:extension></xs:complexContent></xs:complexType>
              <xs:complexType name="Leaf"><xs:complexContent><xs:restriction base="c:Mid">
                <xs:sequence>
                  <xs:element name="a" type="xs:string"/>
                  <xs:element name="b" type="xs:string"/>
                </xs:sequence>
              </xs:restriction></xs:complexContent></xs:complexType>
              <xs:element name="head" type="c:Base" {head_final}/>
              <xs:element name="member" substitutionGroup="c:head" type="c:Leaf"/>
            </xs:schema>"#
        )
    };
    let rejected = compile_str(chain(r#"final="extension""#), |_| None)
        .expect_err("extension in multi-step chain violates head final=extension");
    assert!(
        rejected
            .to_string()
            .contains("blocked by the head's 'final'"),
        "{rejected}"
    );
    assert!(compile_str(chain(""), |_| None).is_ok());
}
