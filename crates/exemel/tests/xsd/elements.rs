//! Element declarations: global and local elements, nillable and abstract elements, fixed and
//! default values, and the `block` and `final` controls.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad, compile_and_validate, compile_and_validate_configured, invalid_messages, messages, ok,
    order_errors,
};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaOptions;
use exemel::xsd::SchemaVersion;

#[test]
fn namespace_bound_value_constraints_keep_schema_and_instance_bindings_separate() {
    for (definition, fixed, equivalent, different) in [
        ("<xs:restriction base='xs:QName'/>", "p:a", "q:a", "p:a"),
        (
            "<xs:list itemType='xs:QName'/>",
            "p:a p:b",
            "q:a q:b",
            "p:a p:b",
        ),
        (
            "<xs:union memberTypes='xs:QName xs:string'/>",
            "p:a",
            "q:a",
            "p:a",
        ),
        (
            "<xs:restriction base='xs:NOTATION'><xs:enumeration value='p:a'/><xs:enumeration value='o:a'/></xs:restriction>",
            "p:a",
            "q:a",
            "p:a",
        ),
    ] {
        for path in ["element", "complex", "attribute"] {
            let declaration = match path {
                "complex" => format!(
                    "<xs:complexType name='C'><xs:simpleContent><xs:extension base='T'/></xs:simpleContent></xs:complexType>\
                     <xs:element name='v' type='C' fixed='{fixed}'/>"
                ),
                "attribute" => format!(
                    "<xs:attribute name='a' type='T' fixed='{fixed}'/>\
                     <xs:element name='v'><xs:complexType><xs:attribute ref='a'/></xs:complexType></xs:element>"
                ),
                _ => format!("<xs:element name='v' type='T' fixed='{fixed}'/>"),
            };
            let schema = format!(
                "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:right' xmlns:o='urn:other'>\
                 <xs:import namespace='urn:right' schemaLocation='right.xsd'/>\
                 <xs:import namespace='urn:other' schemaLocation='other.xsd'/>\
                 <xs:simpleType name='T'>{definition}</xs:simpleType>{declaration}</xs:schema>"
            );
            let resolver = |location: &str| {
                let namespace = match location {
                    "right.xsd" => "urn:right",
                    "other.xsd" => "urn:other",
                    _ => return None,
                };
                Some(format!(
                    "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='{namespace}'>\
                     <xs:notation name='a' public='a'/></xs:schema>"
                ))
            };
            for (value, valid) in [(equivalent, true), (different, false)] {
                let xml = if path == "attribute" {
                    format!("<v xmlns:q='urn:right' xmlns:p='urn:other' a='{value}'/>")
                } else {
                    format!("<v xmlns:q='urn:right' xmlns:p='urn:other'>{value}</v>")
                };
                assert_eq!(
                    compile_and_validate(&schema, &xml, resolver).is_ok(),
                    valid,
                    "{path}: {definition}: {xml}"
                );
            }
            for constraint in ["fixed", "default"] {
                let schema = schema.replace("fixed=", &format!("{constraint}="));
                for xml in ["<v/>", "<v xmlns:p='urn:other'/>"] {
                    compile_and_validate(&schema, xml, resolver).unwrap();
                }
            }
        }
    }
}

#[test]
fn unprefixed_qname_constraints_use_the_schema_default_namespace() {
    let schema = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:element xmlns='urn:right' name='v' type='xs:QName' fixed='a'/>\
        </xs:schema>";
    ok(schema, "<v/>");
    ok(schema, "<v xmlns:p='urn:right'>p:a</v>");
    bad(schema, "<v>a</v>");
    bad(schema, "<v xmlns:p='urn:other'>p:a</v>");
}

#[test]
fn referenced_attribute_constraints_keep_the_literal_owners_bindings() {
    let schema = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:right'>\
        <xs:attribute name='a' type='xs:QName' fixed='p:a'/>\
        <xs:element name='v'><xs:complexType>\
        <xs:attribute xmlns:p='urn:other' ref='a'/>\
        </xs:complexType></xs:element></xs:schema>";
    ok(schema, "<v xmlns:q='urn:right' a='q:a'/>");
    bad(schema, "<v xmlns:p='urn:other' a='p:a'/>");
}

#[test]
fn empty_simple_content_uses_default_and_fixed_values_consistently() {
    for complex in [false, true] {
        for constraint in ["default", "fixed"] {
            let ty = if complex {
                r#"<xs:complexType name="T"><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType>"#
            } else {
                r#"<xs:simpleType name="T"><xs:restriction base="xs:int"/></xs:simpleType>"#
            };
            let schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{ty}<xs:element name="v" type="T" {constraint}="1"/></xs:schema>"#
            );
            for xml in ["<v/>", "<v></v>", "<v><!--empty--></v>", "<v>01</v>"] {
                ok(&schema, xml);
            }
            for xml in ["<v> </v>", "<v>not-an-int</v>"] {
                bad(&schema, xml);
            }
            assert_eq!(
                compile_and_validate(&schema, "<v>2</v>", |_| None).is_ok(),
                constraint == "default",
                "{constraint}, complex={complex}"
            );
        }
    }
}

#[test]
fn complex_simple_content_defaults_participate_in_idref_validation() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Reference"><xs:simpleContent><xs:extension base="xs:IDREF"/></xs:simpleContent></xs:complexType>
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="v" type="Reference" default="target"/>
      </xs:sequence><xs:attribute name="id" type="xs:ID"/></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<r id='target'><v/></r>");
    bad(schema, "<r id='other'><v/></r>");
}

