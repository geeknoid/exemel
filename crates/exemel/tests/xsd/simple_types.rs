//! Simple type definitions: derivation by restriction, list and union.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{bad, compile_str, ok};
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn anonymous_union_members_keep_distinct_facets_after_memo_warmup() {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document;
    #[cfg(not(feature = "readwrite-dom"))]
    use exemel::dom::ReadOnlyDocument as Document;
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Choice"><xs:union>
        <xs:simpleType><xs:restriction base="xs:string">
          <xs:pattern value="[A-Z]{2}"/>
        </xs:restriction></xs:simpleType>
        <xs:simpleType><xs:restriction base="xs:int">
          <xs:minInclusive value="0"/><xs:maxInclusive value="10"/>
        </xs:restriction></xs:simpleType>
      </xs:union></xs:simpleType>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="Choice" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    let prefix = "<item>AB</item><item>5</item>".repeat(24);
    for (last, valid) in [("AB", true), ("5", true), ("11", false), ("word", false)] {
        let xml = format!("<root>{prefix}<item>{last}</item></root>");
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            model.validate(&document).unwrap().is_valid(),
            valid,
            "{last}"
        );
        #[cfg(feature = "readonly-dom")]
        {
            let compact = ReadOnlyDocument::from_document(&document).unwrap();
            assert_eq!(
                model.validate(&compact).unwrap().is_valid(),
                valid,
                "{last}"
            );
        }
    }
}

const LIST_UNION: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="ints">
    <xs:list itemType="xs:int"/>
  </xs:simpleType>
  <xs:simpleType name="intOrKeyword">
    <xs:union memberTypes="xs:int">
      <xs:simpleType>
        <xs:restriction base="xs:string">
          <xs:enumeration value="none"/>
        </xs:restriction>
      </xs:simpleType>
    </xs:union>
  </xs:simpleType>
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="nums" type="ints"/>
        <xs:element name="pick" type="intOrKeyword"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn list_and_union_simple_types() {
    ok(LIST_UNION, "<v><nums>1 2 3</nums><pick>42</pick></v>");
    ok(LIST_UNION, "<v><nums>10</nums><pick>none</pick></v>");
    bad(LIST_UNION, "<v><nums>1 x 3</nums><pick>1</pick></v>"); // x not an int
    bad(LIST_UNION, "<v><nums>1</nums><pick>maybe</pick></v>"); // not int or "none"
}

const NESTED_UNION_FACETS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:simpleType name="intOrWord">
    <xs:union memberTypes="xs:int xs:NCName"/>
  </xs:simpleType>
  <xs:simpleType name="picked">
    <xs:restriction base="intOrWord">
      <xs:enumeration value="1"/>
      <xs:enumeration value="yes"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:simpleType name="digits">
    <xs:restriction base="intOrWord">
      <xs:pattern value="[0-9]+"/>
    </xs:restriction>
  </xs:simpleType>
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="pickedOrDate"/>
        <xs:element name="b" type="digitsOrBool"/>
        <xs:element name="c" type="plain"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
  <xs:simpleType name="pickedOrDate"><xs:union memberTypes="picked xs:date"/></xs:simpleType>
  <xs:simpleType name="digitsOrBool"><xs:union memberTypes="digits xs:boolean"/></xs:simpleType>
  <xs:simpleType name="plain"><xs:union memberTypes="intOrWord xs:date"/></xs:simpleType>
</xs:schema>"#;

#[test]
fn nested_union_members_apply_their_own_facets() {
    ok(
        NESTED_UNION_FACETS,
        "<v><a>yes</a><b>12</b><c> word </c></v>",
    );
    ok(
        NESTED_UNION_FACETS,
        "<v><a>2024-01-01</a><b>true</b><c>2024-01-01</c></v>",
    );
    bad(NESTED_UNION_FACETS, "<v><a>no</a><b>1</b><c>1</c></v>"); // outside the enumeration
    bad(NESTED_UNION_FACETS, "<v><a>1</a><b>abc</b><c>1</c></v>"); // fails the pattern
    bad(NESTED_UNION_FACETS, "<v><a>1</a><b>1</b><c>a b</c></v>"); // no member accepts it
}

