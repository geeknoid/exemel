#![expect(clippy::unwrap_used, reason = "test code")]
//! Public-API tests for the [`SchemaOptions`] compile modes: the XSD 1.0/1.1 [`SchemaVersion`] switch and
//! the strict/lenient [`RegexProfile`]. These exercise public XSD entry
//! points only, so they live as integration tests.

use crate::support::ValidateLoadedDocument as _;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{RegexProfile, SchemaOptions, SchemaVersion};

const XS: &str = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

#[test]
fn defaults_and_builder_methods() {
    let d = SchemaOptions::default();
    assert_eq!(d.version(), SchemaVersion::Xsd11);
    assert_eq!(d.regex_profile(), RegexProfile::Strict);

    let o = SchemaOptions::default()
        .with_version(SchemaVersion::Xsd10)
        .with_regex_profile(RegexProfile::Lenient);
    assert_eq!(o.version(), SchemaVersion::Xsd10);
    assert_eq!(o.regex_profile(), RegexProfile::Lenient);
    assert_eq!(SchemaVersion::Xsd10.to_string(), "XSD 1.0");
    assert_eq!(SchemaVersion::Xsd11.to_string(), "XSD 1.1");
    // The builder does not mutate the shared default.
    assert_eq!(SchemaOptions::default().version(), SchemaVersion::Xsd11);
}

/// An `xs:all` element child with `maxOccurs > 1` is a 1.1 relaxation: valid under the default
/// (1.1), a schema-validity error under 1.0 (XSTS `Additional_w3c/addB095`, `ModelGroups_w3c/mgA016`).
#[test]
fn all_child_max_occurs_gt_one_is_xsd11_only() {
    let xsd = format!(
        r#"<xs:schema {XS}>
             <xs:complexType name="T">
               <xs:all>
                 <xs:element name="a" type="xs:string" maxOccurs="2"/>
               </xs:all>
             </xs:complexType>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&xsd, |_| None).is_ok(),
        "1.1 default accepts"
    );
    assert!(
        crate::support::compile_str_with_options(&xsd, |_| None, &SchemaOptions::default()).is_ok(),
        "explicit default (1.1) accepts"
    );
    assert!(
        crate::support::compile_str_with_options(
            &xsd,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err(),
        "1.0 rejects a repeated all child"
    );
}

/// A wildcard (`xs:any`) inside `xs:all` is a 1.1 relaxation: valid under the default (1.1), a
/// schema-validity error under 1.0 (XSTS `Particles_w3c/particles00104m1`).
#[test]
fn wildcard_in_all_is_xsd11_only() {
    let xsd = format!(
        r###"<xs:schema {XS}>
             <xs:complexType name="T">
               <xs:all>
                 <xs:element name="a" type="xs:string"/>
                 <xs:any namespace="##other" processContents="skip"/>
               </xs:all>
             </xs:complexType>
           </xs:schema>"###
    );
    assert!(
        crate::support::compile_str(&xsd, |_| None).is_ok(),
        "1.1 default accepts"
    );
    assert!(
        crate::support::compile_str_with_options(
            &xsd,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
        )
        .is_err(),
        "1.0 rejects a wildcard in xs:all"
    );
}

/// XSD 1.0 forbids a literal `-` immediately after a range in a character class; XSD 1.1 relaxes
/// this (XSTS `Regex_w3c/reF20`,`reG26`,`reH19` — 1.0-invalid, 1.1-valid). A dash before a
/// subtraction (`[a-z--[b-z]]`) or at the end stays valid in both.
#[test]
fn char_class_dash_after_range_is_xsd10_only() {
    let pat = |p: &str| {
        format!(
            r#"<xs:schema {XS}><xs:element name="r" type="S"/><xs:simpleType name="S"><xs:restriction base="xs:string"><xs:pattern value="{p}"/></xs:restriction></xs:simpleType></xs:schema>"#
        )
    };
    let xsd10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    // `[a-d-b-c]`: a dash after the a-d range — 1.0-invalid, 1.1-valid.
    assert!(
        crate::support::compile_str(pat("[a-d-b-c]"), |_| None).is_ok(),
        "1.1 default accepts"
    );
    assert!(
        crate::support::compile_str_with_options(pat("[a-d-b-c]"), |_| None, &xsd10).is_err(),
        "1.0 rejects a dash after a range"
    );
    // A dash before a subtraction stays valid even in 1.0.
    assert!(
        crate::support::compile_str_with_options(pat("[a-z--[b-z]]"), |_| None, &xsd10).is_ok(),
        "1.0 allows a dash before a class subtraction"
    );
}

