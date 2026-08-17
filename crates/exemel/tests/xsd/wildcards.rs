//! Element and attribute wildcards: namespace constraints, `processContents`, and the XSD 1.1
//! `notNamespace` and `notQName` exclusions.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    ValidateLoadedDocument as _, bad, compile_and_validate_configured, messages, ok,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;

const WILDCARDS: &str = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="env">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="head" type="xs:string"/>
        <xs:any namespace="##any" processContents="skip" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence>
      <xs:anyAttribute namespace="##any" processContents="lax"/>
    </xs:complexType>
  </xs:element>
</xs:schema>"###;

#[test]
fn undeclared_lax_elements_honor_xsi_type_and_assess_declared_descendants() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="bar" type="xs:int"/>
      <xs:attribute name="count" type="xs:int"/>
      <xs:complexType name="Abstract" abstract="true"/>
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:any processContents="lax" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    for (child, valid) in [
        ("<foo xsi:type='xs:int'>42</foo>", true),
        ("<foo xsi:type='xs:int'>abc</foo>", false),
        ("<foo xsi:type='Missing'/>", false),
        ("<foo xsi:type='Abstract'/>", false),
        ("<foo><unknown><bar>42</bar></unknown></foo>", true),
        ("<foo><unknown><bar>abc</bar></unknown></foo>", false),
        ("<foo count='42'/>", true),
        ("<foo count='abc'/>", false),
    ] {
        let xml = format!(
            "<r xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' \
             xmlns:xs='http://www.w3.org/2001/XMLSchema'>{child}</r>"
        );
        assert_eq!(
            crate::support::compile_and_validate(schema, &xml, |_| None).is_ok(),
            valid,
            "{xml}"
        );
    }
}

#[test]
fn lax_descendant_identity_assessment_keeps_declared_values_but_not_untyped_attributes() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="bar" type="xs:int"/>
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:any processContents="lax" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:unique name="ids"><xs:selector xpath=".//bar"/><xs:field xpath="."/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    bad(
        schema,
        "<r><unknown><bar>1</bar><bar>01</bar></unknown></r>",
    );
    ok(schema, "<r><unknown><bar>1</bar><bar>2</bar></unknown></r>");
    // An undeclared attribute matched by a `lax` wildcard must name the lax wildcard (not skip).
    let attributes = schema.replace(
        r#"<xs:selector xpath=".//bar"/><xs:field xpath="."/></xs:unique>"#,
        r#"<xs:selector xpath="unknown"/><xs:field xpath="@id"/></xs:unique>"#,
    );
    let lax_errors = messages(&attributes, "<r><unknown id='a'/></r>");
    assert!(
        lax_errors.iter().any(|message| {
            message.contains("unassessed")
                && message.contains("lax-wildcard")
                && !message.contains("skip-wildcard")
        }),
        "{lax_errors:?}"
    );
    // An attribute matched by a `skip` wildcard must name the skip wildcard.
    let skipped = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:anyAttribute processContents="skip"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:unique name="ids"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:unique>
      </xs:element>
    </xs:schema>"#;
    let skip_errors = messages(skipped, "<r><item id='a'/></r>");
    assert!(
        skip_errors
            .iter()
            .any(|message| { message.contains("unassessed") && message.contains("skip-wildcard") }),
        "{skip_errors:?}"
    );
}

#[test]
fn namespace_separators_cannot_bypass_wildcard_namespace_constraints() {
    use exemel::dom::ReadOnlyDocument as Document;
    use exemel::stream::adapters::StringEventReader;
    use exemel::xsd::Schema;

    let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:element name='r'><xs:complexType><xs:sequence>\
        <xs:any namespace='urn:a' processContents='lax'/>\
        </xs:sequence></xs:complexType></xs:element></xs:schema>";
    let schema = Schema::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    for (namespace, valid) in [("urn:a", true), ("urn:a&#x1F;x", false)] {
        let xml = format!("<?xml version='1.1'?><r xmlns:p='{namespace}'><p:e/></r>");
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            schema.validate(&document).unwrap().is_valid(),
            valid,
            "{namespace}"
        );
    }
}

#[test]
fn only_predefined_xsi_attributes_bypass_attribute_declarations() {
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    for wildcard in [
        "",
        "<xs:anyAttribute namespace='##local' processContents='skip'/>",
    ] {
        let schema = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:complexType name='T'><xs:attribute name='a'/>{wildcard}</xs:complexType>\
             <xs:element name='e' type='T' nillable='true'/></xs:schema>"
        );
        for attribute in [
            "xsi:type='T'",
            "xsi:nil='false'",
            "xsi:schemaLocation='urn:test test.xsd'",
            "xsi:noNamespaceSchemaLocation='test.xsd'",
        ] {
            ok(&schema, &format!("<e xmlns:xsi='{xsi}' {attribute}/>"));
        }
        bad(&schema, &format!("<e xmlns:xsi='{xsi}' xsi:bogus='1'/>"));
    }
}