#[test]
fn union_fixed_value_uses_first_valid_member() {
    // A `fixed` value on a union-typed element compares by each value's *first* valid member.
    let boolean_int = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" fixed="1"><xs:simpleType>
        <xs:union memberTypes="xs:boolean xs:int xs:string"/>
      </xs:simpleType></xs:element>
    </xs:schema>"#;
    // Both "1" and "true" select xs:boolean -> value true == true (XSTS SimpleType_w3c/stE050).
    ok(boolean_int, "<root>true</root>");

    let bool_int_double = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" fixed="1.0"><xs:simpleType>
        <xs:union memberTypes="xs:boolean xs:int xs:double"/>
      </xs:simpleType></xs:element>
    </xs:schema>"#;
    // fixed "1.0" selects xs:double, but "1" selects the earlier xs:boolean -> different value
    // spaces, so the fixed constraint is violated (XSTS SimpleType_w3c/stE054).
    bad(bool_int_double, "<root>1</root>");

    let bool_float = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" fixed="1.0"><xs:simpleType>
        <xs:union memberTypes="xs:boolean xs:float xs:double xs:normalizedString"/>
      </xs:simpleType></xs:element>
    </xs:schema>"#;
    // Both "1.0" and "1.000" select xs:float -> equal numeric value (XSTS SimpleType_w3c/stE055).
    ok(bool_float, "<root>1.000</root>");
}

#[test]
fn list_types_have_implicit_min_length_one() {
    let mk = |facet: &str, value: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="v"><xs:simpleType><xs:restriction base="xs:NMTOKENS">
                <xs:{facet} value="{value}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        )
    };
    // NMTOKENS/IDREFS/ENTITIES have an effective minLength of 1, so a length facet below 1 is a
    // schema error (XSTS DataTypes_w3c/NMTOKENS_minLength001/004, NMTOKENS_maxLength001).
    crate::support::bad_schema(&mk("minLength", "0"), "minLength");
    crate::support::bad_schema(&mk("maxLength", "0"), "minLength");
    // A minLength/maxLength of 1 or more is a legal stronger (or equal) restriction.
    ok(&mk("minLength", "1"), "<v>a</v>");
    ok(&mk("maxLength", "3"), "<v>a b</v>");
}

#[test]
fn inline_simple_type_restriction_preserves_list_variety_and_facets() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v">
        <xs:simpleType>
          <xs:restriction>
            <xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType>
            <xs:length value="3"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(schema, "<v>1 2 3</v>");
    bad(schema, "<v>1 2</v>");
    bad(schema, "<v>1 x 3</v>");
}

#[test]
fn circular_multi_member_union_is_rejected() {
    use crate::support::bad_schema as bad;
    // A union that transitively includes itself is invalid even when it has several members (XSD
    // Datatypes src-simple-type "Circular Unions"; XSTS Simple/simple017-020). Cycle detection
    // must also catch cycles that run through a multi-member union, not just single-member ones.
    bad(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="chap"><xs:union memberTypes="dt xs:time"/></xs:simpleType>
          <xs:simpleType name="dt"><xs:union memberTypes="xs:date xs:dateTime chap"/></xs:simpleType>
          <xs:element name="e" type="chap"/>
        </xs:schema>"#,
        "defined in terms of itself",
    );
    // A non-circular multi-member union is valid.
    ok(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="chap"><xs:union memberTypes="dt xs:time"/></xs:simpleType>
          <xs:simpleType name="dt"><xs:union memberTypes="xs:date xs:dateTime"/></xs:simpleType>
          <xs:element name="e" type="chap"/>
        </xs:schema>"#,
        "<e>12:00:00</e>",
    );
}