/// a schema-validity error under the default (strict) profile, accepted under lenient as `{0,m}`
/// (XSTS `Regex_w3c/reC65..reC68`).
#[test]
fn empty_lower_bound_quantifier_is_lenient_only() {
    let xsd = format!(
        r#"<xs:schema {XS}>
             <xs:element name="r" type="S"/>
             <xs:simpleType name="S">
               <xs:restriction base="xs:string">
                 <xs:pattern value="a{{,2}}"/>
               </xs:restriction>
             </xs:simpleType>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_str(&xsd, |_| None).is_err(),
        "strict default rejects {{,2}}"
    );
    assert!(
        crate::support::compile_str_with_options(
            &xsd,
            |_| None,
            &SchemaOptions::default().with_regex_profile(RegexProfile::Lenient)
        )
        .is_ok(),
        "lenient accepts {{,2}}"
    );
}

/// A value constraint (`fixed` or `default`) on an `xs:ID`-typed declaration is a schema-validity
/// error in XSD 1.0 but valid in 1.1 (XSTS `ElemDecl/valueconstraint01001m2..m6`,
/// `Attribute_w3c/attZ013a`,`attZ013b` — each invalid in 1.0, valid in 1.1).
#[test]
fn value_constraint_on_id_type_is_xsd11_only() {
    for vc in ["fixed", "default"] {
        let xsd = format!(
            r#"<xs:schema {XS}>
                 <xs:element name="id" type="xs:ID" {vc}="alpha"/>
               </xs:schema>"#
        );
        assert!(
            crate::support::compile_str(&xsd, |_| None).is_ok(),
            "1.1 default accepts {vc} on xs:ID"
        );
        assert!(
            crate::support::compile_str_with_options(
                &xsd,
                |_| None,
                &SchemaOptions::default().with_version(SchemaVersion::Xsd10)
            )
            .is_err(),
            "1.0 rejects {vc} on xs:ID"
        );
    }
}

#[test]
fn lenient_profile_accepts_only_its_documented_extension() {
    let lenient = SchemaOptions::default().with_regex_profile(RegexProfile::Lenient);
    for (pattern, lenient_accepts) in [("a{,2}", true), ("?a", false), ("a{2,1}", false)] {
        let xsd = format!(
            r#"<xs:schema {XS}>
                 <xs:simpleType name="S">
                   <xs:restriction base="xs:string"><xs:pattern value="{pattern}"/></xs:restriction>
                 </xs:simpleType>
               </xs:schema>"#
        );
        assert!(
            crate::support::compile_str(&xsd, |_| None).is_err(),
            "strict rejects {pattern}"
        );
        assert_eq!(
            crate::support::compile_str_with_options(&xsd, |_| None, &lenient).is_ok(),
            lenient_accepts,
            "lenient {pattern}"
        );
    }
}

#[test]
fn lenient_empty_lower_bound_matches_as_zero_min() {
    let xsd = format!(
        r#"<xs:schema {XS}>
             <xs:element name="r" type="S"/>
             <xs:simpleType name="S">
               <xs:restriction base="xs:string">
                 <xs:pattern value="a{{,2}}"/>
               </xs:restriction>
             </xs:simpleType>
           </xs:schema>"#
    );
    let opts = SchemaOptions::default().with_regex_profile(RegexProfile::Lenient);
    let schema = crate::support::compile_str_with_options(&xsd, |_| None, &opts).unwrap();
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<r></r>"
            )))
            .is_ok(),
        "0 a's"
    );
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<r>aa</r>"
            )))
            .is_ok(),
        "2 a's"
    );
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<r>aaa</r>"
            )))
            .is_err(),
        "3 a's exceed the upper bound"
    );
}