#[test]
fn fixed_list_and_union_values_use_the_same_typed_equality_on_every_path() {
    for (definition, fixed, cases) in [
        (
            r#"<xs:list itemType="xs:int"/>"#,
            "1 2",
            vec![
                ("01 +2", true),
                ("1 3", false),
                ("1", false),
                ("1 2 3", false),
            ],
        ),
        (
            r#"<xs:union memberTypes="xs:int xs:boolean"/>"#,
            "1",
            vec![("01", true), ("+1", true), ("true", false), ("2", false)],
        ),
        (
            r#"<xs:union memberTypes="xs:boolean xs:int"/>"#,
            "1",
            vec![("true", true), ("01", false), ("+1", false), ("2", false)],
        ),
    ] {
        for path in ["element", "attribute", "complex"] {
            let declaration = match path {
                "attribute" => format!(
                    r#"<xs:element name="v"><xs:complexType><xs:attribute name="a" type="T" fixed="{fixed}"/></xs:complexType></xs:element>"#
                ),
                "complex" => format!(
                    r#"<xs:complexType name="C"><xs:simpleContent><xs:extension base="T"/></xs:simpleContent></xs:complexType><xs:element name="v" type="C" fixed="{fixed}"/>"#
                ),
                _ => format!(r#"<xs:element name="v" type="T" fixed="{fixed}"/>"#),
            };
            let schema = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T">{definition}</xs:simpleType>{declaration}</xs:schema>"#
            );
            for &(value, valid) in &cases {
                let xml = if path == "attribute" {
                    format!(r#"<v a="{value}"/>"#)
                } else {
                    format!("<v>{value}</v>")
                };
                assert_eq!(
                    compile_and_validate(&schema, &xml, |_| None).is_ok(),
                    valid,
                    "{path}, {definition}, {value}"
                );
            }
        }
    }
}

#[test]
fn wrong_root_element_is_reported() {
    let e = order_errors(r#"<invoice/>"#);
    assert!(
        e.iter()
            .any(|m| m.contains("top-level element declaration")),
        "{e:?}"
    );
}

const REFS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:attribute name="lang" type="xs:string"/>
  <xs:element name="title" type="xs:string"/>
  <xs:element name="book">
    <xs:complexType>
      <xs:sequence>
        <xs:element ref="title"/>
        <xs:element name="pages" type="xs:int"/>
      </xs:sequence>
      <xs:attribute ref="lang"/>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn element_and_attribute_refs() {
    ok(
        REFS,
        r#"<book lang="en"><title>T</title><pages>3</pages></book>"#,
    );
    bad(
        REFS,
        r#"<book><title>T</title><pages>notint</pages></book>"#,
    );
    bad(REFS, r#"<book><pages>3</pages></book>"#); // missing referenced title
}

const NILLABLE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                          xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="opt" type="xs:int" nillable="true"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn nillable_element() {
    ok(
        NILLABLE,
        r#"<v><opt xsi:nil="true" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"/></v>"#,
    );
    ok(NILLABLE, "<v><opt>5</opt></v>");
    bad(NILLABLE, "<v><opt>notint</opt></v>");
}

/// A schema in `urn:t` whose `root` has one local element declaration and one local attribute
/// declaration, with the two form defaults supplied by the caller.
fn form_default_schema(element_form: &str, attribute_form: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t"
             elementFormDefault="{element_form}" attributeFormDefault="{attribute_form}">
          <xs:element name="root"><xs:complexType>
            <xs:sequence><xs:element name="child" type="xs:string"/></xs:sequence>
            <xs:attribute name="a" type="xs:string"/>
          </xs:complexType></xs:element>
        </xs:schema>"#
    )
}

#[test]
fn element_and_attribute_form_defaults_control_local_qualification() {
    // `elementFormDefault` and `attributeFormDefault` decide whether *local* declarations name
    // namespace-qualified items in the instance. The two switches are independent, and the rule is
    // easy to regress into "the target namespace applies to everything under the root", so all
    // four combinations are checked against all three instance shapes here rather than being left
    // to fall out of other tests.
    //
    // Note the asymmetry that makes this worth isolating: an unqualified *element* is in no
    // namespace and so needs `xmlns=""` to escape the inherited default namespace, whereas an
    // unqualified *attribute* is simply unprefixed, since attributes never take the default
    // namespace.
    const QUALIFIED_CHILD_PLAIN_ATTR: &str =
        r#"<t:root xmlns:t="urn:t" a="x"><t:child>v</t:child></t:root>"#;
    const PLAIN_CHILD_PLAIN_ATTR: &str =
        r#"<t:root xmlns:t="urn:t" a="x"><child xmlns="">v</child></t:root>"#;
    const PLAIN_CHILD_QUALIFIED_ATTR: &str =
        r#"<t:root xmlns:t="urn:t" t:a="x"><child xmlns="">v</child></t:root>"#;

    // Exactly one instance shape is valid for each combination, and it is a different one each
    // time -- so the four schemas are genuinely distinguished rather than merely all accepting the
    // same document.
    let cases = [
        ("qualified", "unqualified", QUALIFIED_CHILD_PLAIN_ATTR),
        ("unqualified", "unqualified", PLAIN_CHILD_PLAIN_ATTR),
        ("unqualified", "qualified", PLAIN_CHILD_QUALIFIED_ATTR),
    ];
    for (element_form, attribute_form, valid) in cases {
        let schema = form_default_schema(element_form, attribute_form);
        ok(&schema, valid);
        for instance in [
            QUALIFIED_CHILD_PLAIN_ATTR,
            PLAIN_CHILD_PLAIN_ATTR,
            PLAIN_CHILD_QUALIFIED_ATTR,
        ] {
            if instance != valid {
                bad(&schema, instance);
            }
        }
    }

    // The fourth combination, both `qualified`, needs an instance qualifying both -- which none of
    // the three above do, so it rejects all of them.
    let both = form_default_schema("qualified", "qualified");
    ok(
        &both,
        r#"<t:root xmlns:t="urn:t" t:a="x"><t:child>v</t:child></t:root>"#,
    );
    for instance in [
        QUALIFIED_CHILD_PLAIN_ATTR,
        PLAIN_CHILD_PLAIN_ATTR,
        PLAIN_CHILD_QUALIFIED_ATTR,
    ] {
        bad(&both, instance);
    }

    // A local declaration may also override the default per declaration with `form=`.
    let overridden = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:t"
         elementFormDefault="unqualified" attributeFormDefault="unqualified">
      <xs:element name="root"><xs:complexType>
        <xs:sequence><xs:element name="child" type="xs:string" form="qualified"/></xs:sequence>
        <xs:attribute name="a" type="xs:string" form="qualified"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        overridden,
        r#"<t:root xmlns:t="urn:t" t:a="x"><t:child>v</t:child></t:root>"#,
    );
    bad(overridden, PLAIN_CHILD_PLAIN_ATTR);
}

#[test]
fn untyped_element_has_the_ur_type_any_type() {
    // An element declaration with no type/simpleType/complexType has the ur-type xs:anyType,
    // which permits any children, attributes, and text (XSD Element Declaration {type definition}
    // default; XSTS suntest/xsd002).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root">
            <xs:complexType><xs:choice maxOccurs="unbounded">
                <xs:element name="foo"/>
            </xs:choice></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    // The untyped `foo` accepts arbitrary child elements, attributes, and mixed text.
    ok(
        schema,
        r#"<root><foo a="x">text <child><deep/></child> more</foo></root>"#,
    );
    ok(schema, r#"<root><foo/></root>"#);
}

#[test]
fn expanded_element_and_attribute_names_are_matched() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified" attributeFormDefault="qualified">
      <xs:element name="root"><xs:complexType>
        <xs:sequence><xs:element name="child" type="xs:string"/></xs:sequence>
        <xs:attribute name="code" type="xs:int" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        r#"<root xmlns="urn:a" xmlns:a="urn:a" a:code="1"><child>x</child></root>"#,
    );
    bad(
        schema,
        r#"<root xmlns="urn:b" xmlns:a="urn:a" a:code="1"><child>x</child></root>"#,
    );
    bad(
        schema,
        r#"<root xmlns="urn:a" xmlns:a="urn:a" a:code="1"><child xmlns="">x</child></root>"#,
    );
    bad(
        schema,
        r#"<root xmlns="urn:a" code="1"><child>x</child></root>"#,
    );
}