#[test]
fn union_with_empty_member_types_and_no_inline_is_invalid() {
    // xs:union needs a non-empty memberTypes or at least one inline simpleType; an empty
    // memberTypes="" with no members is invalid (XSD src-union; XSTS unitsLength/d2_4_1_3si01).
    let bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="u"><xs:union memberTypes=""/></xs:simpleType>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad, |_| None).is_err());
    // A whitespace-only memberTypes is likewise empty.
    let ws = bad.replace(r#"memberTypes="""#, r#"memberTypes="   ""#);
    assert!(crate::support::compile_str(&ws, |_| None).is_err());
    // A real member is fine.
    let ok = bad.replace(r#"memberTypes="""#, r#"memberTypes="xs:integer""#);
    assert!(crate::support::compile_str(&ok, |_| None).is_ok());
}

#[test]
fn user_type_shadowing_builtin_anysimpletype_is_not_a_cycle() {
    // A user complexType named `anySimpleType` (in a non-XSD namespace) may extend the built-in
    // xs:anySimpleType — it does not derive from itself — and another type may restrict the user
    // type via simpleContent (XSTS ibmData typeAlternatives/s3_12v04).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:t" xmlns:tns="urn:t">
      <xs:complexType name="anySimpleType"><xs:simpleContent>
        <xs:extension base="xs:anySimpleType"><xs:attribute name="k" type="xs:string"/></xs:extension>
      </xs:simpleContent></xs:complexType>
      <xs:complexType name="floatType"><xs:simpleContent>
        <xs:restriction base="tns:anySimpleType">
          <xs:simpleType><xs:restriction base="xs:float"/></xs:simpleType>
        </xs:restriction>
      </xs:simpleContent></xs:complexType>
      <xs:element name="root" type="tns:floatType"/>
    </xs:schema>"#;
    assert!(
        crate::support::compile_str_with_options(
            schema,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11)
        )
        .is_ok(),
        "user anySimpleType extending xs:anySimpleType is not a self-cycle"
    );
}

