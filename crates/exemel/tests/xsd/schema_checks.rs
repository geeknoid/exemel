//! Schema representation and component constraints that make a schema document invalid at
//! compile time.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{bad_schema, compile_and_validate};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;
use exemel::xsd::ValidationError;

#[test]
fn schema_id_attributes_must_be_unique() {
    // Two elements with the same xs:ID id (the second with whitespace that collapses to the first)
    // is an invalid schema (XSTS Open/open038).
    let dup = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="a" type="xs:string" id="x1"/>
      <xs:element name="b" type="xs:string" id=" x1 "/>
    </xs:schema>"#;
    assert!(
        compile_and_validate(dup, "<a>y</a>", |_| None).is_err_and(crate::support::is_schema_error)
    );
    // Distinct ids are fine.
    let ok_ids = dup.replace(r#"id=" x1 ""#, r#"id="x2""#);
    assert!(compile_and_validate(&ok_ids, "<a>y</a>", |_| None).is_ok());
}

/// Derivation-control attributes (`block`/`final`/`blockDefault`/`finalDefault`) accept only the
/// keywords legal in their context; a bogus keyword — or one legal elsewhere but not here — is a
/// schema error, while `#all` must stand alone (XSTS ElemDecl/disallowedSubst00202m,
/// substgrpExcl00402m; ComplexType_w3c/ctA016,ctA025; Element_w3c/elemC009). The XSTS-tolerated
/// `final="extension"` on a `simpleType` (W3C Bugzilla 4064, stZ041) stays valid.
#[test]
fn illegal_block_final_keywords_are_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Bogus keyword anywhere.
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:element name="foo" block="foo"/></xs:schema>"#),
            |_| None
        )
        .is_err()
    );
    // `substitution` is legal for an element but not a complexType block/final.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType block="substitution" name="t"/></xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:complexType final="substitution" name="t"/></xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
    // `#all` may not be combined with other keywords.
    assert!(
        crate::support::compile_str(
            format!(
                r##"<xs:schema {ns}><xs:element name="e" block="#all extension"/></xs:schema>"##
            ),
            |_| None
        )
        .is_err()
    );
    // Legal uses stay valid.
    assert!(crate::support::compile_str(format!(
        r##"<xs:schema {ns}><xs:element name="e" block="extension substitution" final="#all"/></xs:schema>"##
    ), |_| None)
    .is_ok());
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns} blockDefault="restriction" finalDefault="list union"><xs:element name="e"/></xs:schema>"#
    ), |_| None)
    .is_ok());
    // XSTS-tolerated: `extension` on a simpleType `final` (Bugzilla 4064).
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}><xs:simpleType name="t" final="extension"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#
    ), |_| None)
    .is_ok());
}

#[test]
fn non_ncname_names_are_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:attribute name="" type="xs:string"/></xs:schema>"#),
            |_| None
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:attribute name="0" type="xs:string"/></xs:schema>"#),
            |_| None
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:element name="a:b"/></xs:schema>"#),
            |_| None
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns}><xs:element name="ok"/></xs:schema>"#),
            |_| None
        )
        .is_ok()
    );
}