#[test]
fn xsi_nil_requires_nillable_and_accepts_boolean_one() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="a" type="xs:int" nillable="true"/>
        <xs:element name="b" type="xs:int"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(
        schema,
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><a xsi:nil="1"/><b>1</b></root>"#,
    );
    bad(
        schema,
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><a>1</a><b xsi:nil="true"/></root>"#,
    );
}

#[test]
fn fixed_float_value_compares_numerically() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n" type="xs:double" fixed="1.0"/>
    </xs:schema>"#;
    ok(schema, "<n>1.000</n>");
    ok(schema, "<n>1.0E0</n>");
    bad(schema, "<n>2.0</n>");
}

#[test]
fn fixed_values_use_typed_value_equality_and_simple_content() {
    let simple = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n" type="xs:int" fixed="+1"/>
    </xs:schema>"#;
    ok(simple, "<n>1</n>");
    let simple_content = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n" fixed="+1"><xs:complexType><xs:simpleContent><xs:extension base="xs:int"/></xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(simple_content, "<n>1</n>");
    bad(simple_content, "<n>2</n>");
}

#[test]
fn double_fixed_value_matches_non_finite_by_value() {
    // A fixed xs:double value is compared by value space, so "+INF" and "INF" (both positive
    // infinity) are equal — XSD 1.1 admits the leading '+' lexically but it canonicalizes away
    // (XSTS Simple/simple001, simple002).
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e"><xs:complexType>
        <xs:attribute name="d" type="xs:double" fixed="+INF"/>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    ok(schema, r#"<e d="INF"/>"#);
    ok(schema, r#"<e d="+INF"/>"#);
    bad(schema, r#"<e d="-INF"/>"#);
    bad(schema, r#"<e d="1.0"/>"#);
}

#[test]
fn element_declarations_consistent_type_table() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    let types = r#"<xs:complexType name="zz"><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="type" type="xs:integer"/></xs:extension></xs:simpleContent></xs:complexType>
      <xs:complexType name="zi"><xs:simpleContent><xs:restriction base="zz"/></xs:simpleContent></xs:complexType>
      <xs:complexType name="zd"><xs:simpleContent><xs:restriction base="zz"/></xs:simpleContent></xs:complexType>"#;
    // Two same-named elements in one content model with different {type table}s (different-length
    // alternative lists) are inconsistent (XSD 1.1 cos-element-consistent; XSTS CTA/cta9009err).
    assert!(c11(&format!(r#"{types}<xs:complexType name="zing"><xs:sequence>
        <xs:element name="a" type="zz"><xs:alternative test="@type='1'" type="zi"/></xs:element>
        <xs:element name="a" type="zz"><xs:alternative test="@type='1'" type="zi"/><xs:alternative test="@type='2'" type="zd"/></xs:element>
      </xs:sequence></xs:complexType>
      <xs:element name="root" type="zing"/>"#)).is_err());
    // Identical type tables are consistent.
    assert!(
        c11(&format!(
            r#"{types}<xs:complexType name="zing"><xs:sequence>
        <xs:element name="a" type="zz"><xs:alternative test="@type='1'" type="zi"/></xs:element>
        <xs:element name="a" type="zz"><xs:alternative test="@type='1'" type="zi"/></xs:element>
      </xs:sequence></xs:complexType>
      <xs:element name="root" type="zing"/>"#
        ))
        .is_ok()
    );
}

#[test]
fn local_target_namespace_requires_non_anytype_restriction() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // A local declaration's foreign targetNamespace is invalid when the enclosing restriction's base
    // is xs:anyType — the renamed local has no corresponding component in the base (XSD 1.1 §3.3.3;
    // XSTS constraintsOnAttribute/s3_2_3si05, s3_2_3si08).
    assert!(c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="ct"><xs:complexContent><xs:restriction base="xs:anyType">
        <xs:attribute name="x" type="xs:string" targetNamespace="b"/>
      </xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#).is_err());
    assert!(c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="ct"><xs:complexContent><xs:restriction base="xs:anyType">
        <xs:sequence><xs:element name="e" type="xs:int" targetNamespace="b"/></xs:sequence>
      </xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#).is_err());
    // A local targetNamespace equal to the schema's target namespace is a harmless no-op.
    assert!(c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="a" xmlns:a="a">
      <xs:complexType name="ct">
        <xs:attribute name="x" type="xs:string" targetNamespace="a"/>
      </xs:complexType>
    </xs:schema>"#).is_ok());
}

#[test]
fn local_form_and_target_namespace_are_mutually_exclusive() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // targetNamespace explicitly sets a local declaration's namespace, so a co-occurring form is
    // redundant and disallowed (XSD 1.1 §3.2.3; XSTS constraintsOnAttribute/s3_2_3si03).
    assert!(c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="b" xmlns:b="b">
      <xs:complexType name="base"><xs:attribute name="x" type="xs:string"/></xs:complexType>
      <xs:complexType name="ct"><xs:complexContent><xs:restriction base="base">
        <xs:attribute name="x" form="qualified" type="xs:string" targetNamespace="b"/>
      </xs:restriction></xs:complexContent></xs:complexType>
    </xs:schema>"#).is_err());
    // targetNamespace alone (equal to the schema's) is fine.
    assert!(c11(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="b" xmlns:b="b">
      <xs:complexType name="ct"><xs:attribute name="x" type="xs:string" targetNamespace="b"/></xs:complexType>
    </xs:schema>"#).is_ok());
}

#[test]
fn edc_strict_wildcard_matches_global_with_inconsistent_type_table() {
    // EDC: a strict/lax wildcard that matches a same-named global element whose {type table} differs
    // from a local element particle is a violation; a skip wildcard does not assess so it is fine
    // (XSTS Wild/wild078,079 invalid vs wild080 valid).
    let schema = |proc: &str| {
        format!(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root" type="zing"/>
          <xs:complexType name="zing"><xs:sequence>
            <xs:element name="a"/>
            <xs:any namespace="##local" processContents="{proc}"/>
          </xs:sequence></xs:complexType>
          <xs:element name="a"><xs:alternative type="xs:integer"/></xs:element>
        </xs:schema>"###
        )
    };
    let c11 = |s: &str| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    assert!(c11(&schema("strict")).is_err());
    assert!(c11(&schema("lax")).is_err());
    assert!(c11(&schema("skip")).is_ok());
}

#[test]
fn local_element_explicit_target_namespace_restricts_wildcard() {
    // XSD 1.1: a local element may carry an explicit targetNamespace, so it lives in that namespace
    // regardless of form and can restrict a base wildcard scoped to it (XSTS saxonData/TargetNS/
    // target001).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:complexType name="B" abstract="true"><xs:sequence>
        <xs:any namespace="http://ex.com/" processContents="lax"/>
      </xs:sequence></xs:complexType>
      <xs:complexType name="R"><xs:complexContent><xs:restriction base="B"><xs:sequence>
        <xs:element name="child" targetNamespace="http://ex.com/" type="xs:integer"/>
      </xs:sequence></xs:restriction></xs:complexContent></xs:complexType>
      <xs:element name="parent" type="R"/>
    </xs:schema>"###;
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "child in http://ex.com/ is a valid restriction of the same-namespace wildcard"
    );
    // The instance's child must be in that explicit namespace; parent is in no namespace.
    let inst = r#"<parent><child xmlns="http://ex.com/">5</child></parent>"#;
    assert!(compile_and_validate_configured(schema, inst, |_| None, &v11).is_ok());
}

#[test]
fn value_constraint_validated_against_inline_union_and_facets() {
    // A default/fixed value constraint must be valid against the element's full type, including an
    // inline union and its members' facets (XSD e-props-correct; XSTS SimpleType_w3c/stZ070).
    let schema = |fixed: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="pid" fixed="{fixed}">
            <xs:simpleType><xs:union>
              <xs:simpleType><xs:restriction base="xs:positiveInteger">
                <xs:minInclusive value="8"/><xs:maxInclusive value="72"/>
              </xs:restriction></xs:simpleType>
              <xs:simpleType><xs:restriction base="xs:NMTOKEN">
                <xs:enumeration value="small"/>
              </xs:restriction></xs:simpleType>
            </xs:union></xs:simpleType>
          </xs:element>
        </xs:schema>"#
        )
    };
    // "1" is a positiveInteger but below the [8..72] range and not the "small" token -> invalid.
    assert!(crate::support::compile_str(schema("1"), |_| None).is_err());
    // In-range integer and the enum token are both valid.
    assert!(crate::support::compile_str(schema("40"), |_| None).is_ok());
    assert!(crate::support::compile_str(schema("small"), |_| None).is_ok());
}

#[test]
fn nilled_element_must_be_empty_even_of_whitespace() {
    // A nilled element (xsi:nil="true") must have no character information items — even whitespace
    // is disallowed (cvc-elt.3.2.1; XSTS All/all004.n02).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e" nillable="true" type="xs:int"/>
    </xs:schema>"#;
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    ok(schema, &format!(r#"<e {xsi} xsi:nil="true"/>"#));
    ok(schema, &format!(r#"<e {xsi} xsi:nil="true"></e>"#));
    // Whitespace content is not allowed on a nilled element.
    bad(schema, &format!("<e {xsi} xsi:nil=\"true\">   </e>"));
    bad(schema, &format!(r#"<e {xsi} xsi:nil="true">5</e>"#));
}

#[test]
fn edc_flags_substitution_member_conflicting_with_local_element() {
    // Element Declarations Consistent: a substitution-group member of a ref'd head is an effective
    // particle and must be type-consistent with a same-named local element in the same content
    // model (XSTS saxonData/Subsgroup/subsgroup901).
    let bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="n" type="xs:date"/>
        <xs:element ref="head" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="head" abstract="true"/>
      <xs:element name="n" substitutionGroup="head" type="xs:string"/>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad, |_| None).is_err());
    // Consistent types (both xs:date) are fine.
    let ok = bad.replace(
        r#"name="n" substitutionGroup="head" type="xs:string""#,
        r#"name="n" substitutionGroup="head" type="xs:date""#,
    );
    assert!(crate::support::compile_str(&ok, |_| None).is_ok());
}

#[test]
fn abstract_substitution_member_participates_in_edc_only_in_xsd_1_1() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // An abstract substitution-group member (typeless, so it inherits its head's type) is part of
    // the substitution group for Element Declarations Consistent in XSD 1.1: it conflicts with a
    // same-named local element of a different type. In XSD 1.0 it is excluded (cannot appear in an
    // instance), so the content model is legal (XSTS substitution-groups/sg-abstract-edc, bug 4337).
    let schema = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
        xmlns:t="u" targetNamespace="u" elementFormDefault="qualified">
      <xsd:element name="e" type="xsd:string"/>
      <xsd:element name="e1" substitutionGroup="t:e" abstract="true"/>
      <xsd:element name="test" type="t:T"/>
      <xsd:complexType name="T"><xsd:sequence>
        <xsd:element ref="t:e"/>
        <xsd:element name="e1" type="xsd:integer"/>
      </xsd:sequence></xsd:complexType>
    </xsd:schema>"#;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_err(),
        "EDC violation in 1.1"
    );
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v10).is_ok(),
        "legal in 1.0"
    );
}

/// Element Declarations Consistent across a complexContent extension: a same-named element added by
/// an extension must agree in type with one inherited from the base (XSTS Complex/complex017).
#[test]
fn element_declarations_consistent_across_extension() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Base declares `child1` as integer; the extension re-declares `child1` as date → the effective
    // content model has `child1` with two different types → schema-invalid.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:complexType name="Base"><xs:sequence><xs:element name="child1" type="xs:integer"/></xs:sequence></xs:complexType>
            <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Base">
              <xs:sequence><xs:element name="child1" type="xs:date"/></xs:sequence>
            </xs:extension></xs:complexContent></xs:complexType>
        </xs:schema>"#
    ), |_| None)
    .is_err());
    // Same shape but the extension adds a differently-named element → valid.
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}>
            <xs:complexType name="Base"><xs:sequence><xs:element name="child1" type="xs:integer"/></xs:sequence></xs:complexType>
            <xs:complexType name="Ext"><xs:complexContent><xs:extension base="Base">
              <xs:sequence><xs:element name="child2" type="xs:date"/></xs:sequence>
            </xs:extension></xs:complexContent></xs:complexType>
        </xs:schema>"#
    ), |_| None)
    .is_ok());
}