#[test]
fn any_and_any_attribute_wildcards() {
    ok(
        WILDCARDS,
        r#"<env foo="1"><head>h</head><anything/><more>x</more></env>"#,
    );
    // without the wildcard an undeclared attribute is rejected, but anyAttribute permits it
    ok(WILDCARDS, r#"<env some="v"><head>h</head></env>"#);
}

#[test]
fn xsd11_not_namespace_and_not_qname_exclude_matching_elements() {
    let not_namespace = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:any notNamespace="##targetNamespace" processContents="skip"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"###;
    ok(
        not_namespace,
        r#"<root xmlns="urn:a" xmlns:e="urn:e"><e:extra/></root>"#,
    );
    bad(not_namespace, r#"<root xmlns="urn:a"><extra/></root>"#);

    let not_qname = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="known" type="xs:string"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:any namespace="##any" notQName="##defined" processContents="skip"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"###;
    ok(not_qname, "<root><unknown/></root>");
    bad(not_qname, "<root><known>x</known></root>");
}

#[test]
fn strict_attribute_wildcard_assesses_matched_attribute() {
    // A strict/lax attribute wildcard must ·assess· a matched attribute against its global
    // declaration, not merely check that one exists (XSD cvc-wildcard; XSTS DataTypes_w3c/
    // dateTime013). Here the global `when` attribute is xs:dateTime.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:attribute name="when" type="xs:dateTime"/>
        <xs:element name="item"><xs:complexType><xs:anyAttribute/></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, r#"<item when="2001-07-11T12:23:45"/>"#);
    // A malformed dateTime (leading '+') matched by the strict wildcard must be rejected.
    bad(schema, r#"<item when="+2001-07-11T12:23:45"/>"#);
}

#[test]
fn wildcard_process_contents_defaults_to_strict() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="known" type="xs:int"/>
      <xs:element name="root"><xs:complexType><xs:sequence><xs:any/></xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<root><known>1</known></root>");
    bad(schema, "<root><known>x</known></root>");
    bad(schema, "<root><unknown/></root>");
}

#[test]
fn wildcard_notqname_excludes_sibling_from_upa() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A repeatable ##any wildcard whose XSD 1.1 notQName="##definedSibling" excludes the sibling
    // elements does not compete with a following element for Unique Particle Attribution, so the
    // sequence is a valid content model (XSTS wildcard/s3_10_1v05,s3_10_1v06).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="t"><xs:sequence>
        <xs:element ref="a:b"/>
        <xs:any notQName="##definedSibling" processContents="lax" maxOccurs="unbounded"/>
        <xs:element ref="a:c"/>
      </xs:sequence></xs:complexType>
      <xs:element name="b" type="xs:integer"/>
      <xs:element name="c" type="xs:integer"/>
      <xs:element name="root" type="a:t"/>
    </xs:schema>"###;
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
    // Without the notQName exclusion the repeatable ##any competes with the following a:c. This is
    // a UPA violation in XSD 1.0; XSD 1.1 relaxes UPA so an element wins over a competing wildcard
    // (RelaxationOfUPA; XSTS Additional_w3c/addB121).
    let ambiguous = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="t"><xs:sequence>
        <xs:any processContents="lax" maxOccurs="unbounded"/>
        <xs:element ref="a:c"/>
      </xs:sequence></xs:complexType>
      <xs:element name="c" type="xs:integer"/>
    </xs:schema>"###;
    assert!(
        crate::support::compile_str_with_options(
            ambiguous,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str_with_options(
            ambiguous,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok()
    );
}

#[test]
fn strict_wildcard_assesses_undeclared_element_via_xsi_type() {
    // A strict-processContents wildcard element with no global declaration but a resolvable xsi:type
    // is strictly assessed against that type (XSD cvc-assess-elt; XSTS Additional_w3c/addB116).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="foo"><xs:sequence>
        <xs:element name="a"/>
        <xs:any namespace="##any" processContents="strict" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:element name="foo" type="foo"/>
    </xs:schema>"###;
    // b/c are undeclared but carry xsi:type, so they validate against those types.
    ok(
        schema,
        r#"<foo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema"><a/><b xsi:type="xs:string">abc</b><c xsi:type="xs:int">123</c></foo>"#,
    );
    // A wrong xsi:type value is still caught.
    bad(
        schema,
        r#"<foo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema"><a/><c xsi:type="xs:int">notanint</c></foo>"#,
    );
    // An undeclared strict-wildcard element with no xsi:type is rejected.
    bad(schema, "<foo><a/><undeclared/></foo>");
}

#[test]
fn restriction_wildcard_subset_honours_not_qname() {
    // Wildcard Subset (§3.10.6): a derived wildcard that admits a name the base wildcard excludes via
    // notQName is not a valid restriction (XSTS Wild/wild051).
    let c = |derived_wild: &str| {
        format!(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:x="http://extra.com/">
          <xs:complexType name="B"><xs:sequence>
            <xs:any namespace="##any" notQName="x:e" processContents="skip"/>
          </xs:sequence></xs:complexType>
          <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence>
            {derived_wild}
          </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="doc" type="R"/>
        </xs:schema>"###
        )
    };
    let compile = |s: &str| crate::support::compile_str(s, |_| None);
    // Derived ##any admits x:e which the base excludes -> invalid.
    assert!(
        compile(&c(
            r###"<xs:any namespace="##any" processContents="skip"/>"###
        ))
        .is_err()
    );
    // Derived that also excludes x:e is a valid subset.
    assert!(
        compile(&c(
            r###"<xs:any namespace="##any" notQName="x:e" processContents="skip"/>"###
        ))
        .is_ok()
    );
    // Derived restricted to a namespace that cannot contain x:e is fine.
    assert!(
        compile(&c(
            r###"<xs:any namespace="##local" processContents="skip"/>"###
        ))
        .is_ok()
    );
}

#[test]
fn derived_wildcard_subset_of_union_of_base_wildcards() {
    // A restriction's wildcard is valid when it is a subset of the *union* of the base's wildcards
    // (here ##local + notNamespace="##local" cover every namespace), not only of a single one
    // (XSTS Wild/wild049).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = |derived_wild: &str| {
        format!(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:x="http://extra.com/">
          <xs:complexType name="base"><xs:all>
            <xs:element name="name" type="xs:string"/>
            <xs:any namespace="##local" notQName="a b c" minOccurs="0" maxOccurs="2" processContents="skip"/>
            <xs:any notNamespace="##local" notQName="x:c x:d x:e" minOccurs="0" maxOccurs="2" processContents="skip"/>
          </xs:all></xs:complexType>
          <xs:complexType name="derived"><xs:complexContent><xs:restriction base="base"><xs:sequence>
            <xs:element name="name" type="xs:string"/>
            {derived_wild}
          </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
          <xs:element name="doc" type="derived"/>
        </xs:schema>"###
        )
    };
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // ##any excluding every name the base union excludes (and more) is a valid subset of the union.
    let ok_wild = r###"<xs:any namespace="##any" notQName="a b c d x:c x:d x:e x:f" minOccurs="1" maxOccurs="2" processContents="skip"/>"###;
    assert!(crate::support::compile_str_with_options(schema(ok_wild), |_| None, &v11()).is_ok());
    // ##any that re-admits a base-excluded local name (a) is NOT a subset of the union.
    let bad_wild = r###"<xs:any namespace="##any" notQName="b c d" minOccurs="1" maxOccurs="2" processContents="skip"/>"###;
    assert!(crate::support::compile_str_with_options(schema(bad_wild), |_| None, &v11()).is_err());
}

#[test]
fn cross_document_any_attribute_other_resolves_to_containing_document_namespace() {
    // `##other` on an `anyAttribute` in an imported no-namespace document means "not absent", not
    // "not the main schema's namespace": the union of an imported `##other` (not absent) and
    // `##local b c` (absent, b, c) is `##any`, so every namespaced or unqualified attribute is
    // permitted (XSD §3.10; XSTS Wildcards_w3c/wildZ013c).
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="a" xmlns:a="a" elementFormDefault="qualified">
      <xs:import schemaLocation="imp.xsd"/>
      <xs:element name="sub3" type="a:derived"/>
      <xs:complexType name="base"><xs:sequence/>
        <xs:attributeGroup ref="attG1"/></xs:complexType>
      <xs:complexType name="derived"><xs:complexContent>
        <xs:extension base="a:base"><xs:sequence/>
          <xs:attributeGroup ref="attG2"/></xs:extension>
      </xs:complexContent></xs:complexType>
    </xs:schema>"#;
    let imp = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attributeGroup name="attG1">
        <xs:anyAttribute namespace="##other" processContents="lax"/>
      </xs:attributeGroup>
      <xs:attributeGroup name="attG2">
        <xs:anyAttribute namespace="##local b c" processContents="lax"/>
      </xs:attributeGroup>
    </xs:schema>"###;
    let resolve = |loc: &str| (loc == "imp.xsd").then(|| imp.to_string());
    // Mix of namespaced (a, b, x) and unqualified attributes: all admitted by the ##any union.
    let inst = r#"<a:sub3 a:att1="v" att2="v" b:att3="v" x:att4="v" att="v"
        xmlns:a="a" xmlns:b="b" xmlns:x="x"/>"#;
    assert!(
        crate::support::compile_and_validate(main, inst, resolve).is_ok(),
        "imported ##other means not-absent; union with ##local b c is ##any"
    );
}

#[test]
fn attribute_wildcard_restriction_must_preserve_notqname_defined() {
    // Wildcard Subset (XSD 1.1 §3.10.6.2): a base attribute wildcard whose notQName excludes
    // ##defined denotes an open-ended excluded set; a restriction that drops that exclusion widens
    // the wildcard and is invalid (XSTS saxonData/Wild/wild057).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = |derived_nq: &str| {
        format!(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:complexType name="zing"><xs:sequence/>
                <xs:anyAttribute namespace="##any" notQName="##defined" processContents="skip"/>
              </xs:complexType>
              <xs:complexType name="restrictedZing"><xs:complexContent>
                <xs:restriction base="zing"><xs:sequence/>
                  <xs:anyAttribute namespace="##any" notQName="{derived_nq}" processContents="skip"/>
                </xs:restriction></xs:complexContent></xs:complexType>
              <xs:element name="doc" type="restrictedZing"/>
              <xs:attribute name="zang" type="xs:date"/>
            </xs:schema>"###
        )
    };
    // Dropping ##defined (keeping only an explicit QName exclusion) is an invalid restriction.
    assert!(crate::support::compile_str_with_options(schema("zang"), |_| None, &v11()).is_err());
    // Preserving ##defined is a valid restriction.
    assert!(
        crate::support::compile_str_with_options(schema("##defined zang"), |_| None, &v11())
            .is_ok()
    );
}

#[test]
fn wildcard_notqname_unprefixed_uses_default_namespace() {
    // An unprefixed QName in a wildcard's notQName resolves via the in-scope *default* namespace
    // (xmlns=…), not the target namespace: under xmlns="…XMLSchema" the token `b` names
    // `{XMLSchema}b`, so a target-namespace element `b` is still admitted (XSTS wildcard/s3_10_1v02).
    let schema = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
        targetNamespace="a" xmlns:a="a" elementFormDefault="qualified">
      <complexType name="t"><sequence>
        <any notNamespace="x" notQName="a:a b a:c" processContents="lax" maxOccurs="unbounded"/>
      </sequence></complexType>
      <element name="b" type="integer"/>
      <element name="root" type="a:t"/>
    </schema>"#;
    // The child {a}b is NOT excluded (the notQName `b` means {XMLSchema}b), so the instance is valid.
    let inst = r#"<root xmlns="a"><b>1</b></root>"#;
    assert!(crate::support::compile_and_validate(schema, inst, |_| None).is_ok());
    // The prefixed a:a IS excluded, so a child {a}a is rejected by the wildcard.
    let bad = r#"<root xmlns="a"><a>1</a></root>"#;
    assert!(
        crate::support::compile_and_validate(schema, bad, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn wildcard_matched_child_governing_type_must_derive_from_local_type() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 tighter matching rule for EDC (§3.8.6, cos-element-consistent): a surplus element that
    // routes to a lax content wildcard must have a governing type validly derived from the type of
    // the same-named local element declaration (XSTS edcWildcard/s3_8_6v01, Wild/wild063/wild067).
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);

    // Local x is `string`, the global x (governing type under lax) is `integer`. `integer` is not
    // derived from `string`, so a second x is invalid even though its value ("3") is a valid string.
    let named = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="t"><xs:sequence>
        <xs:element name="x" type="xs:string" minOccurs="0"/>
        <xs:any namespace="##local" processContents="lax" minOccurs="0"/>
      </xs:sequence></xs:complexType>
      <xs:element name="x" type="xs:integer"/>
      <xs:element name="root" type="t"/>
    </xs:schema>"###;
    assert!(
        compile_and_validate_configured(named, r#"<root><x>a</x><x>3</x></root>"#, |_| None, &v11)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A single x matches the local declaration and is a valid string -> valid.
    assert!(
        compile_and_validate_configured(named, r#"<root><x>a</x></root>"#, |_| None, &v11).is_ok()
    );

    // Local e is an inline union(date,time); the governing type (global e = duration) is unrelated,
    // so a surplus e whose value is a duration is invalid (assessed against the inline local type).
    let inline = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="zing"><xs:sequence>
        <xs:element name="e"><xs:simpleType><xs:union memberTypes="xs:date xs:time"/></xs:simpleType></xs:element>
        <xs:element name="f" type="xs:integer"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:complexType>
      <xs:element name="doc" type="zing"/>
      <xs:element name="e" type="xs:duration"/>
    </xs:schema>"###;
    assert!(
        compile_and_validate_configured(
            inline,
            "<doc><e>12:12:00</e><f>42</f><e>PT12H</e></doc>",
            |_| None,
            &v11
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn wildcard_edc_accepts_builtin_subtypes_and_rejects_supertypes() {
    let source = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="e" type="xs:integer"/>
        <xs:element name="f" type="xs:integer"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="e" type="xs:positiveInteger"/>
    </xs:schema>"###;
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    let schema = crate::support::compile_str_with_options(source, |_| None, &options).unwrap();
    for (last, valid, derivation_error) in [
        ("<e>12</e>", true, false),
        (
            r#"<f xmlns:p="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="p:byte">3</f>"#,
            true,
            false,
        ),
        ("<e>-12</e>", false, false),
        (
            r#"<f xmlns:p="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="p:decimal">12.5</f>"#,
            false,
            true,
        ),
    ] {
        let xml = format!("<root><e>-12</e><f>42</f>{last}</root>");
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        let report = schema.validate(&document).unwrap();
        assert_eq!(report.is_valid(), valid, "{xml}: {:?}", report.findings());
        if derivation_error {
            assert!(
                report
                    .findings()
                    .iter()
                    .any(|finding| { finding.message().contains("not validly derived") })
            );
        }
    }
}

#[test]
fn wildcard_edc_distinguishes_same_local_complex_types_in_different_namespaces() {
    let source = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" xmlns:b="urn:b">
      <xs:import namespace="urn:a" schemaLocation="a.xsd"/>
      <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="x" type="a:Same"/>
        <xs:element name="middle" type="xs:string"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="x" type="b:Same"/>
    </xs:schema>"###;
    let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
      <xs:complexType name="Same"><xs:attribute name="base" type="xs:int" use="required"/></xs:complexType>
    </xs:schema>"#;
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    for related in [false, true] {
        let definition = if related {
            r#"<xs:complexType name="Same"><xs:complexContent><xs:extension base="a:Same">
              <xs:attribute name="extra" type="xs:int"/>
            </xs:extension></xs:complexContent></xs:complexType>"#
        } else {
            r#"<xs:complexType name="Same">
              <xs:attribute name="base" type="xs:int" use="required"/>
              <xs:attribute name="extra" type="xs:int"/>
            </xs:complexType>"#
        };
        let governing = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns:a="urn:a" targetNamespace="urn:b">
          <xs:import namespace="urn:a"/>{definition}
        </xs:schema>"#
        );
        let schema = crate::support::compile_str_with_options(
            source,
            |location| match location {
                "a.xsd" => Some(base.to_string()),
                "b.xsd" => Some(governing.clone()),
                _ => None,
            },
            &options,
        )
        .unwrap();
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<root><x base="1"/><middle/><x base="2" extra="3"/></root>"#,
        ))
        .unwrap();
        let report = schema.validate(&document).unwrap();
        assert_eq!(
            report.is_valid(),
            related,
            "related={related}: {:?}",
            report.findings()
        );
        if !related {
            assert!(
                report
                    .findings()
                    .iter()
                    .any(|finding| { finding.message().contains("not validly derived") })
            );
        }
    }
}

#[test]
fn extension_attribute_wildcard_union_preserves_disallowed_names() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 Attribute Wildcard Union (§3.10.6.3): an item is disallowed by the union only when
    // both wildcards disallow it. A name excluded by one wildcard's notQName and outside the other
    // wildcard's namespace stays disallowed (XSTS Wild/wild046.n2 keeps `xml:lang`).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="computer"><xs:sequence/><xs:attributeGroup ref="a"/></xs:complexType>
      <xs:complexType name="ec"><xs:complexContent><xs:extension base="computer">
        <xs:attributeGroup ref="b"/></xs:extension></xs:complexContent></xs:complexType>
      <xs:attributeGroup name="a">
        <xs:anyAttribute namespace="##local" notQName="a b c" processContents="skip"/>
      </xs:attributeGroup>
      <xs:attributeGroup name="b">
        <xs:anyAttribute notNamespace="http://x/" notQName="c d e xml:lang" processContents="skip"/>
      </xs:attributeGroup>
      <xs:element name="computer" type="ec"/>
    </xs:schema>"###;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // xml:lang: outside the ##local wildcard's namespace AND excluded by the notNamespace
    // wildcard's notQName -> disallowed by the union -> invalid.
    assert!(
        compile_and_validate_configured(schema, r#"<computer xml:lang="de"/>"#, |_| None, &v11)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A no-namespace `d` is admitted by the notNamespace wildcard -> valid.
    assert!(
        compile_and_validate_configured(schema, r#"<computer d="x"/>"#, |_| None, &v11).is_ok()
    );
    // `c` is excluded by both wildcards' notQName -> disallowed -> invalid.
    assert!(
        compile_and_validate_configured(schema, r#"<computer c="x"/>"#, |_| None, &v11)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn wildcard_edc_considers_restriction_base_type_element() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // The tighter EDC rule (§3.8.6) considers same-named element declarations shadowed in a
    // restriction's base type: `zang` restricts `zing` (which declares `e` as union(date,time)) and
    // covers `e` with a lax wildcard. A surplus `e` whose value ("PT12H") only satisfies the global
    // `e` (duration) but not the base's local `e` is invalid (XSTS Wild/wild068.n1).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="zing"><xs:sequence>
        <xs:element name="e" minOccurs="0"><xs:simpleType><xs:union memberTypes="xs:date xs:time"/></xs:simpleType></xs:element>
        <xs:element name="f" type="xs:integer"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="zang"><xs:complexContent><xs:restriction base="zing"><xs:sequence>
        <xs:element name="f" type="xs:integer"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="doc" type="zang"/>
      <xs:element name="e" type="xs:duration"/>
    </xs:schema>"###;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        compile_and_validate_configured(schema, "<doc><f>42</f><e>PT12H</e></doc>", |_| None, &v11)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn attribute_wildcard_union_inexpressible_in_xsd10() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.0's wildcard model (with E1-10) cannot express a negation that still admits absent
    // (e.g. "not namespace a, but absent allowed"): `##other` (¬{a, absent}) unioned with a set
    // re-admitting absent yields ¬{a} with absent allowed, an inexpressible union -> error in 1.0,
    // valid in 1.1 (XSTS Wildcards_w3c/wildZ013).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="base"><xs:sequence/>
        <xs:anyAttribute namespace="##other" processContents="lax"/>
      </xs:complexType>
      <xs:complexType name="derived"><xs:complexContent><xs:extension base="a:base">
        <xs:sequence/>
        <xs:anyAttribute namespace="##local b c" processContents="lax"/>
      </xs:extension></xs:complexContent></xs:complexType>
      <xs:element name="doc" type="a:derived"/>
    </xs:schema>"###;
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

    // An expressible union — `##other` unioned with a set that does not re-admit absent stays
    // ¬{a, absent} — is valid in both versions.
    let ok = schema.replace("##local b c", "b c");
    assert!(
        crate::support::compile_str_with_options(
            &ok,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_ok()
    );
}

/// XSD 1.1 wildcard rules: `namespace` and `notNamespace` are mutually exclusive (wild007), and each
/// explicit `notQName` must be in a namespace the wildcard otherwise permits (wild031/032/033).
#[test]
fn wildcard_namespace_and_not_qname_constraints() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let ct = |body: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"t\">{body}</xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // namespace + notNamespace together → invalid.
    assert!(
        ct("<xs:sequence><xs:any namespace=\"##other\" notNamespace=\"##targetNamespace\"/></xs:sequence>")
            .is_err()
    );
    // notQName "memory" (no namespace) with namespace="##other" (excludes absent) → invalid.
    assert!(
        ct("<xs:sequence><xs:any namespace=\"##other\" notQName=\"memory\" minOccurs=\"0\"/></xs:sequence>")
            .is_err()
    );
    // notQName "xml:space" (xml namespace) with namespace="##local" (absent only) → invalid.
    assert!(
        ct("<xs:sequence/><xs:anyAttribute namespace=\"##local\" notQName=\"xml:space\"/>")
            .is_err()
    );
    // A notQName whose namespace *is* permitted stays valid.
    assert!(
        ct("<xs:sequence><xs:any namespace=\"##any\" notQName=\"xml:space\" minOccurs=\"0\"/></xs:sequence>")
            .is_ok()
    );
}

/// A strict attribute wildcard requires each matched attribute to resolve to a global attribute
/// declaration, drawing on same-local-name globals across imported namespaces and no-namespace
/// declarations supplied via xsi:noNamespaceSchemaLocation (XSTS ComplexType_w3c/ctL020,
/// suntest/xsd021, Wildcards_w3c/wildO019).
#[test]
fn strict_attribute_wildcard_requires_declaration() {
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified" attributeFormDefault="qualified">
      <xs:attribute name="known" type="xs:string"/>
      <xs:element name="root"><xs:complexType>
        <xs:anyAttribute namespace="##targetNamespace" processContents="strict"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    // A matched attribute with a global declaration is accepted.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root xmlns="urn:t" xmlns:t="urn:t" t:known="x"/>"#,
            |_| None
        )
        .is_ok()
    );
    // A matched attribute with no global declaration is rejected by the strict wildcard.
    assert!(
        crate::support::compile_and_validate(
            schema,
            r#"<root xmlns="urn:t" xmlns:t="urn:t" t:unknown="x"/>"#,
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // A lax wildcard does not require a declaration.
    let lax = schema.replace("processContents=\"strict\"", "processContents=\"lax\"");
    assert!(
        crate::support::compile_and_validate(
            &lax,
            r#"<root xmlns="urn:t" xmlns:t="urn:t" t:unknown="x"/>"#,
            |_| None
        )
        .is_ok()
    );
}

/// `notQName` and `notNamespace` on a wildcard are XSD 1.1 additions, so a 1.0 schema using them is
/// invalid (spec-over-corpus: fixes the WG sg-and-defined-Sibling-* 1.0 schemas) (XSD 1.1
/// src-wildcard; XSTS substitution-groups/sg-and-defined-Sibling-1,2).
#[test]
fn wildcard_not_qname_requires_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
      <xs:element name="skip" type="xs:string"/>
      <xs:element name="ok" type="xs:string"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:any notQName="t:skip" processContents="lax" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let inst = r#"<root xmlns="urn:t"><ok>x</ok></root>"#;
    // In XSD 1.0 notQName is not a legal wildcard attribute -> schema invalid.
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err()
    );
    // In XSD 1.1 it is legal -> the instance validates.
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok_and(|schema| schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(inst)))
            .is_ok())
    );
}

/// A complexContent restriction's attribute wildcard must be a subset of the base's, and a new
/// attribute must be permitted by the base's wildcard (XSTS ComplexType_w3c/ctO004, ctO007).
#[test]
fn restriction_attribute_wildcard_subset_and_permit() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Base has an anyAttribute ##other.
    let base = "<xs:complexType name=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\"/></xs:sequence><xs:anyAttribute namespace=\"##other\"/></xs:complexType>";
    // Widening the wildcard to ##any is invalid.
    assert!(c(&format!("{base}<xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\"/></xs:sequence><xs:anyAttribute namespace=\"##any\"/></xs:restriction></xs:complexContent></xs:complexType>")).is_err());
    // Adding a no-namespace attribute (not permitted by ##other) is invalid.
    assert!(c(&format!("{base}<xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\"/></xs:sequence><xs:attribute name=\"a\" type=\"xs:string\"/></xs:restriction></xs:complexContent></xs:complexType>")).is_err());
    // Positive control: narrowing the wildcard to a subset of `##other` is legal.
    assert!(c(&format!("{base}<xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\" minOccurs=\"0\"/></xs:sequence><xs:anyAttribute namespace=\"urn:x\"/></xs:restriction></xs:complexContent></xs:complexType>")).is_ok());
}

#[test]
fn wildcard_restriction_namespace_subset() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" targetNamespace=\"t\" xmlns:t=\"t\"";
    let c = |rns: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"B\"><xs:choice><xs:any namespace=\"##other\"/></xs:choice></xs:complexType><xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"t:B\"><xs:choice><xs:any namespace=\"{rns}\"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // ##targetNamespace is not within ##other (XSTS Particles_w3c/particlesOb014).
    assert!(c("##targetNamespace").is_err());
    // A list containing the target namespace is not within ##other (particlesOb016).
    assert!(c("##local foo ##targetNamespace").is_err());
    // In XSD 1.1 ##local (no-namespace) IS within ##other when the target is a real namespace
    // (particlesOb013/018 are valid).
    assert!(c("##local").is_ok());
    assert!(c("##local foo").is_ok());
    // ##other cannot restrict a finite list (particlesOb021).
    let c2 = crate::support::compile_str(
        format!(
            "<xs:schema {ns}><xs:complexType name=\"B\"><xs:choice><xs:any namespace=\"##local\"/></xs:choice></xs:complexType><xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"t:B\"><xs:choice><xs:any namespace=\"##other\"/></xs:choice></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
        ),
        |_| None,
    );
    assert!(c2.is_err());
}

#[test]
fn wildcard_may_only_contain_annotation() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |body: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:group name=\"g\"><xs:sequence><xs:any namespace=\"##any\">{body}</xs:any></xs:sequence></xs:group></xs:schema>"
            ),
            |_| None,
        )
    };
    // A nested xs:group inside xs:any is invalid (XSTS Group_w3c/groupO026).
    assert!(c("<xs:group ref=\"g\"/>").is_err());
    // An annotation child is allowed.
    assert!(c("<xs:annotation><xs:documentation>x</xs:documentation></xs:annotation>").is_ok());
}