#[test]
fn builtin_base_is_not_captured_by_a_user_type_of_the_same_local_name() {
    // Built-in references remain namespace-qualified when a user type has the same local name.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        targetNamespace="urn:t" xmlns:tns="urn:t">
      <xs:simpleType name="string"><xs:restriction base="xs:string">
        <xs:maxLength value="4"/>
      </xs:restriction></xs:simpleType>
      <xs:complexType name="anyType"><xs:simpleContent>
        <xs:extension base="xs:anySimpleType"/>
      </xs:simpleContent></xs:complexType>
      <xs:element name="root" type="tns:string"/>
    </xs:schema>"#;
    // The user `tns:string` facet applies, proving the base chain was really resolved rather than
    // collapsed into a placeholder by a depth bail-out (which would have dropped `maxLength`).
    ok(schema, r#"<root xmlns="urn:t">ok</root>"#);
    bad(schema, r#"<root xmlns="urn:t">too long</root>"#);
}

/// xs:list / xs:union member structure, and identity-constraint selector-before-field ordering
/// (XSD src-list/src-union/src-identity-constraint; XSTS SimpleType_w3c, IdentityConstraint_w3c/idA044).
#[test]
fn list_union_and_selector_ordering() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // list with neither / both itemType and inline type.
    assert!(c(r#"<xs:simpleType name="t"><xs:list/></xs:simpleType>"#).is_err());
    assert!(c(r#"<xs:simpleType name="t"><xs:list itemType="xs:int"><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType></xs:list></xs:simpleType>"#).is_err());
    // union with neither memberTypes nor inline members.
    assert!(c(r#"<xs:simpleType name="t"><xs:union/></xs:simpleType>"#).is_err());
    // field before selector.
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:field xpath="b"/><xs:selector xpath="a"/></xs:unique></xs:element>"#).is_err());
    // Valid list / union / selector order.
    assert!(c(r#"<xs:simpleType name="t"><xs:list itemType="xs:int"/></xs:simpleType>"#).is_ok());
    assert!(
        c(r#"<xs:simpleType name="t"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>"#)
            .is_ok()
    );
    assert!(c(r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:selector xpath="a"/><xs:field xpath="b"/></xs:unique></xs:element>"#).is_ok());
}

/// A simpleType must contain exactly one restriction/list/union derivation: an annotation-only
/// simpleType and one with two derivations are both illegal (XSTS SimpleType_w3c/stB001,stB004).
#[test]
fn simple_type_exactly_one_derivation() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // No derivation (annotation only).
    assert!(c(r#"<xs:simpleType name="t"><xs:annotation><xs:documentation>x</xs:documentation></xs:annotation></xs:simpleType>"#).is_err());
    // Two derivations.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"/><xs:restriction base="xs:int"/></xs:simpleType>"#).is_err());
    // Exactly one derivation is valid.
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="xs:string"/></xs:simpleType>"#).is_ok()
    );
}

/// A simpleType's restriction/list/union may only contain an annotation, inline simpleType(s) and
/// (for restriction) facets; the restriction base must be a simple type (XSTS SimpleType_w3c/
/// stC003,stC011,stC029,stD015,stF008).
#[test]
fn simple_type_derivation_children() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // restriction base is the complex ur-type anyType.
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="xs:anyType"/></xs:simpleType>"#)
            .is_err()
    );
    // restriction with two inline simpleTypes.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:restriction></xs:simpleType>"#).is_err());
    // anyAttribute inside a simpleType restriction.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"><xs:anyAttribute/></xs:restriction></xs:simpleType>"#).is_err());
    // unknown (misspelled) facet element.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"><xs:encoding value="base64"/></xs:restriction></xs:simpleType>"#).is_err());
    // list with two inline simpleTypes.
    assert!(c(r#"<xs:simpleType name="t"><xs:list><xs:simpleType><xs:restriction base="xs:int"/></xs:simpleType><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:list></xs:simpleType>"#).is_err());
    // Valid forms.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"><xs:minInclusive value="0"/></xs:restriction></xs:simpleType>"#).is_ok());
    assert!(c(r#"<xs:simpleType name="t"><xs:list itemType="xs:int"/></xs:simpleType>"#).is_ok());
    assert!(
        c(r#"<xs:simpleType name="t"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>"#)
            .is_ok()
    );
}

/// SimpleType derivation rules: list/union member types must be simple, a `final` type blocks the
/// matching derivation, and list/union varieties restrict which facets apply (XSTS
/// SimpleType_w3c/stJ003,stK003,stZ003,stF018,stF024).
#[test]
fn simple_type_variety_and_final_rules() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // list itemType / union memberType may not be a complex type.
    assert!(c(r#"<xs:complexType name="ct"><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType><xs:simpleType name="t"><xs:list itemType="ct"/></xs:simpleType>"#).is_err());
    assert!(c(r#"<xs:complexType name="ct"><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType><xs:simpleType name="t"><xs:union memberTypes="ct"/></xs:simpleType>"#).is_err());
    // A type final for list/restriction blocks that derivation.
    assert!(c(r#"<xs:simpleType name="b" final="list"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="t"><xs:list itemType="b"/></xs:simpleType>"#).is_err());
    assert!(c(r#"<xs:simpleType name="b" final="restriction"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="t"><xs:restriction base="b"><xs:minLength value="1"/></xs:restriction></xs:simpleType>"#).is_err());
    // length/range facets don't apply to a union; only pattern/enumeration do.
    let u = r#"<xs:simpleType name="u"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>"#;
    assert!(c(&format!(r#"{u}<xs:simpleType name="t"><xs:restriction base="u"><xs:maxLength value="5"/></xs:restriction></xs:simpleType>"#)).is_err());
    assert!(c(&format!(r#"{u}<xs:simpleType name="t"><xs:restriction base="u"><xs:enumeration value="1"/></xs:restriction></xs:simpleType>"#)).is_ok());
    // A list admits length facets.
    let l = r#"<xs:simpleType name="l"><xs:list itemType="xs:int"/></xs:simpleType>"#;
    assert!(c(&format!(r#"{l}<xs:simpleType name="t"><xs:restriction base="l"><xs:length value="3"/></xs:restriction></xs:simpleType>"#)).is_ok());
    assert!(c(&format!(r#"{l}<xs:simpleType name="t"><xs:restriction base="l"><xs:maxInclusive value="5"/></xs:restriction></xs:simpleType>"#)).is_err());
}

/// A user simpleType may not restrict `xs:anySimpleType` (the simple ur-type has an absent
/// {variety}); only the built-in primitives derive from it (XSTS SimpleType_w3c/stZ005, stZ006).
#[test]
fn restriction_base_any_simple_type_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="xs:anySimpleType"/></xs:simpleType>"#)
            .is_err()
    );
    // Restricting a concrete primitive is fine.
    assert!(
        c(r#"<xs:simpleType name="t"><xs:restriction base="xs:string"/></xs:simpleType>"#).is_ok()
    );
}

/// The item type of an xs:list may not itself be a list (XSTS SimpleType_w3c/stJ019).
#[test]
fn list_item_type_may_not_be_a_list() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let inner = r#"<xs:simpleType name="li"><xs:list itemType="xs:int"/></xs:simpleType>"#;
    // A list whose named itemType is itself a list is invalid.
    assert!(
        c(&format!(
            r#"{inner}<xs:simpleType name="ll"><xs:list itemType="li"/></xs:simpleType>"#
        ))
        .is_err()
    );
    // A list of an inline list is likewise invalid.
    assert!(c(r#"<xs:simpleType name="ll"><xs:list><xs:simpleType><xs:list itemType="xs:int"/></xs:simpleType></xs:list></xs:simpleType>"#).is_err());
    // A list of an atomic type is valid.
    assert!(c(r#"<xs:simpleType name="l"><xs:list itemType="xs:int"/></xs:simpleType>"#).is_ok());
}

/// A named type may not derive from itself, directly or transitively (XSTS Element_w3c/elemM003).
#[test]
fn type_may_not_derive_from_itself() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A simpleType restricting itself is circular.
    assert!(c(r#"<xs:simpleType name="foo"><xs:restriction base="foo"><xs:pattern value="[0-9]{5}"/></xs:restriction></xs:simpleType>"#).is_err());
    // An indirect two-type cycle is circular.
    assert!(c(r#"<xs:simpleType name="a"><xs:restriction base="b"/></xs:simpleType><xs:simpleType name="b"><xs:restriction base="a"/></xs:simpleType>"#).is_err());
    // A normal derivation chain is valid.
    assert!(c(r#"<xs:simpleType name="a"><xs:restriction base="xs:string"/></xs:simpleType><xs:simpleType name="b"><xs:restriction base="a"/></xs:simpleType>"#).is_ok());
}

#[test]
fn list_item_type_may_not_be_any_simple_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A list of xs:anySimpleType (·variety· absent) is invalid (XSTS SimpleType_w3c/stZ011).
    assert!(
        c(r#"<xs:simpleType name="l"><xs:list itemType="xs:anySimpleType"/></xs:simpleType>"#)
            .is_err()
    );
    // ... including via a facetless restriction chain that reaches anySimpleType.
    assert!(
        c(r#"<xs:simpleType name="s"><xs:restriction base="xs:anySimpleType"/></xs:simpleType><xs:simpleType name="l"><xs:list itemType="s"/></xs:simpleType>"#)
            .is_err()
    );
    // A list of a genuine atomic type stays valid.
    assert!(c(r#"<xs:simpleType name="l"><xs:list itemType="xs:int"/></xs:simpleType>"#).is_ok());
    // A union with a direct xs:anySimpleType member is invalid in XSD 1.1 (the compile() default),
    // though XSD 1.0 permits it (XSTS SimpleType_w3c/stE053: valid 1.0, invalid 1.1; Simple/simple053).
    assert!(c(r#"<xs:simpleType name="u"><xs:union memberTypes="xs:int xs:anySimpleType"/></xs:simpleType>"#).is_err());
}

/// A simple type must not be defined (transitively) in terms of itself through a `union memberTypes`
/// or `list itemType` edge; the pure circular unions are rejected (XSD no circular type
/// definitions; XSTS `union/s3_16_2si01/02/04/05`). A multi-member union that also has a valid
/// member is left alone (the disputed `SimpleType_w3c/stE110` case).
#[test]
fn circular_union_types_are_rejected() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // u1 is a direct member of its own union.
    assert!(c(r#"<xs:simpleType name="u1"><xs:union memberTypes="u1"/></xs:simpleType>"#).is_err());
    // Cycle through restriction + single-member union: u1 -> u1_base -> u1.
    assert!(c(r#"<xs:simpleType name="u1"><xs:restriction base="u1_base"/></xs:simpleType><xs:simpleType name="u1_base"><xs:union memberTypes="u1"/></xs:simpleType>"#).is_err());
    // A multi-member union that transitively includes itself is a circular union, invalid per the
    // spec (src-simple-type "Circular Unions") even with valid built-in members: st -> st2 -> st.
    // The disputed MS stE110 marks this valid, but that contradicts the spec and its own
    // simple017-020 counterparts, so exemel rejects it as a spec-correct divergence from the
    // corpus expectation.
    assert!(c(r#"<xs:simpleType name="st"><xs:union memberTypes="xs:int xs:string st2"/></xs:simpleType><xs:simpleType name="st2"><xs:union memberTypes="st"/></xs:simpleType>"#).is_err());
    // Positive controls: acyclic union, restriction, and list chains still compile.
    assert!(
        c(r#"<xs:simpleType name="u1"><xs:union memberTypes="xs:int xs:string"/></xs:simpleType>"#)
            .is_ok()
    );
    assert!(c(r#"<xs:simpleType name="u1"><xs:restriction base="u1_base"/></xs:simpleType><xs:simpleType name="u1_base"><xs:union memberTypes="xs:int"/></xs:simpleType>"#).is_ok());
    assert!(c(r#"<xs:simpleType name="st"><xs:union memberTypes="xs:int st2"/></xs:simpleType><xs:simpleType name="st2"><xs:list itemType="xs:string"/></xs:simpleType>"#).is_ok());
}

#[test]
fn huge_nonneg_upper_and_lower_facets_behave_as_unbounded_and_unsatisfiable() {
    let huge_max = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:maxLength value="99999999999999999999999999999999999999999"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    ok(huge_max, "<v>hello</v>");

    let huge_min = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="v">
        <xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:minLength value="99999999999999999999999999999999999999999"/>
          </xs:restriction>
        </xs:simpleType>
      </xs:element>
    </xs:schema>"#;
    bad(huge_min, "<v>hello</v>");
}

#[test]
fn substitution_group_final_restriction_checks_transitive_inline_builtin_and_list_members() {
    // Transitive inline simpleType restricting a named intermediate type that restricts the head.
    let transitive_inline = |head_final: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="HeadType"><xs:restriction base="xs:string"/></xs:simpleType>
              <xs:simpleType name="MidType"><xs:restriction base="HeadType">
                <xs:maxLength value="10"/>
              </xs:restriction></xs:simpleType>
              <xs:element name="head" type="HeadType" {head_final}/>
              <xs:element name="member" substitutionGroup="head">
                <xs:simpleType><xs:restriction base="MidType">
                  <xs:minLength value="1"/>
                </xs:restriction></xs:simpleType>
              </xs:element>
            </xs:schema>"#
        )
    };
    assert!(compile_str(transitive_inline(r#"final="restriction""#), |_| None).is_err());
    assert!(compile_str(transitive_inline(""), |_| None).is_ok());

    // Built-in hierarchy walk (`xs:int` transitively restricts `xs:integer`).
    let builtin_sub = |head_final: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="head" type="xs:integer" {head_final}/>
              <xs:element name="member" substitutionGroup="head" type="xs:int"/>
            </xs:schema>"#
        )
    };
    assert!(compile_str(builtin_sub(r#"final="restriction""#), |_| None).is_err());
    assert!(compile_str(builtin_sub(""), |_| None).is_ok());

    // Non-restriction user simpleType (`xs:list`) stops the restriction chain walk cleanly.
    let list_member = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Words"><xs:list itemType="xs:string"/></xs:simpleType>
      <xs:element name="head" type="xs:anySimpleType" final="restriction"/>
      <xs:element name="member" substitutionGroup="head" type="Words"/>
    </xs:schema>"#;
    assert!(compile_str(list_member, |_| None).is_ok());
}