/// A `targetNamespace` on a local element/attribute (XSD 1.1) is valid when it equals the schema's
/// target namespace or appears within a restriction, but a *differing* namespace outside a
/// restriction is invalid (XSTS constraintsOnAttribute/s3_2_3v01, s3_2_3si01).
#[test]
fn local_target_namespace_must_match_schema_or_be_in_a_restriction() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Same namespace as the schema → valid (a no-op).
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns} targetNamespace="urn:a">
             <xs:complexType name="t">
               <xs:attribute name="a" type="xs:integer" targetNamespace="urn:a"/>
             </xs:complexType>
           </xs:schema>"#
            ),
            |_| None
        )
        .is_ok()
    );
    // A different namespace on a local declaration outside any restriction → invalid.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns} targetNamespace="urn:a">
             <xs:complexType name="t">
               <xs:attribute name="a" type="xs:integer" targetNamespace="urn:b"/>
             </xs:complexType>
           </xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
    // A local element with a differing targetNamespace also invalid outside a restriction.
    assert!(
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns} targetNamespace="urn:a">
             <xs:complexType name="t"><xs:sequence>
               <xs:element name="e" type="xs:integer" targetNamespace="urn:b"/>
             </xs:sequence></xs:complexType>
           </xs:schema>"#
            ),
            |_| None
        )
        .is_err()
    );
}