/// A restricting wildcard's processContents must be identical or *stronger* than the base's
/// (strict > lax > skip); weakening it is invalid (XSD Particle Derivation OK (Any:Any); XSTS
/// Wildcards_w3c/wildZ008,wildZ009, Particles_w3c/particlesOb001,Ob002).
#[test]
fn wildcard_restriction_may_not_weaken_process_contents() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |bp: &str, rp: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"B\"><xs:sequence><xs:any namespace=\"##any\" processContents=\"{bp}\"/></xs:sequence></xs:complexType><xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:any namespace=\"##any\" processContents=\"{rp}\"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // Any weakening is invalid: strict->lax, strict->skip, lax->skip.
    assert!(c("strict", "skip").is_err());
    assert!(c("lax", "skip").is_err());
    assert!(c("strict", "lax").is_err());
    // Identical or stronger is fine.
    assert!(c("skip", "skip").is_ok());
    assert!(c("lax", "strict").is_ok());
    assert!(c("strict", "strict").is_ok());

    // The same rule applies to an `xs:anyAttribute` wildcard (XSTS Errata10_w3c/errC009).
    let a = |bp: &str, rp: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"B\"><xs:sequence><xs:element name=\"e\"/></xs:sequence><xs:anyAttribute processContents=\"{bp}\"/></xs:complexType><xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:element name=\"e\"/></xs:sequence><xs:anyAttribute processContents=\"{rp}\"/></xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    assert!(a("strict", "skip").is_err());
    assert!(a("strict", "lax").is_err());
    assert!(a("lax", "skip").is_err());
    assert!(a("skip", "skip").is_ok());
    assert!(a("lax", "strict").is_ok());
}