/// xs:notation needs a name plus (per Primer erratum E1-16) at least one of a public/system
/// identifier; global element/attribute declarations may not carry particle- or local-only
/// attributes (XSTS Notations_w3c/notatA002,notatB001; Errata10_w3c/errC004; Attribute_w3c/attA001).
#[test]
fn notation_requirements_and_global_prohibited_attrs() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let compile = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // notation: missing name / missing both identifiers => error.
    assert!(compile("<xs:notation/>").is_err());
    assert!(compile(r#"<xs:notation name="n"/>"#).is_err());
    // notation: name + either identifier => ok.
    assert!(compile(r#"<xs:notation name="n" public="pub"/>"#).is_ok());
    assert!(compile(r#"<xs:notation name="n" system="urn:x"/>"#).is_ok());
    // Global attribute must not carry form/use/ref.
    assert!(compile(r#"<xs:attribute name="a" form="unqualified"/>"#).is_err());
    assert!(compile(r#"<xs:attribute name="a" use="required"/>"#).is_err());
    // Global element must not carry ref/minOccurs/maxOccurs.
    assert!(compile(r#"<xs:element name="e" minOccurs="0"/>"#).is_err());
    // A plain global element/attribute is fine.
    assert!(compile(r#"<xs:element name="e"/><xs:attribute name="a" type="xs:string"/>"#).is_ok());
}

/// A schema's `targetNamespace` attribute must not be the empty string (XSTS Schema_w3c/schZ014_b),
/// and an `enumeration` value of a `NOTATION`-derived type must reference a declared notation
/// (XSTS Notation/name00101m2).
#[test]
fn empty_target_namespace_and_notation_enumeration_are_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Empty targetNamespace is invalid; a present non-empty (or absent) one is fine.
    assert!(
        crate::support::compile_str(format!(r#"<xs:schema {ns} targetNamespace=""/>"#), |_| None)
            .is_err()
    );
    assert!(
        crate::support::compile_str(
            format!(r#"<xs:schema {ns} targetNamespace="urn:x"/>"#),
            |_| None
        )
        .is_ok()
    );
    assert!(crate::support::compile_str(format!("<xs:schema {ns}/>"), |_| None).is_ok());

    // An enumeration on a NOTATION restriction must name a declared notation.
    let schema = |enum_val: &str| {
        format!(
            r#"<xs:schema {ns} xmlns="t" targetNamespace="t">
                 <xs:notation name="png" public="image/png"/>
                 <xs:simpleType name="s">
                   <xs:restriction base="xs:NOTATION">
                     <xs:enumeration value="{enum_val}"/>
                   </xs:restriction>
                 </xs:simpleType>
               </xs:schema>"#
        )
    };
    assert!(crate::support::compile_str(schema("jpeg"), |_| None).is_err());
    assert!(crate::support::compile_str(schema("png"), |_| None).is_ok());
}

/// xs:element/xs:attribute need exactly one of name/ref; facets need a value; identity-constraint
/// pieces need their required attributes and constraint names must be unique (XSD
/// src-element/src-attribute; XSTS IdentityConstraint_w3c/idA016).
#[test]
fn required_attrs_and_ic_uniqueness() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let compile = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A local element with neither name nor ref.
    assert!(compile(
        r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element type="xs:int"/></xs:sequence></xs:complexType></xs:element>"#
    )
    .is_err());
    // A local element with both name and ref.
    assert!(compile(
        r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="c" ref="c"/></xs:sequence></xs:complexType></xs:element>"#
    )
    .is_err());
    // A facet without a value.
    assert!(compile(
        r#"<xs:simpleType name="t"><xs:restriction base="xs:string"><xs:maxLength/></xs:restriction></xs:simpleType>"#
    )
    .is_err());
    // keyref without refer, selector without xpath.
    assert!(compile(
        r#"<xs:element name="r"><xs:complexType/><xs:keyref name="k"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:keyref></xs:element>"#
    )
    .is_err());
    // Two identity constraints sharing a name.
    assert!(compile(
        r#"<xs:element name="r"><xs:complexType/>
           <xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:unique>
           <xs:unique name="u"><xs:selector xpath="c"/><xs:field xpath="d"/></xs:unique></xs:element>"#
    )
    .is_err());
    // Distinct names are fine.
    assert!(compile(
        r#"<xs:element name="r"><xs:complexType/>
           <xs:unique name="u1"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:unique>
           <xs:unique name="u2"><xs:selector xpath="c"/><xs:field xpath="d"/></xs:unique></xs:element>"#
    )
    .is_ok());
}

/// Boolean-valued schema attributes must be valid `xs:boolean` (XSTS ComplexType_w3c/ctA004,ctA006).
#[test]
fn invalid_boolean_attribute_values_are_rejected() {
    let s = |a: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:complexType {a} name="t"/></xs:schema>"#
        )
    };
    assert!(crate::support::compile_str(s(r#"abstract="TRUE""#), |_| None).is_err());
    assert!(crate::support::compile_str(s(r#"abstract="-1""#), |_| None).is_err());
    assert!(crate::support::compile_str(s(r#"abstract="yes""#), |_| None).is_err());
    assert!(crate::support::compile_str(s(r#"abstract="true""#), |_| None).is_ok());
    assert!(crate::support::compile_str(s(r#"abstract="0""#), |_| None).is_ok());
    // A huge (unbounded-precision) minOccurs is a valid nonNegativeInteger, not an error.
    let big = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="c" minOccurs="79228162514264337593543950335" maxOccurs="unbounded"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    assert!(crate::support::compile_str(big, |_| None).is_ok());
    let badmin = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:sequence><xs:element name="c" minOccurs="bad"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    assert!(crate::support::compile_str(badmin, |_| None).is_err());
}

/// `id` attributes must be NCNames and unique in a document (XSTS IdentityConstraint_w3c/idA002,idA006;
/// Notations_w3c/notatA005).
#[test]
fn invalid_or_duplicate_id_attributes_are_rejected() {
    let s = |body: &str| {
        format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{body}</xs:schema>"#)
    };
    assert!(
        crate::support::compile_str(s(r#"<xs:notation id="25" name="n" system="s"/>"#), |_| None)
            .is_err()
    );
    assert!(crate::support::compile_str(s(r#"<xs:element id="" name="e"/>"#), |_| None).is_err());
    assert!(
        crate::support::compile_str(
            s(r#"<xs:element id="dup" name="a"/><xs:element id="dup" name="b"/>"#),
            |_| None
        )
        .is_err()
    );
    assert!(
        crate::support::compile_str(
            s(r#"<xs:element id="ok1" name="a"/><xs:element id="ok2" name="b"/>"#),
            |_| None
        )
        .is_ok()
    );
}

/// Placement / occurrence representation constraints: local elements omit global-only attributes,
/// identity constraints live inside an element, model-group compositors take no name, local
/// group/attributeGroup are refs, minOccurs<=maxOccurs, and an attribute type must be simple
/// (XSTS Particles_w3c/particlesDa*, Wildcards_w3c/wildB027, ModelGroups_w3c/mgA013,
/// Group_w3c/attgB002, IdentityConstraint_w3c/idA020, Attribute_w3c/attD002).
#[test]
fn placement_and_occurrence_constraints() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Local element with a global-only attribute.
    assert!(c(r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="c" abstract="true"/></xs:sequence></xs:complexType></xs:element>"#).is_err());
    // Identity constraint at schema top level.
    assert!(
        c(r#"<xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:unique>"#)
            .is_err()
    );
    // Compositor with a name.
    assert!(c(r#"<xs:complexType name="t"><xs:all name="bad"><xs:element name="e"/></xs:all></xs:complexType>"#).is_err());
    // Named (non-ref) local attributeGroup.
    assert!(
        c(r#"<xs:attributeGroup name="g"><xs:attributeGroup name="nested"/></xs:attributeGroup>"#)
            .is_err()
    );
    // minOccurs greater than maxOccurs.
    assert!(c(r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:any minOccurs="2" maxOccurs="1"/></xs:sequence></xs:complexType></xs:element>"#).is_err());
    // Attribute whose type is a complex type.
    assert!(c(r#"<xs:complexType name="ct"><xs:sequence/></xs:complexType><xs:attribute name="a" type="ct"/>"#).is_err());
    // Annotation content that looks like a top-level identity constraint is ignored (well-formed).
    assert!(c(r#"<xs:element name="e"><xs:annotation><xs:appinfo><xs:unique name="x"/></xs:appinfo></xs:annotation></xs:element>"#).is_ok());
}

/// Facet ordering, identity-constraint content, notation-name uniqueness, and include
/// schemaLocation (XSTS DataTypes_w3c/*_minLength006, IdentityConstraint_w3c/idA035,idA037,
/// Notations_w3c/notatB005, Schema_w3c/schB3).
#[test]
fn facet_ordering_ic_content_and_misc_required() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |facets: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="xs:decimal">{facets}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st(r#"<xs:minInclusive value="7.7"/><xs:maxInclusive value="1.1"/>"#).is_err());
    assert!(st(r#"<xs:fractionDigits value="6"/><xs:totalDigits value="5"/>"#).is_err());
    let s = |facets: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="xs:string">{facets}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(s(r#"<xs:minLength value="6"/><xs:maxLength value="5"/>"#).is_err());
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // unique with a (keyref-only) refer.
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u" refer="x"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:unique></xs:element>"#).is_err());
    // unique lacking a selector/field.
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:annotation/></xs:unique></xs:element>"#).is_err());
    // Duplicate notation names.
    assert!(c(r#"<xs:notation name="n" public="p"/><xs:notation name="n" public="q"/>"#).is_err());
    // include without schemaLocation.
    assert!(c("<xs:include/>").is_err());

    // Positive controls ensure each construct family is not rejected wholesale.
    assert!(
        st(r#"<xs:minInclusive value="1.1"/><xs:maxInclusive value="7.7"/><xs:totalDigits value="6"/><xs:fractionDigits value="5"/>"#)
            .is_ok()
    );
    assert!(s(r#"<xs:minLength value="5"/><xs:maxLength value="6"/>"#).is_ok());
    assert!(c(r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="a"><xs:complexType><xs:attribute name="b" type="xs:string"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="@b"/></xs:unique></xs:element>"#).is_ok());
    assert!(c(r#"<xs:notation name="n" public="p"/><xs:notation name="m" public="q"/>"#).is_ok());
}

/// QName-valued attributes must be lexical QNames, wildcard namespace values must be well-formed,
/// element references carry no declaration-only attributes, and a complexType has at most one
/// direct model group / anyAttribute (XSTS Attribute_w3c/attD005, Wildcards_w3c/wildC035,
/// ElemDecl/name*, ComplexType_w3c/ctB037,ctB044).
#[test]
fn qname_wildcard_ref_and_ct_model_group_constraints() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Non-QName type value.
    assert!(c(r#"<xs:attribute name="a" type=":_"/>"#).is_err());
    // Invalid wildcard namespace token.
    assert!(c("<xs:complexType name=\"t\"><xs:sequence><xs:any namespace=\"##target\"/></xs:sequence></xs:complexType>").is_err());
    // Element reference carrying a declaration-only attribute.
    assert!(c(r#"<xs:element name="m" type="xs:string"/><xs:element name="r"><xs:complexType><xs:sequence><xs:element ref="m" nillable="true"/></xs:sequence></xs:complexType></xs:element>"#).is_err());
    // complexType with two direct model groups / two anyAttribute.
    assert!(c(r#"<xs:complexType name="t"><xs:sequence/><xs:choice/></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:sequence/><xs:anyAttribute/><xs:anyAttribute/></xs:complexType>"#).is_err());
    // Valid wildcard + ref remain accepted.
    assert!(c("<xs:complexType name=\"t\"><xs:sequence><xs:any namespace=\"##local http://x\"/></xs:sequence></xs:complexType>").is_ok());
    assert!(c(r#"<xs:element name="m" type="xs:string"/><xs:element name="r"><xs:complexType><xs:sequence><xs:element ref="m" minOccurs="0"/></xs:sequence></xs:complexType></xs:element>"#).is_ok());
}

/// In an import-free schema every type/element/group/attributeGroup reference must resolve; a
/// reference to the XSD namespace that is not a built-in is likewise invalid. Schemas that import
/// another namespace are exempted (the target may be unresolvable) (XSTS ComplexType_w3c/ctD003,
/// ElemDecl, Group_w3c).
#[test]
fn reference_existence_in_import_free_schemas() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Unknown XSD built-in.
    assert!(c(r#"<xs:complexType name="t"><xs:simpleContent><xs:restriction base="xs:something"/></xs:simpleContent></xs:complexType>"#).is_err());
    // Undefined element type / group ref / element ref.
    assert!(c(r#"<xs:element name="e" type="Missing"/>"#).is_err());
    assert!(
        c(r#"<xs:complexType name="t"><xs:group ref="missingGroup"/></xs:complexType>"#).is_err()
    );
    assert!(c(r#"<xs:complexType name="t"><xs:sequence><xs:element ref="missingElem"/></xs:sequence></xs:complexType>"#).is_err());
    // Defined references resolve.
    assert!(c(r#"<xs:simpleType name="MyT"><xs:restriction base="xs:string"/></xs:simpleType><xs:element name="e" type="MyT"/>"#).is_ok());
    // Imports exempt only references into unloaded namespaces; locally resolvable references remain
    // checked.
    assert!(crate::support::compile_str(format!(r#"<xs:schema {ns}><xs:import namespace="urn:o"/><xs:element name="e" type="Missing"/></xs:schema>"#), |_| None).is_err());
    assert!(crate::support::compile_str(format!(r#"<xs:schema {ns} xmlns:o="urn:o"><xs:import namespace="urn:o"/><xs:element name="e" type="o:Missing"/></xs:schema>"#), |_| None).is_ok());
}

/// xs:all placement/occurrence, all-group references, selector/field XPath subset, and keyref
/// refer resolution (XSTS Particles_w3c/particlesEa023, IdentityConstraint_w3c/idC038,idD012,idD014).
#[test]
fn all_group_xpath_and_keyref_refer() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // all nested in a sequence.
    assert!(c(r#"<xs:complexType name="t"><xs:sequence><xs:all><xs:element name="e"/></xs:all></xs:sequence></xs:complexType>"#).is_err());
    // Reference to an all-group with maxOccurs > 1.
    assert!(c(r#"<xs:group name="g"><xs:all><xs:element name="e"/></xs:all></xs:group><xs:complexType name="t"><xs:group ref="g" maxOccurs="2"/></xs:complexType>"#).is_err());
    // selector empty / absolute xpath.
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:selector xpath=""/><xs:field xpath="a"/></xs:unique></xs:element>"#).is_err());
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:selector xpath="/abs"/><xs:field xpath="a"/></xs:unique></xs:element>"#).is_err());
    // keyref refer to an undefined key.
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:keyref name="k" refer="nokey"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:keyref></xs:element>"#).is_err());
    // Valid all + keyref resolve.
    assert!(c(r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="row"/></xs:sequence></xs:complexType>
      <xs:key name="kk"><xs:selector xpath="row"/><xs:field xpath="@id"/></xs:key>
      <xs:keyref name="k" refer="kk"><xs:selector xpath="row"/><xs:field xpath="@ref"/></xs:keyref></xs:element>"#).is_ok());
}

/// default-xor-fixed, duplicate top-level names, complexType attribute ordering, selector content,
/// notation placement, and the XSD-namespace-attribute ban (XSTS Element_w3c/elemA006,elemD003,
/// ComplexType_w3c/ctB091, IdentityConstraint_w3c/idD018, Notations_w3c/notatE002,notatF001).
#[test]
fn structural_placement_and_duplicate_names() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(c(r#"<xs:element name="e" type="xs:string" default="a" fixed="b"/>"#).is_err());
    assert!(c(r#"<xs:element name="dup"/><xs:element name="dup"/>"#).is_err());
    assert!(c(r#"<xs:complexType name="foo"/><xs:simpleType name="foo"><xs:restriction base="xs:string"/></xs:simpleType>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:attribute name="a"/><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:selector xpath="a"><xs:selector xpath="b"/></xs:selector><xs:field xpath="c"/></xs:unique></xs:element>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:all><xs:notation name="n" public="p"/></xs:all></xs:complexType>"#).is_err());
    // XSD-namespace attribute (prefix bound to the XSD namespace).
    assert!(crate::support::compile_str(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:a=\"http://www.w3.org/2001/XMLSchema\"><xs:notation name=\"n\" public=\"p\" a:extra=\"x\"/></xs:schema>"
    , |_| None).is_err());
    // Foreign-namespace attributes remain allowed.
    assert!(crate::support::compile_str(
        "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\" xmlns:o=\"urn:o\"><xs:element name=\"e\" o:extra=\"x\"/></xs:schema>"
    , |_| None).is_ok());
}

/// Unknown schema-for-schemas attributes are rejected, and anyAttribute must follow the content
/// model (XSTS Attribute_w3c/attH001, ComplexType_w3c/ctB117).
#[test]
fn unknown_attributes_and_anyattribute_ordering() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // `value` is not a valid attribute of xs:attribute.
    assert!(c(r#"<xs:element name="e"><xs:complexType><xs:attribute name="a" value="x"/></xs:complexType></xs:element>"#).is_err());
    // Unknown attribute on a complexType.
    assert!(c(r#"<xs:complexType name="t" bogus="1"/>"#).is_err());
    // anyAttribute before the model group.
    assert!(c("<xs:complexType name=\"t\"><xs:anyAttribute namespace=\"##any\"/><xs:sequence><xs:element name=\"e\"/></xs:sequence></xs:complexType>").is_err());
    // A well-formed type with a model group then attributes then anyAttribute is fine.
    assert!(c("<xs:complexType name=\"t\"><xs:sequence><xs:element name=\"e\"/></xs:sequence><xs:attribute name=\"a\"/><xs:anyAttribute namespace=\"##any\"/></xs:complexType>").is_ok());
}

/// Cross-derivation facet restriction (a derived facet must narrow the base's), xs:all minOccurs,
/// type-xor-inline-type, and notation content (XSTS DataTypes_w3c/date_maxInclusive007,
/// ModelGroups_w3c/mgAa004, Attribute_w3c/attKa011, Notations_w3c/notatF002).
#[test]
fn facet_restriction_all_minoccurs_inline_type_and_notation_content() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A derived maxInclusive that widens the base's.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:maxInclusive value="10"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="d"><xs:restriction base="b"><xs:maxInclusive value="20"/></xs:restriction></xs:simpleType>"#).is_err());
    // A derived maxLength larger than the base's.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:string"><xs:maxLength value="3"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="d"><xs:restriction base="b"><xs:maxLength value="5"/></xs:restriction></xs:simpleType>"#).is_err());
    // xs:all with minOccurs 2.
    assert!(c(r#"<xs:complexType name="t"><xs:all minOccurs="2"><xs:element name="e"/></xs:all></xs:complexType>"#).is_err());
    // Attribute with both type and an inline simpleType.
    assert!(c(r#"<xs:attribute name="a" type="xs:int"><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:attribute>"#).is_err());
    // Notation with a non-annotation child.
    assert!(c(r#"<xs:notation name="n" public="p"><xs:sequence/></xs:notation>"#).is_err());
    // Valid narrowing / plain forms.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:maxInclusive value="10"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="d"><xs:restriction base="b"><xs:maxInclusive value="5"/></xs:restriction></xs:simpleType>"#).is_ok());
}

/// attribute default requires use=optional, at most one inline type, simpleType contains only
/// restriction/list/union, and model-group compositors contain only particles (XSTS
/// Attribute_w3c/attKb004,attI006, ComplexType_w3c/ctD009, ModelGroups_w3c/mgB008).
#[test]
fn content_model_child_and_attribute_use_rules() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(c(r#"<xs:complexType name="t"><xs:attribute name="a" use="required" default="x"/></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:attribute name="a"><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:attribute>"#).is_err());
    assert!(c(r#"<xs:simpleType name="t"><xs:sequence/></xs:simpleType>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:all><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:all></xs:complexType>"#).is_err());
    // Valid forms.
    assert!(c(r#"<xs:complexType name="t"><xs:attribute name="a" use="optional" default="x"/></xs:complexType>"#).is_ok());
    assert!(c(r#"<xs:complexType name="t"><xs:sequence><xs:element name="e"/></xs:sequence></xs:complexType>"#).is_ok());
}

/// An xs:attribute may only contain an annotation and an inline simpleType, and an xs:element only
/// an annotation, one inline type, alternatives and identity constraints (XSTS Attribute_w3c/
/// attP001,attP002,attQ002).
#[test]
fn element_attribute_child_content() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Nested attribute inside an attribute.
    assert!(c(r#"<xs:attribute name="a"><xs:attribute name="b"/></xs:attribute>"#).is_err());
    // Element inside an attribute.
    assert!(c(r#"<xs:attribute name="a"><xs:element name="e"/></xs:attribute>"#).is_err());
    // Attribute as a direct child of an element declaration.
    assert!(
        c(r#"<xs:element name="e"><xs:attribute name="a"/><xs:complexType/></xs:element>"#)
            .is_err()
    );
    // Well-formed declarations stay valid.
    assert!(c(r#"<xs:attribute name="a"><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:attribute>"#).is_ok());
    assert!(c(r#"<xs:element name="e"><xs:complexType/><xs:key name="k"><xs:selector xpath="."/><xs:field xpath="@a"/></xs:key></xs:element>"#).is_ok());
}

/// A local (nested) simpleType/complexType may not carry a name, and finalDefault propagates the
/// derivation block (XSTS SimpleType_w3c/stA008, stF035).
#[test]
fn local_named_type_and_final_default() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A named inline simpleType inside a restriction.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction><xs:simpleType name="nested"><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction></xs:simpleType>"#).is_err());
    // A nameless inline simpleType is fine.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction></xs:simpleType>"#).is_ok());
    // finalDefault="list" blocks list derivation of a type that does not override it.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns} finalDefault="list"><xs:simpleType name="b"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="t"><xs:list itemType="b"/></xs:simpleType></xs:schema>"#
    ), |_| None).is_err());
}

/// In a complex/simpleContent derivation the model group / facets must precede attribute
/// declarations (XSD schema-for-schemas order) (XSTS ComplexType_w3c/ctG051,ctD041).
#[test]
fn derivation_child_ordering() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Attribute before the model group in a complexContent restriction.
    let base = r#"<xs:complexType name="b"><xs:sequence><xs:any/></xs:sequence></xs:complexType>"#;
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:attribute name="a"/><xs:sequence><xs:element name="e"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#)).is_err());
    assert!(c(&format!(r#"{base}<xs:complexType name="d"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e"/></xs:sequence><xs:attribute name="a"/></xs:restriction></xs:complexContent></xs:complexType>"#)).is_ok());
    // Attribute before the simpleType in a simpleContent restriction.
    let sb = r#"<xs:complexType name="b"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#;
    assert!(c(&format!(r#"{sb}<xs:complexType name="d"><xs:simpleContent><xs:restriction base="b"><xs:attribute name="a"/><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction></xs:simpleContent></xs:complexType>"#)).is_err());
}

/// A global group/attributeGroup definition takes no occurrence, and a circular attributeGroup
/// reference is illegal in XSD 1.0 but permitted in XSD 1.1 (src-attribute_group.3 relaxation; XSTS
/// Group_w3c/groupD001, AttributeGroup_w3c/attgC010,attgC020).
#[test]
fn group_definition_occurrence_and_attr_group_cycles() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let cv = |body: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    // minOccurs on a named group definition.
    assert!(c(r#"<xs:group name="g" minOccurs="1"><xs:sequence><xs:element name="e"/></xs:sequence></xs:group>"#).is_err());
    // Circular attributeGroup reference: forbidden in XSD 1.0 (src-attribute_group.3), permitted in
    // XSD 1.1 (the relaxation; XSTS AttributeGroup_w3c/attgC020).
    let self_ref =
        r#"<xs:attributeGroup name="a"><xs:attributeGroup ref="a"/></xs:attributeGroup>"#;
    assert!(cv(self_ref, SchemaVersion::Xsd10).is_err());
    assert!(cv(self_ref, SchemaVersion::Xsd11).is_ok());
    // Indirect cycle: likewise 1.0-only.
    let indirect = r#"<xs:attributeGroup name="a"><xs:attributeGroup ref="b"/></xs:attributeGroup><xs:attributeGroup name="b"><xs:attributeGroup ref="a"/></xs:attributeGroup>"#;
    assert!(cv(indirect, SchemaVersion::Xsd10).is_err());
    assert!(cv(indirect, SchemaVersion::Xsd11).is_ok());
    // A well-formed group definition and acyclic attributeGroup are valid.
    assert!(c(r#"<xs:group name="g"><xs:sequence><xs:element name="e"/></xs:sequence></xs:group><xs:attributeGroup name="a"><xs:attribute name="x"/></xs:attributeGroup>"#).is_ok());
}

/// elementFormDefault/attributeFormDefault take a form value, and an element/attribute reference may
/// only contain an annotation (XSTS Element_w3c/elemH003,elemP007).
#[test]
fn form_default_and_reference_content() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Empty elementFormDefault.
    assert!(crate::support::compile_str(format!(r#"<xs:schema {ns} elementFormDefault=""><xs:element name="e" type="xs:string"/></xs:schema>"#), |_| None).is_err());
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // An element reference with a nested declaration.
    assert!(c(r#"<xs:element name="e" type="xs:string"/><xs:complexType name="t"><xs:sequence><xs:element ref="e"><xs:complexType/></xs:element></xs:sequence></xs:complexType>"#).is_err());
    // A bare reference is valid.
    assert!(c(r#"<xs:element name="e" type="xs:string"/><xs:complexType name="t"><xs:sequence><xs:element ref="e"/></xs:sequence></xs:complexType>"#).is_ok());
}

/// xs:anyAttribute must be the last attribute in a complex/simpleContent derivation (XSTS
/// ComplexType_w3c/ctG077).
#[test]
fn any_attribute_must_be_last() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = "<xs:complexType name=\"b\"><xs:sequence><xs:element name=\"e\" minOccurs=\"0\"/></xs:sequence><xs:attribute name=\"a\"/><xs:anyAttribute namespace=\"##any\"/></xs:complexType>";
    // anyAttribute before a plain attribute in a complexContent restriction.
    assert!(c(&format!("{base}<xs:complexType name=\"d\"><xs:complexContent><xs:restriction base=\"b\"><xs:sequence><xs:element name=\"e\" minOccurs=\"0\"/></xs:sequence><xs:anyAttribute namespace=\"##local\"/><xs:attribute name=\"a\"/></xs:restriction></xs:complexContent></xs:complexType>")).is_err());
    // Correct order is valid.
    assert!(c(&format!("{base}<xs:complexType name=\"d\"><xs:complexContent><xs:restriction base=\"b\"><xs:sequence><xs:element name=\"e\" minOccurs=\"0\"/></xs:sequence><xs:attribute name=\"a\"/><xs:anyAttribute namespace=\"##local\"/></xs:restriction></xs:complexContent></xs:complexType>")).is_ok());
}

/// The prefix of a QName-valued attribute must be bound to an in-scope namespace (XSTS
/// SimpleType_w3c/stC004, stD009).
#[test]
fn qname_prefix_must_be_bound() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // An unbound prefix on a restriction base is invalid.
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="foo:string"/></xs:simpleType>"#)
            .is_err()
    );
    // An unbound prefix in a list itemType is invalid.
    assert!(c(r#"<xs:simpleType name="t"><xs:list itemType="foo:int"/></xs:simpleType>"#).is_err());
    // A bound prefix (xs) is valid.
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="xs:string"/></xs:simpleType>"#).is_ok()
    );
}

/// An xs:all may only contain element particles, a complex type may have at most one xs:ID-typed
/// attribute, and a restriction may not add an attribute wildcard the base lacks (XSTS
/// ModelGroups_w3c/mgQ004; ComplexType_w3c/ctM004, ctO005).
#[test]
fn all_content_id_count_and_restriction_wildcard() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A nested sequence inside xs:all is invalid.
    assert!(c(r#"<xs:complexType name="t"><xs:all><xs:element name="e1"/><xs:sequence><xs:element name="e2"/></xs:sequence></xs:all></xs:complexType>"#).is_err());
    // Two xs:ID-typed attributes on one complex type are invalid in XSD 1.0 but legal in 1.1
    // (XSTS ComplexType_w3c/ctM004, saxon Id/id001).
    let two_ids = r#"<xs:complexType name="t"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="a" type="xs:ID"/><xs:attribute name="b" type="xs:ID"/></xs:extension></xs:simpleContent></xs:complexType>"#;
    let opts10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    assert!(
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{two_ids}</xs:schema>"),
            |_| None,
            &opts10
        )
        .is_err()
    );
    assert!(c(two_ids).is_ok());
    // A restriction adding an anyAttribute the base lacks is invalid.
    assert!(c("<xs:complexType name=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence></xs:complexType><xs:complexType name=\"R\"><xs:complexContent><xs:restriction base=\"B\"><xs:sequence><xs:element name=\"e\" type=\"xs:string\"/></xs:sequence><xs:anyAttribute namespace=\"##other\"/></xs:restriction></xs:complexContent></xs:complexType>").is_err());
}

#[test]
fn annotation_only_contains_appinfo_and_documentation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A nested annotation is invalid (XSTS Annotations_w3c/annotB001).
    assert!(
        c(r"<xs:annotation><xs:annotation><xs:appinfo/></xs:annotation></xs:annotation>").is_err()
    );
    // appinfo/documentation (with any source, including empty) are valid children (XSTS annotB002/B003).
    assert!(
        c(r#"<xs:annotation><xs:appinfo source=""/><xs:documentation source=""/></xs:annotation>"#)
            .is_ok()
    );
}

#[test]
fn xml_lang_must_be_valid_language() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |lang: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:annotation><xs:documentation xml:lang=\"{lang}\"/></xs:annotation></xs:schema>"
            ),
            |_| None,
        )
    };
    // Empty / whitespace-only xml:lang is invalid (XSTS Annotations_w3c/annotF001, annotF003).
    assert!(c("").is_err());
    assert!(c(" ").is_err());
    // A well-formed language tag is valid.
    assert!(c("en").is_ok());
    assert!(c("en-US").is_ok());
}

/// A boolean-valued schema attribute (`mixed`/`nillable`/`abstract`) accepts the `"1"` literal, not
/// only `"true"` — e.g. a `mixed="1"` complex type permits character content (XSTS All/all003).
#[test]
fn boolean_schema_attributes_accept_the_numeric_literal() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"doc\"><xs:complexType mixed=\"1\"><xs:all>\
          <xs:element name=\"a\" minOccurs=\"0\" maxOccurs=\"5\"/>\
        </xs:all></xs:complexType></xs:element></xs:schema>";
    // mixed="1" -> character content permitted, empty all-group satisfied.
    assert!(crate::support::compile_and_validate(schema, "<doc>banana</doc>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(schema, "<doc><a/>text<a/></doc>", |_| None).is_ok()
    );
}

/// A schema family for the renaming test. In each text, `%ns%` and `%ns2%` stand for target
/// namespaces and `%name%` for a user type that the test names either distinctly or after the
/// built-in type `name`.
struct RenamingCase {
    label: &'static str,
    xsd11: bool,
    names: &'static [&'static str],
    schema: &'static str,
    documents: &'static [(&'static str, &'static str)],
    rejected: Option<&'static str>,
    instances: &'static [(&'static str, bool)],
}

#[derive(Debug, PartialEq)]
enum RenamingOutcome {
    Rejected,
    Assessed(Vec<(Vec<String>, Option<Vec<String>>)>),
}

#[derive(Clone, Copy, Debug)]
struct Renaming {
    builtin_names: bool,
    namespace_copy: bool,
    numeric_booleans: bool,
}

impl Renaming {
    fn apply(self, case: &RenamingCase, text: &str, schema_text: bool) -> String {
        let (ns, ns2) = if self.namespace_copy {
            ("urn:copy:a", "urn:copy:b")
        } else {
            ("urn:a", "urn:b")
        };
        let mut out = text.replace("%ns2%", ns2).replace("%ns%", ns);
        for name in case.names {
            let renamed = if self.builtin_names {
                (*name).to_string()
            } else {
                format!("user-{name}")
            };
            out = out.replace(&format!("%{name}%"), &renamed);
        }
        if schema_text && self.numeric_booleans {
            out = out
                .replace("=\"true\"", "=\"1\"")
                .replace("=\"false\"", "=\"0\"");
        }
        out
    }

    fn assess(self, case: &RenamingCase) -> (RenamingOutcome, Option<String>) {
        let options = SchemaOptions::default().with_version(if case.xsd11 {
            SchemaVersion::Xsd11
        } else {
            SchemaVersion::Xsd10
        });
        let schema = self.apply(case, case.schema, true);
        let resolver = |location: &str| {
            case.documents
                .iter()
                .find(|(name, _)| *name == location)
                .map(|(_, text)| self.apply(case, text, true))
        };
        let normalize = |findings: &[ValidationError]| -> Vec<String> {
            findings
                .iter()
                .map(|finding| {
                    format!("{:?} {}", finding.category(), finding.path().unwrap_or(""))
                        .replace("urn:copy:", "urn:")
                })
                .collect()
        };
        let dom = match crate::support::compile_str_with_options(&schema, resolver, &options) {
            Ok(dom) => dom,
            Err(error) => return (RenamingOutcome::Rejected, Some(error.to_string())),
        };
        let streaming =
            crate::support::compile_streaming_str_with_options(&schema, resolver, &options).ok();
        let mut reports = Vec::new();
        for (instance, _) in case.instances {
            let xml = self.apply(case, instance, false);
            let document = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
            let dom_report = dom.validate(&document).unwrap();
            let stream_findings = streaming.as_ref().and_then(|streaming| {
                let mut reader = StringEventReader::from_str(&xml);
                let mut session = streaming.validate_events();
                let report = loop {
                    let Some(event) = reader.next_event().transpose().unwrap() else {
                        break session.finish();
                    };
                    if let Err(error) = session.push(&event) {
                        break Err(error);
                    }
                };
                match report {
                    Ok(report) => Some(normalize(report.findings())),
                    Err(error) if error.to_string().contains("does not support") => None,
                    Err(error) => panic!("{}: {error:?}", case.label),
                }
            });
            reports.push((normalize(dom_report.findings()), stream_findings));
        }
        (RenamingOutcome::Assessed(reports), None)
    }
}

const RENAMING_CASES: &[RenamingCase] = &[
    RenamingCase {
        label: "alternative type that restricts xs:string",
        xsd11: true,
        names: &["int"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%int%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:element name="e" type="xs:decimal"><xs:alternative test="@k" type="t:%int%"/></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: Some("not validly derived"),
        instances: &[],
    },
    RenamingCase {
        label: "alternative type that restricts the declared type",
        xsd11: true,
        names: &["string"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%string%"><xs:restriction base="xs:decimal"/></xs:simpleType>
          <xs:element name="e" type="xs:decimal"><xs:alternative test="@k" type="t:%string%"/></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (r#"<t:e xmlns:t="%ns%">5</t:e>"#, true),
            (r#"<t:e xmlns:t="%ns%">five</t:e>"#, false),
        ],
    },
    RenamingCase {
        label: "default and fixed values",
        xsd11: false,
        names: &["date"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%date%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:element name="r"><xs:complexType>
            <xs:sequence><xs:element name="e" type="t:%date%" default="TBD" minOccurs="0"/></xs:sequence>
            <xs:attribute name="a" type="t:%date%" fixed="TBD"/>
          </xs:complexType></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (r#"<t:r xmlns:t="%ns%" a="TBD"><e/></t:r>"#, true),
            (r#"<t:r xmlns:t="%ns%" a="2020-01-01"/>"#, false),
        ],
    },
    RenamingCase {
        label: "facet values",
        xsd11: false,
        names: &["date", "decimal", "NMTOKENS"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%date%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="Code"><xs:restriction base="t:%date%">
            <xs:enumeration value="TBD"/><xs:enumeration value="NA"/>
          </xs:restriction></xs:simpleType>
          <xs:simpleType name="%decimal%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="Short"><xs:restriction base="t:%decimal%"><xs:maxLength value="2"/></xs:restriction></xs:simpleType>
          <xs:simpleType name="%NMTOKENS%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="Empty"><xs:restriction base="t:%NMTOKENS%"><xs:maxLength value="0"/></xs:restriction></xs:simpleType>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="c" type="t:Code" maxOccurs="unbounded"/>
            <xs:element name="s" type="t:Short" minOccurs="0"/>
            <xs:element name="z" type="t:Empty" minOccurs="0"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (
                r#"<t:r xmlns:t="%ns%"><c>TBD</c><c>NA</c><s>ab</s><z/></t:r>"#,
                true,
            ),
            (r#"<t:r xmlns:t="%ns%"><c>XX</c></t:r>"#, false),
            (
                r#"<t:r xmlns:t="%ns%"><c>NA</c><s>abc</s><z>a</z></t:r>"#,
                false,
            ),
        ],
    },
    RenamingCase {
        label: "attribute typed by a complex type",
        xsd11: false,
        names: &["string"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:complexType name="%string%"/>
          <xs:element name="e"><xs:complexType><xs:attribute name="a" type="t:%string%"/></xs:complexType></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: Some("must be a simple type"),
        instances: &[],
    },
    RenamingCase {
        label: "keyref values compared in a user type",
        xsd11: false,
        names: &["int"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%int%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:complexType name="V"><xs:attribute name="v" type="t:%int%"/></xs:complexType>
          <xs:element name="r">
            <xs:complexType><xs:sequence>
              <xs:element name="k" type="t:V" maxOccurs="unbounded"/>
              <xs:element name="f" type="t:V" minOccurs="0" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType>
            <xs:key name="key"><xs:selector xpath="k"/><xs:field xpath="@v"/></xs:key>
            <xs:keyref name="kr" refer="t:key"><xs:selector xpath="f"/><xs:field xpath="@v"/></xs:keyref>
          </xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (
                r#"<t:r xmlns:t="%ns%"><k v="1"/><k v="01"/><f v="01"/></t:r>"#,
                true,
            ),
            (r#"<t:r xmlns:t="%ns%"><k v="1"/><f v="01"/></t:r>"#, false),
        ],
    },
    RenamingCase {
        label: "keyref to one of two keys that share a local name",
        xsd11: true,
        names: &["token"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" xmlns:b="%ns2%" targetNamespace="%ns%">
          <xs:import namespace="%ns2%" schemaLocation="b.xsd"/>
          <xs:complexType name="%token%"><xs:attribute name="v" type="xs:string"/></xs:complexType>
          <xs:element name="root">
            <xs:complexType><xs:sequence>
              <xs:element name="x" type="t:%token%" maxOccurs="unbounded"/>
              <xs:element name="y" type="t:%token%" maxOccurs="unbounded"/>
              <xs:element name="r" type="t:%token%" maxOccurs="unbounded"/>
            </xs:sequence></xs:complexType>
            <xs:key name="k"><xs:selector xpath="x"/><xs:field xpath="@v"/></xs:key>
            <xs:key ref="b:k"/>
            <xs:keyref name="kr" refer="t:k"><xs:selector xpath="r"/><xs:field xpath="@v"/></xs:keyref>
          </xs:element>
        </xs:schema>"#,
        documents: &[(
            "b.xsd",
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="%ns2%">
              <xs:element name="holder">
                <xs:complexType/>
                <xs:key name="k"><xs:selector xpath="y"/><xs:field xpath="@v"/></xs:key>
              </xs:element>
            </xs:schema>"#,
        )],
        rejected: None,
        instances: &[
            (
                r#"<t:root xmlns:t="%ns%"><x v="1"/><y v="2"/><r v="1"/></t:root>"#,
                true,
            ),
            (
                r#"<t:root xmlns:t="%ns%"><x v="1"/><y v="2"/><r v="2"/></t:root>"#,
                false,
            ),
        ],
    },
    RenamingCase {
        label: "chameleon include in two namespaces",
        xsd11: false,
        names: &["date"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:include schemaLocation="common.xsd"/>
          <xs:import namespace="%ns2%" schemaLocation="b.xsd"/>
          <xs:element name="e" type="t:%date%"/>
        </xs:schema>"#,
        documents: &[
            (
                "common.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:simpleType name="%date%"><xs:restriction base="xs:string"><xs:maxLength value="3"/></xs:restriction></xs:simpleType>
                </xs:schema>"#,
            ),
            (
                "b.xsd",
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:b="%ns2%" targetNamespace="%ns2%">
                  <xs:include schemaLocation="common.xsd"/>
                  <xs:element name="r" type="b:%date%"/>
                </xs:schema>"#,
            ),
        ],
        rejected: None,
        instances: &[
            (r#"<b:r xmlns:b="%ns2%">TBD</b:r>"#, true),
            (r#"<t:e xmlns:t="%ns%">abc</t:e>"#, true),
            (r#"<b:r xmlns:b="%ns2%">TBDX</b:r>"#, false),
        ],
    },
    RenamingCase {
        label: "xsi:type",
        xsd11: false,
        names: &["int", "decimal"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%int%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:simpleType name="%decimal%"><xs:restriction base="xs:decimal"><xs:maxInclusive value="10"/></xs:restriction></xs:simpleType>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="v" type="xs:decimal" maxOccurs="unbounded"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (
                r#"<t:r xmlns:t="%ns%" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><v xsi:type="t:%decimal%">5</v></t:r>"#,
                true,
            ),
            (
                r#"<t:r xmlns:t="%ns%" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><v xsi:type="t:%decimal%">50</v></t:r>"#,
                false,
            ),
            (
                r#"<t:r xmlns:t="%ns%" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><v xsi:type="t:%int%">5</v></t:r>"#,
                false,
            ),
        ],
    },
    RenamingCase {
        label: "list item type",
        xsd11: false,
        names: &["IDREFS"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%IDREFS%"><xs:restriction base="xs:string"><xs:maxLength value="2"/></xs:restriction></xs:simpleType>
          <xs:simpleType name="Items"><xs:list itemType="t:%IDREFS%"/></xs:simpleType>
          <xs:element name="e" type="t:Items"/>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (r#"<t:e xmlns:t="%ns%">ab cd</t:e>"#, true),
            (r#"<t:e xmlns:t="%ns%">abc</t:e>"#, false),
        ],
    },
    RenamingCase {
        label: "ID types",
        xsd11: false,
        names: &["ID"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%">
          <xs:simpleType name="%ID%"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="v" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="a" type="t:%ID%"/>
              <xs:attribute name="b" type="t:%ID%" default="x"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (
                r#"<t:r xmlns:t="%ns%"><v a="1 2"/><v a="1 2"/></t:r>"#,
                true,
            ),
            (r#"<t:r xmlns:t="%ns%"><v c="1"/></t:r>"#, false),
        ],
    },
    RenamingCase {
        label: "boolean schema attributes",
        xsd11: true,
        names: &["anyType"],
        schema: r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="%ns%" targetNamespace="%ns%" defaultAttributes="t:ga">
          <xs:attributeGroup name="ga"><xs:attribute name="x" use="required"/></xs:attributeGroup>
          <xs:element name="h" type="xs:string" abstract="true"/>
          <xs:element name="m" type="xs:string" substitutionGroup="t:h"/>
          <xs:complexType name="%anyType%" mixed="true" defaultAttributesApply="false">
            <xs:sequence>
              <xs:element ref="t:h"/>
              <xs:element name="n" type="xs:int" nillable="true"/>
            </xs:sequence>
          </xs:complexType>
          <xs:element name="r" type="t:%anyType%"/>
        </xs:schema>"#,
        documents: &[],
        rejected: None,
        instances: &[
            (
                r#"<t:r xmlns:t="%ns%" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">text<t:m>a</t:m><n xsi:nil="true"/></t:r>"#,
                true,
            ),
            (r#"<t:r xmlns:t="%ns%"><t:h>a</t:h><n>1</n></t:r>"#, false),
        ],
    },
];

/// Naming user types after built-in types, copying a schema into other namespaces, and spelling
/// schema booleans as `1` and `0` must not change any compile result or validation finding.
#[test]
fn renaming_user_types_after_builtins_and_moving_namespaces_changes_no_result() {
    for case in RENAMING_CASES {
        let plain = Renaming {
            builtin_names: false,
            namespace_copy: false,
            numeric_booleans: false,
        };
        let (expected, message) = plain.assess(case);
        match (&expected, case.rejected) {
            (RenamingOutcome::Rejected, Some(text)) => assert!(
                message.as_deref().is_some_and(|m| m.contains(text)),
                "{}: {message:?}",
                case.label
            ),
            (RenamingOutcome::Assessed(reports), None) => {
                for ((dom, streaming), (instance, valid)) in reports.iter().zip(case.instances) {
                    assert_eq!(
                        dom.is_empty(),
                        *valid,
                        "{} DOM {instance}: {dom:?}",
                        case.label
                    );
                    if let Some(streaming) = streaming {
                        assert_eq!(
                            streaming.is_empty(),
                            *valid,
                            "{} streaming {instance}: {streaming:?}",
                            case.label
                        );
                    }
                }
            }
            _ => panic!("{}: {expected:?} {message:?}", case.label),
        }
        for (builtin_names, namespace_copy, numeric_booleans) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
            (true, true, true),
        ] {
            let renaming = Renaming {
                builtin_names,
                namespace_copy,
                numeric_booleans,
            };
            let (outcome, message) = renaming.assess(case);
            assert_eq!(
                outcome, expected,
                "{} {renaming:?}: {message:?}",
                case.label
            );
            if let Some(text) = case.rejected {
                assert!(
                    message.as_deref().is_some_and(|m| m.contains(text)),
                    "{} {renaming:?}: {message:?}",
                    case.label
                );
            }
        }
    }
}

#[test]
fn substitution_group_diamond_union_deduplicates_visited_members() {
    let diamond = |member_type: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="U3"><xs:union memberTypes="xs:integer"/></xs:simpleType>
              <xs:simpleType name="U1"><xs:union memberTypes="U3"/></xs:simpleType>
              <xs:simpleType name="U2"><xs:union memberTypes="U3"/></xs:simpleType>
              <xs:simpleType name="U0"><xs:union memberTypes="U1 U2"/></xs:simpleType>
              <xs:element name="head" type="U0"/>
              <xs:element name="member" type="{member_type}" substitutionGroup="head"/>
            </xs:schema>"#
        )
    };
    let ok = compile_and_validate(diamond("xs:int"), "<member>42</member>", |_| None);
    assert!(ok.is_ok(), "int derives from U0 through U3: {ok:?}");
    bad_schema(&diamond("xs:string"), "is not derived from head type");
}