/// A `default`/`fixed` value constraint must be lexically valid for its user-defined simple type's
/// underlying primitive (XSTS ElemDecl/valueConstraint00601).
#[test]
fn value_constraint_against_user_simple_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let ty = r#"<xs:simpleType name="Flt"><xs:restriction base="xs:float"><xs:pattern value="...E.."/></xs:restriction></xs:simpleType>"#;
    // "1.0F-2" is not a lexically valid float.
    assert!(
        c(&format!(
            r#"{ty}<xs:element name="e" type="Flt" fixed="1.0F-2"/>"#
        ))
        .is_err()
    );
    // A lexically valid float is accepted at this (primitive-lexical) level.
    assert!(
        c(&format!(
            r#"{ty}<xs:element name="e" type="Flt" fixed="1.0E-2"/>"#
        ))
        .is_ok()
    );
    // The same check applies to attribute value constraints.
    assert!(
        c(&format!(
            r#"{ty}<xs:attribute name="a" type="Flt" fixed="1.0F-2"/>"#
        ))
        .is_err()
    );
}

/// An element's default/fixed value is validated against an inline simpleContent complex type's
/// primitive (XSTS Element_w3c/elemZ012).
#[test]
fn value_constraint_against_inline_simple_content() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A non-decimal default on an inline decimal simpleContent element is invalid.
    assert!(c(r#"<xs:element name="e" default="NOTNUM"><xs:complexType><xs:simpleContent><xs:extension base="xs:decimal"><xs:attribute name="a" type="xs:string"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>"#).is_err());
    // A valid decimal default is accepted.
    assert!(c(r#"<xs:element name="e" default="2.0"><xs:complexType><xs:simpleContent><xs:extension base="xs:decimal"><xs:attribute name="a" type="xs:string"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>"#).is_ok());
}

/// A default/fixed value constraint must satisfy the pattern facets of its user simple type (XSTS
/// ElemDecl/valueConstraint00401).
#[test]
fn value_constraint_against_pattern_facet() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let ty = r#"<xs:simpleType name="answer"><xs:restriction base="xs:boolean"><xs:pattern value="true"/></xs:restriction></xs:simpleType>"#;
    // "false" is a valid boolean but does not match the pattern "true".
    assert!(
        c(&format!(
            r#"{ty}<xs:element name="e" type="answer" default="false"/>"#
        ))
        .is_err()
    );
    // "true" matches the pattern.
    assert!(
        c(&format!(
            r#"{ty}<xs:element name="e" type="answer" default="true"/>"#
        ))
        .is_ok()
    );
}

/// An empty simple-typed element with a `default` value takes that (schema-validated) value, so it
/// is valid even when the empty string is not a legal value of the type (XSTS
/// ElemDecl/valueConstraint00101, valueConstraint00501).
#[test]
fn empty_element_with_default_takes_the_default_value() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"root\" type=\"xs:decimal\" default=\"12\"/></xs:schema>";
    // Empty element -> default "12" (a valid decimal) applies.
    assert!(crate::support::compile_and_validate(schema, "<root/>", |_| None).is_ok());
    // A present, valid value is accepted.
    assert!(crate::support::compile_and_validate(schema, "<root>3.5</root>", |_| None).is_ok());
    // A present, invalid value is still rejected (the default does not apply).
    assert!(
        crate::support::compile_and_validate(schema, "<root>abc</root>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// A `default`/`fixed` value constraint must be a valid instance of its (named) type; a value that
/// violates an enumeration facet is a schema error (XSD a-props-correct / e-props-correct; XSTS
/// `idIDREF/s3_3_4si*`).
#[test]
fn value_constraint_must_satisfy_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let enum_ty = r#"<xs:simpleType name="E"><xs:restriction base="xs:string"><xs:enumeration value="asd"/></xs:restriction></xs:simpleType>"#;
    // A default outside the enumeration is invalid.
    assert!(c(&format!(r#"{enum_ty}<xs:element name="r"><xs:complexType><xs:attribute name="a" type="E" default="zxc"/></xs:complexType></xs:element>"#)).is_err());
    // A fixed outside the enumeration is invalid.
    assert!(c(&format!(r#"{enum_ty}<xs:element name="r"><xs:complexType><xs:attribute name="a" type="E" fixed="zxc"/></xs:complexType></xs:element>"#)).is_err());
    // An in-enumeration value constraint is valid.
    assert!(c(&format!(r#"{enum_ty}<xs:element name="r"><xs:complexType><xs:attribute name="a" type="E" default="asd"/></xs:complexType></xs:element>"#)).is_ok());
    // A value constraint on xs:anyType is always valid (must not be rejected).
    assert!(c(r#"<xs:element name="E" type="xs:anyType" default="alpha"/>"#).is_ok());
}

/// A `fixed` value constraint on an element of mixed complex type requires no element children and
/// character content equal to the fixed value; an empty element takes the value (XSD cvc-elt.5.2.2;
/// XSTS ComplexType_w3c/ctZ013a-e).
#[test]
fn fixed_on_mixed_complex_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="ns" targetNamespace="ns" xmlns:t="ns""#;
    let schema = format!(
        r#"<xs:schema {ns}><xs:complexType name="CT" mixed="true"><xs:sequence><xs:element name="a" minOccurs="0" type="xs:byte"/></xs:sequence></xs:complexType><xs:element name="e" type="t:CT" fixed="abc"/></xs:schema>"#
    );
    let inst = |body: &str| format!(r#"<e xmlns="ns">{body}</e>"#);
    let empty = crate::support::compile_and_validate(&schema, r#"<e xmlns="ns"/>"#, |_| None);
    assert!(empty.is_ok(), "{empty:?}"); // empty takes fixed
    assert!(crate::support::compile_and_validate(&schema, &inst("abc"), |_| None).is_ok()); // text == fixed
    assert!(
        crate::support::compile_and_validate(&schema, &inst("def"), |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    ); // text != fixed
    assert!(
        crate::support::compile_and_validate(&schema, &inst(r#"abc<a xmlns="">1</a>"#), |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    ); // has child
    assert!(
        crate::support::compile_and_validate(&schema, &inst(r#"<a xmlns="">1</a>abc"#), |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    ); // has child
}

/// The presence of an `xsi:nil` attribute (any value) on a non-nillable element is invalid, not
/// only `xsi:nil="true"` (XSD cvc-elt.3.1; XSTS ElemDecl/nillable00201m2).
#[test]
fn xsi_nil_on_non_nillable_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="n" targetNamespace="n""#;
    let schema =
        format!(r#"<xs:schema {ns}><xs:element name="root" nillable="false"/></xs:schema>"#);
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    // xsi:nil="false" on a non-nillable element is still invalid (presence, not value).
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<root xmlns="n" {xsi} xsi:nil="false"/>"#),
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<root xmlns="n" {xsi} xsi:nil="true"/>"#),
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // No xsi:nil at all is fine.
    assert!(
        crate::support::compile_and_validate(&schema, r#"<root xmlns="n"/>"#, |_| None).is_ok()
    );
}

/// A nilled element must still have valid attributes; a simple-typed (here via xsi:type) nilled
/// element with a foreign user attribute is invalid (XSD cvc-elt.3.2; XSTS ElemDecl/typeDef01201).
#[test]
fn nilled_element_attributes_are_validated() {
    let ns =
        r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns="n" targetNamespace="n" xmlns:t="n""#;
    let schema = format!(
        r#"<xs:schema {ns}><xs:element name="root" nillable="true"/><xs:attribute name="attr" type="xs:string"/></xs:schema>"#
    );
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // Nilled, xsi:type=string, plus a foreign attribute -> invalid (simple type allows no attrs).
    assert!(crate::support::compile_and_validate(&schema, &format!(r#"<root xmlns="n" xmlns:t="n" {xsi} xsi:nil="true" xsi:type="xs:string" t:attr="x"/>"#), |_| None).is_err_and(crate::support::is_invalid_instance));
    // Nilled with only xsi:* attributes is fine.
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<root xmlns="n" {xsi} xsi:nil="true" xsi:type="xs:string"/>"#),
            |_| None
        )
        .is_ok()
    );
}

/// A nilled element must not have a fixed value constraint (XSD cvc-elt.3.2.2; XSTS
/// Additional_w3c/addB065).
#[test]
fn nilled_element_with_fixed_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let schema = format!(
        r#"<xs:schema {ns}><xs:element name="root"><xs:complexType><xs:sequence><xs:element name="i" type="xs:string" nillable="true" fixed="abc"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#
    );
    let xsi = r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    // Nilling an element that has a fixed value is invalid.
    assert!(
        crate::support::compile_and_validate(
            &schema,
            &format!(r#"<root><i {xsi} xsi:nil="true"/></root>"#),
            |_| None
        )
        .is_err_and(crate::support::is_invalid_instance)
    );
    // Supplying the fixed value (not nil) is fine.
    assert!(
        crate::support::compile_and_validate(&schema, "<root><i>abc</i></root>", |_| None).is_ok()
    );
}

#[test]
fn whitespace_content_does_not_take_an_element_default_or_fixed_value() {
    for constraint in [r#"default="1""#, r#"fixed="1""#] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="value" type="xs:int" {constraint}/>
            </xs:schema>"#
        );
        assert!(
            compile_and_validate(&xsd, "<value> </value>", |_| None)
                .is_err_and(crate::support::is_invalid_instance),
            "{constraint}"
        );
        assert!(
            compile_and_validate(&xsd, "<value/>", |_| None).is_ok(),
            "{constraint}"
        );
    }
}

#[test]
fn qname_defaults_are_validated_with_the_element_namespace_context() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">
      <xs:element name="value" type="xs:QName" default="p:item"/>
    </xs:schema>"#;
    assert!(compile_and_validate(xsd, r#"<value xmlns:p="urn:p"/>"#, |_| None).is_ok());
}

#[test]
fn false_xsi_nil_is_not_treated_as_invalid_or_true() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="value" type="xs:int" nillable="true"/>
    </xs:schema>"#;
    assert!(
        compile_and_validate(
            xsd,
            r#"<value ordinary="x" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="false">1</value>"#,
         |_| None)
        .is_err_and(crate::support::is_invalid_instance),
        "the ordinary attribute is still undeclared"
    );
    assert!(
        compile_and_validate(
            xsd,
            r#"<value xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="false">1</value>"#,
         |_| None)
        .is_ok()
    );

    let non_nillable = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="value"><xs:complexType>
        <xs:attribute name="ordinary"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let errors = messages(
        non_nillable,
        r#"<value ordinary="x" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("xsi:nil is not allowed on a non-nillable element")),
        "{errors:?}"
    );
}

#[test]
fn xsi_nil_and_abstract_type_errors_keep_specific_diagnostics() {
    let fixed = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="value" type="xs:int" nillable="true" fixed="1"/>
    </xs:schema>"#;
    let errors = messages(
        fixed,
        r#"<value xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("a nilled element must not have a fixed value constraint"))
    );

    let abstract_type = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Abstract" abstract="true"><xs:sequence/></xs:complexType>
      <xs:element name="value" type="Abstract"/>
    </xs:schema>"#;
    let errors = messages(abstract_type, "<value/>");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("element has an abstract type but no xsi:type was supplied"))
    );
}

const NIL_CHECK_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:complexType name="Base"><xs:sequence/></xs:complexType>
  <xs:complexType name="Derived"><xs:complexContent><xs:extension base="Base"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
  <xs:complexType name="Unrelated"><xs:sequence/></xs:complexType>
  <xs:complexType name="Abstract" abstract="true"><xs:sequence/></xs:complexType>
  <xs:complexType name="AbstractDerived" abstract="true"><xs:complexContent><xs:extension base="Base"><xs:sequence/></xs:extension></xs:complexContent></xs:complexType>
  <xs:element name="v" type="Base" nillable="true"/>
  <xs:element name="av" type="Base" nillable="true" abstract="true"/>
</xs:schema>"#;

fn nilled(xsi_type: &str) -> String {
    format!(
        r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"{xsi_type}/>"#
    )
}

#[test]
fn nilled_element_checks_xsi_type() {
    // An `xsi:nil="true"` element still validates its `xsi:type`: an unrelated, abstract-derived,
    // or nonexistent type must still be rejected even though the element carries no content.
    for bad in [
        r#" xsi:type="Unrelated""#,
        r#" xsi:type="AbstractDerived""#,
        r#" xsi:type="NoSuchTypeAnywhere""#,
    ] {
        let xml = nilled(bad);
        let result = crate::support::compile_and_validate(NIL_CHECK_SCHEMA, &xml, |_| None);
        assert!(
            result.is_err(),
            "xsi:type{bad} must be rejected when nilled"
        );
    }
    // A legitimate derivation is still accepted, nilled or not.
    let xml = nilled(r#" xsi:type="Derived""#);
    let result = crate::support::compile_and_validate(NIL_CHECK_SCHEMA, &xml, |_| None);
    assert!(result.is_ok(), "{result:?}");
    let xml = nilled("");
    let result = crate::support::compile_and_validate(NIL_CHECK_SCHEMA, &xml, |_| None);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn nilled_abstract_element_is_rejected() {
    let xml = r#"<av xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#;
    let result = crate::support::compile_and_validate(NIL_CHECK_SCHEMA, xml, |_| None);
    assert!(result.is_err(), "an abstract element cannot appear nilled");
}

#[test]
fn nilled_element_with_abstract_type_and_no_xsi_type_is_rejected() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Abstract" abstract="true"><xs:sequence/></xs:complexType>
      <xs:element name="v" type="Abstract" nillable="true"/>
    </xs:schema>"#;
    let xml = r#"<v xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#;
    let result = crate::support::compile_and_validate(xsd, xml, |_| None);
    assert!(result.is_err(), "an abstract type needs an xsi:type");
}

#[test]
fn xsi_nil_is_whitespace_collapsed() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v" type="xs:string" nillable="true"/></xs:schema>"#;
    let xml = "<v xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\" true \"/>";
    let result = crate::support::compile_and_validate(xsd, xml, |_| None);
    assert!(result.is_ok(), "{result:?}");
    // ...and it really is nilled, so content is rejected.
    let xml = "<v xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\" true \">x</v>";
    assert!(
        crate::support::compile_and_validate(xsd, xml, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A non-boolean value is still an error.
    let xml = "<v xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:nil=\"yes\"/>";
    assert!(
        crate::support::compile_and_validate(xsd, xml, |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}
#[test]
fn recursive_group_elements_validate_every_recursive_level() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="list"><xs:complexType><xs:group ref="items"/></xs:complexType></xs:element>
      <xs:group name="items"><xs:sequence><xs:element ref="item" maxOccurs="unbounded"/></xs:sequence></xs:group>
      <xs:element name="item"><xs:complexType>
        <xs:group ref="items" minOccurs="0"/>
        <xs:attribute name="code" type="xs:int" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<list><item code="1"><item code="2"><item code="3"/></item></item></list>"#,
            true,
        ),
        (
            r#"<list><item code="1"><anything/><x a="b"/>text</item></list>"#,
            false,
        ),
        (
            r#"<list><item code="1"><item code="not-an-int"/></item></list>"#,
            false,
        ),
        (r#"<list><item code="1"><item/></item></list>"#, false),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn inline_extension_of_enclosing_type_is_resolved_without_losing_constraints() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="Node">
        <xs:sequence><xs:element name="child" minOccurs="0">
          <xs:complexType><xs:complexContent><xs:extension base="Node">
            <xs:attribute name="extra" type="xs:int" use="required"/>
          </xs:extension></xs:complexContent></xs:complexType>
        </xs:element></xs:sequence>
        <xs:attribute name="code" type="xs:int" use="required"/>
      </xs:complexType>
      <xs:element name="root" type="Node"/>
    </xs:schema>"#;
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<root code="1"><child code="2" extra="3"><child code="4" extra="5"/></child></root>"#,
            true,
        ),
        (
            r#"<root code="1"><child code="2" extra="3"><anything/></child></root>"#,
            false,
        ),
        (
            r#"<root code="1"><child code="2" extra="3"><child code="bad" extra="4"/></child></root>"#,
            false,
        ),
        (r#"<root code="1"><child code="2"/></root>"#, false),
    ] {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn xsd11_nilled_elements_handle_xs_error_and_assert_type_collection() {
    const XSI: &str = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance""#;
    let opts = SchemaOptions::default().with_version(SchemaVersion::Xsd11);

    // Declared xs:error on a nillable element is rejected even when nilled.
    let declared_err = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r" type="xs:error" nillable="true"/>
    </xs:schema>"#;
    let err = invalid_messages(
        compile_and_validate_configured(
            declared_err,
            &format!(r#"<r {XSI} xsi:nil="true"/>"#),
            |_| None,
            &opts,
        )
        .expect_err("xs:error element cannot validate even when nilled"),
    );
    assert!(
        err.iter().any(|m| m.contains("element type is xs:error")),
        "{err:?}"
    );

    // xsi:type="xs:error" on a nilled element of xs:anySimpleType is also rejected.
    let xsi_err = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r" type="xs:anySimpleType" nillable="true"/>
    </xs:schema>"#;
    let err = invalid_messages(
        compile_and_validate_configured(
            xsi_err,
            &format!(r#"<r {XSI} xsi:nil="true" xsi:type="xs:error"/>"#),
            |_| None,
            &opts,
        )
        .expect_err("xsi:type xs:error is invalid on a nilled element"),
    );
    assert!(
        err.iter().any(|m| m.contains("element type is xs:error")),
        "{err:?}"
    );

    // A nilled simple-type child inside an asserted complex type records its node type cleanly.
    let asserted = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="c" type="xs:int" nillable="true"/>
          </xs:sequence>
          <xs:assert test="count(c) = 1"/>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_and_validate_configured(
            asserted,
            &format!(r#"<r {XSI}><c xsi:nil="true"/></r>"#),
            |_| None,
            &opts,
        )
        .is_ok()
    );
}