/// A wildcard's `notQName` tokens must be valid QNames whose prefixes resolve to an in-scope
/// namespace (XSTS Wild/wild036,wild037,wild038,wild039). `##defined`/`##definedSibling` are exempt.
#[test]
fn wildcard_not_qname_tokens_must_be_valid_qnames() {
    let ns =
        "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:t=\"urn:t\" targetNamespace=\"urn:t\"";
    let wrap = |not_qname: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"C\"><xs:sequence>\
             <xs:any namespace=\"##any\" notQName=\"{not_qname}\"/></xs:sequence></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // Undeclared prefix -> invalid (wild036/wild037).
    assert!(wrap("bad:foo").is_err());
    // Malformed QName -> invalid (wild038/wild039).
    assert!(wrap("t:1foo").is_err());
    assert!(wrap("t:").is_err());
    // A declared prefix with a valid local name stays valid.
    assert!(wrap("t:foo").is_ok());
    // The special tokens are exempt.
    assert!(wrap("##defined").is_ok());
    assert!(wrap("##definedSibling").is_ok());
}

/// A restriction's attribute wildcard must be a subset of the base's when either uses `notNamespace`
/// (XSTS Wild/wild020,wild021). `List ⊆ notNamespace(n)` iff no listed namespace is excluded;
/// `notNamespace(s) ⊆ notNamespace(n)` iff `n ⊆ s`.
#[test]
fn attribute_wildcard_restriction_respects_not_namespace() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |base_aw: &str, derived_aw: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:complexType name=\"B\"><xs:sequence/>{base_aw}</xs:complexType>\
             <xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\">\
             <xs:sequence/>{derived_aw}</xs:restriction></xs:complexContent></xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    let base =
        "<xs:anyAttribute notNamespace=\"urn:cain urn:abel urn:adam\" processContents=\"lax\"/>";
    // A listed namespace excluded by the base -> invalid (wild020).
    assert!(
        c(
            base,
            "<xs:anyAttribute namespace=\"urn:eve urn:adam\" processContents=\"lax\"/>"
        )
        .is_err()
    );
    // Excluding fewer namespaces than the base (so allowing more) -> invalid (wild021).
    assert!(
        c(
            base,
            "<xs:anyAttribute notNamespace=\"urn:adam\" processContents=\"lax\"/>"
        )
        .is_err()
    );
    // Excluding a superset of the base's exclusions stays valid.
    assert!(c(base, "<xs:anyAttribute notNamespace=\"urn:cain urn:abel urn:adam urn:seth\" processContents=\"lax\"/>").is_ok());
    // A list containing only namespaces the base admits stays valid.
    assert!(
        c(
            base,
            "<xs:anyAttribute namespace=\"urn:eve urn:seth\" processContents=\"lax\"/>"
        )
        .is_ok()
    );
}

/// When a complex type combines several attribute groups that each carry an `anyAttribute`, the
/// effective attribute wildcard is their intersection: the `notQName` exclusions accumulate, so an
/// attribute excluded by *either* group is rejected (XSD Attribute Wildcard Intersection; XSTS
/// Wild/wild043).
#[test]
fn attribute_wildcards_from_multiple_groups_intersect() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:complexType name=\"computer\"><xs:sequence/>\
          <xs:attributeGroup ref=\"a\"/><xs:attributeGroup ref=\"b\"/></xs:complexType>\
        <xs:attributeGroup name=\"a\"><xs:anyAttribute namespace=\"##local\" processContents=\"skip\" notQName=\"a b c\"/></xs:attributeGroup>\
        <xs:attributeGroup name=\"b\"><xs:anyAttribute namespace=\"##local\" processContents=\"skip\" notQName=\"c d e\"/></xs:attributeGroup>\
        <xs:element name=\"computer\" type=\"computer\"/></xs:schema>";
    // `a` is excluded by group a's notQName -> rejected (wild043.n1).
    assert!(
        crate::support::compile_and_validate(schema, "<computer a=\"a\"/>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // `d` is excluded by group b's notQName -> rejected.
    assert!(
        crate::support::compile_and_validate(schema, "<computer d=\"d\"/>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // `z` is excluded by neither group -> accepted.
    assert!(crate::support::compile_and_validate(schema, "<computer z=\"z\"/>", |_| None).is_ok());
}

/// When a complexContent *extension* combines the base's attribute wildcard with the extension's,
/// the result is their union: a `notQName` exclusion survives only if both wildcards exclude it, so
/// an attribute excluded by only one is still admitted (XSD Attribute Wildcard Union; XSTS
/// Wild/wild045, wild046).
#[test]
fn attribute_wildcards_union_on_extension() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:complexType name=\"computer\"><xs:sequence/><xs:attributeGroup ref=\"a\"/></xs:complexType>\
        <xs:complexType name=\"extended\"><xs:complexContent><xs:extension base=\"computer\">\
          <xs:attributeGroup ref=\"b\"/></xs:extension></xs:complexContent></xs:complexType>\
        <xs:attributeGroup name=\"a\"><xs:anyAttribute namespace=\"##local\" notQName=\"a b c\" processContents=\"skip\"/></xs:attributeGroup>\
        <xs:attributeGroup name=\"b\"><xs:anyAttribute namespace=\"##local\" notQName=\"c d e\" processContents=\"skip\"/></xs:attributeGroup>\
        <xs:element name=\"computer\" type=\"extended\"/></xs:schema>";
    // `d` is excluded only by group b -> admitted by the union (wild045.v2).
    assert!(crate::support::compile_and_validate(schema, "<computer d=\"d\"/>", |_| None).is_ok());
    // `a` is excluded only by group a -> admitted by the union.
    assert!(crate::support::compile_and_validate(schema, "<computer a=\"a\"/>", |_| None).is_ok());
    // `c` is excluded by both -> rejected.
    assert!(
        crate::support::compile_and_validate(schema, "<computer c=\"c\"/>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// A wildcard's `notQName="##definedSibling"` (elements) / `##defined` (attributes) is honoured at
/// validation time (XSTS Wild/wild070 element sibling, wild054 defined attribute).
#[test]
fn wildcard_defined_and_defined_sibling_exclusions_apply() {
    // Element wildcard excluding sibling element names.
    let elem = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"root\" type=\"zing\"/>\
        <xs:complexType name=\"zing\"><xs:sequence>\
          <xs:element name=\"a\" type=\"xs:string\"/><xs:element name=\"b\" type=\"xs:string\"/>\
          <xs:element name=\"c\" type=\"xs:string\"/>\
          <xs:any notQName=\"##definedSibling\" processContents=\"skip\" maxOccurs=\"unbounded\"/>\
        </xs:sequence></xs:complexType></xs:schema>";
    // The trailing <a/> is a defined sibling -> the wildcard may not match it (wild070.n1).
    assert!(
        crate::support::compile_and_validate(elem, "<root><a/><b/><c/><a/><e/></root>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A non-sibling name <e/> is matched by the wildcard.
    assert!(
        crate::support::compile_and_validate(elem, "<root><a/><b/><c/><e/></root>", |_| None)
            .is_ok()
    );

    // Attribute wildcard excluding globally-defined attribute names (##defined).
    let attr = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:complexType name=\"zing\"><xs:sequence/>\
          <xs:anyAttribute namespace=\"##any\" notQName=\"##defined\" processContents=\"skip\"/></xs:complexType>\
        <xs:element name=\"zing\" type=\"zing\"/>\
        <xs:attribute name=\"zang\" type=\"xs:date\"/></xs:schema>";
    // `zang` is a globally-defined attribute -> excluded (wild054.n1).
    assert!(
        crate::support::compile_and_validate(attr, "<zing zang=\"2008-12-12\"/>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // An undefined attribute name is admitted.
    assert!(crate::support::compile_and_validate(attr, "<zing other=\"x\"/>", |_| None).is_ok());
}

/// A strict element wildcard finds a global element declared in an imported document by that
/// element's own namespace (imported globals are keyed by their own targetNamespace, not the main
/// schema's) (XSTS Schema_w3c/schG*, Wildcards_w3c/wildG*).
#[test]
fn strict_wildcard_finds_imported_element() {
    let imported = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
        <xs:element name="bar" type="xs:string"/></xs:schema>"#;
    let main = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
        <xs:import namespace="urn:b" schemaLocation="b.xsd"/>
        <xs:element name="foo"><xs:complexType><xs:sequence>
          <xs:any namespace="##any" processContents="strict"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"###;
    let resolve = |loc: &str| (loc == "b.xsd").then(|| imported.to_string());
    // <foo> contains <b:bar> which is declared in the imported namespace -> the strict wildcard resolves it.
    assert!(
        crate::support::compile_and_validate(
            main,
            r#"<foo xmlns="urn:a"><bar xmlns="urn:b">x</bar></foo>"#,
            resolve
        )
        .is_ok()
    );
    // An undeclared foreign element is rejected by the strict wildcard.
    assert!(
        crate::support::compile_and_validate(
            main,
            r#"<foo xmlns="urn:a"><baz xmlns="urn:c"/></foo>"#,
            resolve
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn wildcard_assessment_validates_global_children_and_attributes() {
    let child = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="known" type="xs:int"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:any namespace="##any" processContents="strict"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"###;
    crate::support::ok(child, "<root><known>12</known></root>");
    let errors = messages(child, "<root><known>bad</known></root>");
    assert!(
        errors
            .iter()
            .any(|error| error.contains("\"bad\" is not a valid Int")),
        "{errors:?}"
    );

    let attr = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:attribute name="known" type="xs:int"/>
      <xs:element name="root"><xs:complexType>
        <xs:anyAttribute namespace="##any" processContents="strict"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    crate::support::ok(attr, r#"<root known="12"/>"#);
    let errors = messages(attr, r#"<root known="bad"/>"#);
    assert!(
        errors
            .iter()
            .any(|error| error.contains("\"bad\" is not a valid Int")),
        "{errors:?}"
    );
}

#[test]
fn xsd11_interleave_open_content_choice_nested_groups_and_follow_boundaries() {
    let opts = SchemaOptions::default().with_version(SchemaVersion::Xsd11);

    // Choice with unbounded and nested-group branches exercises max-occurrence merging under
    // interleave open content.
    let choice_max = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="##other" processContents="skip"/>
          </xs:openContent>
          <xs:choice>
            <xs:element name="a" type="xs:int" maxOccurs="unbounded"/>
            <xs:sequence>
              <xs:element name="b" type="xs:string"/>
              <xs:element name="a" type="xs:int"/>
            </xs:sequence>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    assert!(
        compile_and_validate_configured(
            choice_max,
            r#"<r><a xmlns="">1</a><x xmlns="urn:other"/><a>2</a></r>"#,
            |_| None,
            &opts,
        )
        .is_ok()
    );
    assert!(
        compile_and_validate_configured(
            choice_max,
            r#"<r><b>ok</b><x xmlns="urn:other"/><a>3</a></r>"#,
            |_| None,
            &opts,
        )
        .is_ok()
    );

    // Nullable choice followed by `end` under ##other interleave open content covers
    // non-matching first branch, follow-starts skip, disallowed local child, and empty end.
    let nullable_choice = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="##other" processContents="skip"/>
          </xs:openContent>
          <xs:sequence>
            <xs:choice>
              <xs:element name="a" type="xs:string"/>
              <xs:element name="b" type="xs:string" minOccurs="0"/>
            </xs:choice>
            <xs:element name="end" type="xs:string" minOccurs="0"/>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    for (xml, valid) in [
        ("<r><b/></r>", true),
        ("<r><end/></r>", true),
        ("<r/>", true),
        ("<r><bad/></r>", false),
    ] {
        assert_eq!(
            compile_and_validate_configured(nullable_choice, xml, |_| None, &opts).is_ok(),
            valid,
            "{xml}"
        );
    }

    // Required choice under interleave open content rejects empty content at end of children.
    let required_choice = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="##other" processContents="skip"/>
          </xs:openContent>
          <xs:choice>
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    assert!(compile_and_validate_configured(required_choice, "<r/>", |_| None, &opts).is_err());
}

#[test]
fn xsd11_interleave_open_content_follow_boundaries() {
    let opts = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    // Repeating sequence followed by a choice containing a wildcard and a trailing sequence
    // exercises term_can_start_with (Any), group_can_start_with (Sequence true/break, Choice),
    // and assign_particle_interleave group follow-break and failed-repeat break.
    let follow_groups = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType>
          <xs:openContent mode="interleave">
            <xs:any namespace="urn:open" processContents="skip"/>
          </xs:openContent>
          <xs:sequence>
            <xs:sequence minOccurs="0" maxOccurs="unbounded">
              <xs:element name="a" type="xs:string"/>
              <xs:element name="b" type="xs:string"/>
            </xs:sequence>
            <xs:choice minOccurs="0">
              <xs:element name="c" type="xs:string"/>
              <xs:any namespace="urn:wild" processContents="skip"/>
            </xs:choice>
            <xs:sequence minOccurs="0">
              <xs:element name="d" type="xs:string"/>
            </xs:sequence>
          </xs:sequence>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    for (xml, valid) in [
        ("<r><a/><b/><c/></r>", true),
        (r#"<r><a/><b/><w xmlns="urn:wild"/></r>"#, true),
        ("<r><a/><b/><d/></r>", true),
        ("<r><a/><b/><a/></r>", false),
    ] {
        assert_eq!(
            compile_and_validate_configured(follow_groups, xml, |_| None, &opts).is_ok(),
            valid,
            "{xml}"
        );
    }
}
