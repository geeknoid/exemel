//! Focused XSD cases for schema compilation, instance validation, and inference.
#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test oracles"
)]

use crate::support::{compile_str, compile_str_with_options, wrap_in_schema};
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::{Schema, SchemaOptions, SchemaVersion, ValidationError, ValidationErrorCategory};
use std::fmt::Write as _;

fn document(xml: &str) -> ReadOnlyDocument {
    ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()
}

#[track_caller]
fn verdict(schema: &Schema, xml: &str, valid: bool) {
    let report = schema.validate(&document(xml)).unwrap();
    assert_eq!(report.is_valid(), valid, "{xml}: {:?}", report.findings());
    if valid {
        assert_eq!(report.findings(), []);
    } else {
        assert_ne!(report.findings(), []);
        assert!(
            report
                .findings()
                .iter()
                .all(|finding| finding.path().is_some())
        );
    }
}

#[test]
fn dec10_late_attribute_uses_match_the_namespace_before_the_local_name() {
    let schema = compile_str(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:t='urn:t' targetNamespace='urn:t'><xs:attribute name='code' type='xs:string'/><xs:element name='r'><xs:complexType><xs:attribute name='code' type='xs:int'/><xs:attribute ref='t:code'/></xs:complexType></xs:element></xs:schema>",
        |_| None,
    ).unwrap();
    verdict(
        &schema,
        "<t:r xmlns:t='urn:t' t:code='word' code='42'/>",
        true,
    );
    verdict(
        &schema,
        "<t:r xmlns:t='urn:t' t:code='42' code='word'/>",
        false,
    );
}

#[test]
fn dec10_late_foreign_nil_attribute_does_not_remove_an_identity_field() {
    let schema = compile_str(wrap_in_schema(
        "<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' maxOccurs='unbounded'><xs:complexType><xs:simpleContent><xs:extension base='xs:int'><xs:attribute name='nil' type='xs:boolean'/></xs:extension></xs:simpleContent></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='.'/></xs:key></xs:element>",
    ), |_| None).unwrap();
    verdict(
        &schema,
        "<r><row nil='true'>1</row><row nil='true'>2</row></r>",
        true,
    );
    verdict(
        &schema,
        "<r><row nil='true'>1</row><row nil='true'>1</row></r>",
        false,
    );
}

#[test]
fn dec10_late_attribute_form_default_qualifies_local_uses() {
    let schema = compile_str(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:t' attributeFormDefault='qualified'><xs:element name='r'><xs:complexType><xs:attribute name='code' use='required' type='xs:int'/></xs:complexType></xs:element></xs:schema>",
        |_| None,
    ).unwrap();
    verdict(&schema, "<t:r xmlns:t='urn:t' t:code='1'/>", true);
    verdict(&schema, "<t:r xmlns:t='urn:t' code='1'/>", false);
}

#[test]
fn dec10_late_inline_qname_value_constraints_keep_the_schema_node_context() {
    let schema = compile_str(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:p'><xs:element name='r' default='p:a p:b'><xs:simpleType><xs:list itemType='xs:QName'/></xs:simpleType></xs:element></xs:schema>",
        |_| None,
    ).unwrap();
    verdict(&schema, "<r/>", true);
    verdict(&schema, "<r xmlns:q='urn:p'>q:a q:b</r>", true);
    verdict(&schema, "<r>unbound:a</r>", false);
}

#[test]
fn dec10_late_registered_override_replaces_the_original_type_in_its_own_document() {
    let base = wrap_in_schema(
        "<xs:simpleType name='T'><xs:restriction base='xs:string'/></xs:simpleType>",
    );
    let main = wrap_in_schema(
        "<xs:override schemaLocation='base'><xs:simpleType name='T'><xs:restriction base='xs:int'/></xs:simpleType></xs:override><xs:element name='r' type='T'/>",
    );
    let schema = compile_str_with_options(
        main,
        |location| (location == "base").then(|| base.clone()),
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    )
    .unwrap();
    verdict(&schema, "<r>42</r>", true);
    verdict(&schema, "<r>word</r>", false);
}

#[test]
fn dec10_late_cross_document_complex_type_cycle_keeps_each_prefix_scope() {
    let main = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:a='urn:a' xmlns:b='urn:b' targetNamespace='urn:a'><xs:import namespace='urn:b' schemaLocation='b'/><xs:complexType name='A'><xs:complexContent><xs:extension base='b:B'/></xs:complexContent></xs:complexType></xs:schema>";
    let other = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:a='urn:a' targetNamespace='urn:b'><xs:import namespace='urn:a'/><xs:complexType name='B'><xs:complexContent><xs:extension base='a:A'/></xs:complexContent></xs:complexType></xs:schema>";
    let error = compile_str(main, |location| {
        (location == "b").then(|| other.to_string())
    })
    .unwrap_err()
    .to_string();
    assert!(error.contains("type \"A\" derives from itself"), "{error}");
    assert!(error.contains("type \"B\" derives from itself"), "{error}");
}

#[test]
fn dec10_late_qname_union_members_do_not_record_ids_when_the_owner_binds_the_value() {
    let schema = compile_str(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:p' targetNamespace='urn:p' elementFormDefault='qualified'><xs:simpleType name='Q'><xs:restriction base='xs:QName'><xs:enumeration value='p:value'/></xs:restriction></xs:simpleType><xs:simpleType name='U'><xs:union memberTypes='p:Q xs:ID'/></xs:simpleType><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' type='p:U' maxOccurs='unbounded'/></xs:sequence></xs:complexType></xs:element></xs:schema>",
        |_| None,
    ).unwrap();
    verdict(
        &schema,
        "<r xmlns='urn:p'><row>value</row><row>value</row></r>",
        true,
    );
    verdict(
        &schema,
        "<r xmlns='urn:p'><row>other</row><row>other</row></r>",
        false,
    );
}

#[test]
fn dec10_late_list_enumeration_cache_keeps_assertion_selected_lexical_keys() {
    let schema = compile_str_with_options(
        wrap_in_schema("<xs:simpleType name='Never'><xs:restriction base='xs:int'><xs:assertion test='false()'/></xs:restriction></xs:simpleType><xs:simpleType name='Item'><xs:union memberTypes='Never xs:string'/></xs:simpleType><xs:simpleType name='List'><xs:list itemType='Item'/></xs:simpleType><xs:element name='r'><xs:simpleType><xs:restriction base='List'><xs:enumeration value='01'/></xs:restriction></xs:simpleType></xs:element>"),
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    ).unwrap();
    verdict(&schema, "<r>01</r>", true);
    verdict(&schema, "<r>1</r>", false);
}

#[test]
fn dec10_late_unterminated_regex_quantifier_is_not_a_valid_pattern() {
    let error = compile_str(wrap_in_schema(
        "<xs:element name='r'><xs:simpleType><xs:restriction base='xs:string'><xs:pattern value='a{1x'/></xs:restriction></xs:simpleType></xs:element>",
    ), |_| None).unwrap_err().to_string();
    assert!(
        error.contains("pattern") && error.contains("invalid"),
        "{error}"
    );
}

#[test]
fn dec10_late_missing_facet_value_does_not_hide_the_next_invalid_literal() {
    let error = compile_str(wrap_in_schema(
        "<xs:simpleType name='T'><xs:restriction base='xs:int'><xs:enumeration/><xs:enumeration value='bad'/></xs:restriction></xs:simpleType>",
    ), |_| None).unwrap_err().to_string();
    assert!(error.contains("facet value \"bad\""), "{error}");
}

#[test]
fn dec10_late_wildcard_namespace_exclusion_satisfies_a_base_not_qname() {
    let schema = compile_str_with_options(
        wrap_in_schema("<xs:complexType name='B'><xs:sequence><xs:any processContents='lax' notQName='p:a' xmlns:p='urn:p'/></xs:sequence></xs:complexType><xs:complexType name='D'><xs:complexContent><xs:restriction base='B'><xs:sequence><xs:any namespace='##local' processContents='lax'/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType><xs:element name='r' type='D'/>"),
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    ).unwrap();
    verdict(&schema, "<r><b/></r>", true);
    verdict(&schema, "<r><p:a xmlns:p='urn:p'/></r>", false);
}

#[test]
fn dec10_late_last_admitted_union_member_is_direct_even_when_restriction_is_blocked() {
    let mut body = String::new();
    for index in 0..=32 {
        let member = if index == 32 {
            "xs:int".into()
        } else {
            format!("U{}", index + 1)
        };
        write!(
            body,
            "<xs:simpleType name='U{index}'><xs:union memberTypes='{member}'/></xs:simpleType>"
        )
        .unwrap();
    }
    body.push_str("<xs:element name='r' type='U0' block='restriction'/>");
    let schema = compile_str(wrap_in_schema(&body), |_| None).unwrap();
    verdict(
        &schema,
        "<r xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xmlns:xs='http://www.w3.org/2001/XMLSchema' xsi:type='xs:int'>1</r>",
        true,
    );
}

#[test]
fn dec10_late_id_summary_combines_declared_and_wildcard_possibilities_without_extra_checks() {
    for (declared_id, wildcard, expected_id_finding) in [
        (false, true, true),
        (true, false, true),
        (false, false, false),
    ] {
        let mut attributes = String::new();
        if declared_id {
            attributes.push_str("<xs:attribute name='id' type='xs:ID'/>");
        }
        for index in 0..if declared_id { 7 } else { 8 } {
            write!(
                attributes,
                "<xs:attribute name='unused{index}' type='xs:string'/>"
            )
            .unwrap();
        }
        if wildcard {
            attributes.push_str("<xs:anyAttribute processContents='lax'/>");
        }
        let schema = compile_str_with_options(
            format!("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' targetNamespace='urn:t'><xs:attribute name='a' type='xs:ID'/><xs:attribute name='b' type='xs:ID'/><xs:element name='r'><xs:complexType>{attributes}</xs:complexType></xs:element></xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        ).unwrap();
        let attributes = if declared_id {
            "id='one' t:b='two'"
        } else {
            "t:a='one' t:b='two'"
        };
        let instance = document(&format!("<t:r xmlns:t='urn:t' {attributes}/>"));
        let report = schema.validate(&instance).unwrap();
        let id_findings = report
            .findings()
            .iter()
            .filter(|finding| {
                finding
                    .message()
                    .contains("more than one attribute of type xs:ID")
            })
            .count();
        assert_eq!(
            id_findings,
            usize::from(expected_id_finding),
            "declared_id={declared_id}, wildcard={wildcard}: {:?}",
            report.findings()
        );
    }
}

#[test]
fn dec10_late_empty_identity_fields_handle_undeclared_children_and_unassessed_ancestors() {
    for declared_parent in [true, false] {
        let content = if declared_parent {
            "<xs:element name='row'><xs:complexType><xs:sequence><xs:any processContents='lax' minOccurs='0' maxOccurs='unbounded'/></xs:sequence></xs:complexType></xs:element>"
        } else {
            "<xs:any processContents='lax' minOccurs='0' maxOccurs='unbounded'/>"
        };
        let schema = compile_str(wrap_in_schema(&format!(
            "<xs:element name='r'><xs:complexType><xs:sequence>{content}</xs:sequence></xs:complexType><xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='.//v'/></xs:key></xs:element>"
        )), |_| None).unwrap();
        let report = schema
            .validate(&document("<r><row><v/></row></r>"))
            .unwrap();
        assert!(report.findings().iter().any(|finding| {
            finding
                .message()
                .contains("selects a complex-typed element")
        }));
    }
    let schema = compile_str(wrap_in_schema(
        "<xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' type='xs:string' maxOccurs='unbounded'/></xs:sequence></xs:complexType><xs:key name='k'><xs:selector xpath='row'/><xs:field xpath='.//w'/></xs:key></xs:element>",
    ), |_| None).unwrap();
    let report = schema
        .validate(&document(
            "<r><row><v><w/></v></row><row><v><w/></v></row></r>",
        ))
        .unwrap();
    assert!(
        report
            .findings()
            .iter()
            .any(|finding| finding.message().contains("duplicate value for key 'k'")),
        "{:?}",
        report.findings()
    );
}

#[test]
fn mutation_generated_complex_type_issues_keep_the_containing_declaration() {
    let generated = xsd::generate(&document(&wrap_in_schema(
        r#"<xs:element name="item"><xs:complexType mixed="true"><xs:sequence><xs:element name="value" type="xs:string"/></xs:sequence></xs:complexType></xs:element>"#,
    ))).unwrap();
    let issue = generated
        .issues
        .iter()
        .find(|issue| issue.path.ends_with("/@mixed"))
        .unwrap();
    assert_eq!(issue.declaration.as_deref(), Some("item"));
    assert_eq!(
        issue.path,
        "/xs:schema/xs:element[1]/xs:complexType[1]/@mixed"
    );
    assert_eq!(generated.type_names, ["Item"]);
    assert!(generated.source.contains("pub value: String"));
}

#[test]
fn mutation_mixed_and_empty_open_content_keep_their_character_value_spaces() {
    for (body, xml) in [
        (
            r#"<xs:element name="r"><xs:complexType mixed="true"><xs:openContent mode="suffix"><xs:any processContents="skip"/></xs:openContent></xs:complexType></xs:element>"#,
            "<r>text</r>",
        ),
        (
            r#"<xs:element name="r"><xs:complexType><xs:openContent mode="suffix"><xs:any processContents="skip"/></xs:openContent><xs:sequence/></xs:complexType></xs:element>"#,
            "<r> </r>",
        ),
    ] {
        let schema = compile_str(wrap_in_schema(body), |_| None).unwrap();
        verdict(&schema, xml, true);
    }
}

#[test]
fn mutation_inferred_whitespace_values_remain_in_the_generated_value_space() {
    let xml = "<r><v>12</v><v> </v></r>";
    let inferred = xsd::infer(&document(xml)).unwrap();
    let schema = compile_str(&inferred, |_| None).unwrap();
    verdict(&schema, xml, true);
    verdict(&schema, "<r><v>word</v><v>12</v></r>", true);
}

#[test]
fn mutation_missing_key_attributes_use_the_correct_columns_default() {
    let schema = compile_str(wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:attribute name="code" default="same"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="@code"/></xs:key></xs:element>"#,
    ), |_| None).unwrap();
    let report = schema.validate(&document("<r><row/><row/></r>")).unwrap();
    let messages: Vec<_> = report
        .findings()
        .iter()
        .map(ValidationError::message)
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("duplicate value for key 'k'"),
        "{messages:?}"
    );
    verdict(&schema, "<r><row/><row code='other'/></r>", true);
    let schema = compile_str(wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:attribute name="a" type="xs:int" use="required"/><xs:attribute name="b" type="xs:int" use="required"/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath="row"/><xs:field xpath="@a"/><xs:field xpath="@b"/></xs:key></xs:element>"#,
    ), |_| None).unwrap();
    verdict(&schema, "<r><row a='1' b='2'/><row a='2' b='2'/></r>", true);
    verdict(
        &schema,
        "<r><row a='1' b='2'/><row a='1' b='2'/></r>",
        false,
    );
}

#[test]
fn mutation_fixed_value_constraints_and_extension_facets_have_distinct_diagnostics() {
    for (ty, value) in [("int", "bad"), ("boolean", "maybe")] {
        let source = wrap_in_schema(&format!(
            r#"<xs:element name="r" type="xs:{ty}" fixed="{value}"/>"#
        ));
        let error = compile_str(source, |_| None).unwrap_err().to_string();
        assert!(
            error.contains(&format!(
                r#"value constraint "{value}" is not a valid xs:{ty}"#
            )),
            "{error}"
        );
    }
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r" type="xs:int" fixed="1"/>"#),
        |_| None,
    )
    .unwrap();
    verdict(&schema, "<r/>", true);
    verdict(&schema, "<r>2</r>", false);
    let error = compile_str(wrap_in_schema(
        r#"<xs:complexType name="T"><xs:simpleContent><xs:extension base="xs:string"><xs:minLength value="1"/></xs:extension></xs:simpleContent></xs:complexType>"#,
    ), |_| None).unwrap_err().to_string();
    assert!(
        error.contains("invalid child inside a simpleContent derivation"),
        "{error}"
    );
}

#[test]
fn integer_zero_signs_and_base64_padding_have_exact_value_spaces() {
    for (ty, good, bad) in [
        (
            "nonPositiveInteger",
            vec!["0", "+000", "-000", "-1"],
            vec!["1", "-0.5"],
        ),
        (
            "negativeInteger",
            vec!["-1", "-0001"],
            vec!["0", "-0", "-000", "-0.5"],
        ),
        (
            "dateTimeStamp",
            vec!["2000-01-01T00:00:00Z"],
            vec!["Z", "2000-01-01T00:00:00"],
        ),
        ("NMTOKENS", vec!["a b", "a"], vec!["", "a !"]),
        (
            "base64Binary",
            vec!["", "AA==", "AAAAAA==", "AAA="],
            vec!["AAAAAB==", "AAAAAC==", "AA/=", "AA+="],
        ),
    ] {
        let schema = compile_str(
            wrap_in_schema(&format!(r#"<xs:element name="r" type="xs:{ty}"/>"#)),
            |_| None,
        )
        .unwrap();
        for value in good {
            verdict(&schema, &format!("<r>{value}</r>"), true);
        }
        for value in bad {
            let xml = format!("<r>{value}</r>");
            verdict(&schema, &xml, false);
            assert_eq!(
                schema.validate(&document(&xml)).unwrap().findings()[0].category(),
                ValidationErrorCategory::Value
            );
        }
    }
}

#[test]
fn generation_reports_each_omission_with_its_owner_path_and_reason() {
    use exemel::xsd::{GenerationIssueKind, generate};
    let generated = generate(&document(&wrap_in_schema(r#"
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:annotation/>
        <xs:choice><xs:element name="lost" type="xs:string"/></xs:choice>
        <xs:element ref="other"/>
        <xs:element name="field"><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
      <xs:element name="other" type="xs:string"/>
    "#))).unwrap();
    assert_eq!(generated.type_names, ["R"]);
    assert_eq!(generated.issues.len(), 5, "{:?}", generated.issues);
    let reasons = [
        "only named element particles become fields; this entire subtree is omitted",
        "element references and unnamed element particles do not become fields",
        "field content, including inline types and identity constraints, is not emitted",
    ];
    for (issue, reason) in generated.issues[..3].iter().zip(reasons) {
        assert_eq!(issue.kind, GenerationIssueKind::OmittedConstruct);
        assert_eq!(issue.declaration.as_deref(), Some("r"));
        assert_eq!(issue.reason, reason);
    }
    assert!(generated.issues[0].path.ends_with("/xs:choice[2]"));
    assert!(generated.issues[1].path.ends_with("/xs:element[3]"));
    assert!(
        generated.issues[2]
            .path
            .ends_with("/xs:element[4]/xs:simpleType[1]")
    );
    assert_eq!(generated.issues[3].kind, GenerationIssueKind::LossyType);
    assert_eq!(generated.issues[4].declaration.as_deref(), Some("other"));
    assert!(!generated.source.contains("pub lost:"));
    assert!(generate(&document("<schema xmlns='urn:other'/>")).is_err());
}

#[test]
fn generation_attribute_findings_are_sorted_and_preserve_declaration_context() {
    use exemel::xsd::generate;
    let generated = generate(&document(&wrap_in_schema(
        r#"
      <xs:element name="r"><xs:complexType z="last" a="first">
        <xs:sequence><xs:element name="i" type="xs:string" z="last" a="first"/></xs:sequence>
      </xs:complexType></xs:element>
    "#,
    )))
    .unwrap();
    assert_eq!(generated.issues.len(), 4);
    assert_eq!(
        generated
            .issues
            .iter()
            .map(|issue| issue.path.rsplit('/').next().unwrap())
            .collect::<Vec<_>>(),
        ["@a", "@z", "@a", "@z"]
    );
    assert!(
        generated
            .issues
            .iter()
            .all(|issue| issue.declaration.as_deref() == Some("r"))
    );
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "table-driven generation diagnostic matrix"
)]
fn latest_generation_losses_preserve_exact_reasons_and_owners() {
    use exemel::xsd::{GenerationIssueKind as Kind, generate};
    let fields = [
        (
            "unsignedLong",
            "Rust unsigned integer conversion does not accept the XSD integer lexical form -0",
        ),
        (
            "int",
            "the Rust integer type is wider and does not retain the XSD type's bounds",
        ),
        (
            "short",
            "the Rust integer type is wider and does not retain the XSD type's bounds",
        ),
        (
            "unsignedInt",
            "the Rust integer type is wider and does not retain the XSD type's bounds",
        ),
        (
            "integer",
            "an unbounded XSD integer is stored in a bounded Rust integer; additional value constraints are not retained",
        ),
        (
            "nonNegativeInteger",
            "an unbounded XSD integer is stored in a bounded Rust integer; additional value constraints are not retained",
        ),
        (
            "positiveInteger",
            "an unbounded XSD integer is stored in a bounded Rust integer; additional value constraints are not retained",
        ),
        (
            "decimal",
            "XSD decimal is stored in f64, losing decimal precision and range",
        ),
        (
            "date",
            "this XSD type falls back to String without its value-space or lexical constraints",
        ),
    ];
    let mut particles = String::new();
    for (index, (ty, _)) in fields.iter().enumerate() {
        write!(particles, r#"<xs:element name="v{index}" type="xs:{ty}"/>"#).unwrap();
    }
    particles.push_str(r#"<xs:element name="untyped"/><xs:element name="foreign" xmlns:t="urn:other" type="t:string"/>"#);
    let code = generate(&document(&wrap_in_schema(&format!(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>{particles}</xs:sequence></xs:complexType></xs:element>"#
    )))).unwrap();
    let reasons: Vec<_> = fields.iter().map(|(_, reason)| *reason).chain([
        "a field without an explicit supported built-in type uses String, not its inline type or the XSD anyType default",
        "the type QName is not an XSD built-in; its local name alone determines a fallback Rust type",
    ]).collect();
    assert_eq!(code.issues.len(), reasons.len());
    for (index, (issue, reason)) in code.issues.iter().zip(reasons).enumerate() {
        assert_eq!(issue.kind, Kind::LossyType);
        assert_eq!(issue.declaration.as_deref(), Some("r"));
        assert_eq!(issue.reason, reason);
        let suffix = if index == fields.len() { "" } else { "/@type" };
        assert_eq!(
            issue.path,
            format!(
                "/xs:schema/xs:element[1]/xs:complexType[1]/xs:sequence[1]/xs:element[{}]{suffix}",
                index + 1
            )
        );
    }
    for (occurs, expected) in [
        (
            r#"maxOccurs="3""#,
            vec![
                (
                    "minOccurs",
                    "Vec permits zero occurrences and does not retain the schema's minimum (default 1)",
                ),
                (
                    "maxOccurs",
                    "Vec does not retain a finite maximum occurrence count",
                ),
            ],
        ),
        (
            r#"minOccurs="2" maxOccurs="0""#,
            vec![
                (
                    "minOccurs",
                    "only minimum occurrence counts 0 and 1 are represented for scalar fields",
                ),
                (
                    "maxOccurs",
                    "this maximum is not represented; the field is emitted as a scalar",
                ),
            ],
        ),
    ] {
        let code = generate(&document(&wrap_in_schema(&format!(
            r#"<xs:element name="owner"><xs:complexType><xs:sequence><xs:element name="v" type="xs:string" {occurs}/></xs:sequence></xs:complexType></xs:element>"#
        )))).unwrap();
        assert_eq!(code.issues.len(), expected.len());
        for (issue, (attribute, reason)) in code.issues.iter().zip(expected) {
            assert_eq!(issue.kind, Kind::LossyOccurrence);
            assert_eq!(issue.declaration.as_deref(), Some("owner"));
            assert!(issue.path.ends_with(&format!("/@{attribute}")));
            assert_eq!(issue.reason, reason);
        }
    }
}

#[test]
fn latest_generation_name_collisions_and_xml_language_are_distinct() {
    use exemel::xsd::{GenerationIssueKind as Kind, generate};
    let code = generate(&document(&wrap_in_schema(r#"
        <xs:element name="String"><xs:complexType xml:lang="en" xml:space="preserve" lang="de">
          <xs:sequence><xs:element name="_" type="xs:string"/><xs:element name="a-b" type="xs:string"/><xs:element name="a.b" type="xs:string"/></xs:sequence>
        </xs:complexType></xs:element>
        <xs:element name="omitted" type="xs:string"/>
    "#))).unwrap();
    assert_eq!(code.type_names, ["String"]);
    let collision = code
        .issues
        .iter()
        .find(|issue| {
            issue.kind == Kind::NameCollision && issue.path.ends_with("xs:element[1]/@name")
        })
        .unwrap();
    assert_eq!(collision.declaration.as_deref(), Some("String"));
    assert_eq!(
        collision.reason,
        "Rust type String collides with another declaration or a support type used by generated fields"
    );
    let invalid = code
        .issues
        .iter()
        .find(|issue| issue.kind == Kind::InvalidIdentifier)
        .unwrap();
    assert_eq!(invalid.declaration.as_deref(), Some("String"));
    assert_eq!(
        invalid.reason,
        "this XML name becomes the unusable Rust field identifier _"
    );
    let field_collision = code
        .issues
        .iter()
        .find(|issue| issue.reason == "another field also emits Rust identifier a_b")
        .unwrap();
    assert_eq!(field_collision.declaration.as_deref(), Some("String"));
    assert!(code.source.contains("pub a_b: String"));
    let ignored: Vec<_> = code
        .issues
        .iter()
        .filter(|issue| issue.kind == Kind::IgnoredAttribute)
        .map(|issue| issue.path.rsplit("/@").next().unwrap())
        .collect();
    assert_eq!(
        ignored,
        ["lang", "{http://www.w3.org/XML/1998/namespace}space"]
    );
    let omitted = code
        .issues
        .iter()
        .find(|issue| issue.kind == Kind::OmittedDeclaration)
        .unwrap();
    assert_eq!(omitted.declaration.as_deref(), Some("omitted"));
    assert_eq!(
        omitted.reason,
        "only named top-level elements with an inline complexType/sequence emit structs; this entire subtree is omitted"
    );
}

#[test]
fn inferred_types_preserve_whitespace_observations_and_narrow_trimmed_values() {
    for value in [" 42 ", "\t42\t", "\r42\r", "\n42\n", "x42x"] {
        let input = document(&format!("<r>{value}</r>"));
        let inferred = xsd::infer(&input).unwrap();
        let schema = compile_str(&inferred, |_| None).unwrap();
        verdict(&schema, &format!("<r>{value}</r>"), true);
        let expected = if value == "x42x" {
            "xs:string"
        } else {
            "xs:int"
        };
        assert!(inferred.contains(expected), "{inferred}");
    }

    let input = document("<r><i>42</i><i> </i><i/></r>");
    let inferred = xsd::infer(&input).unwrap();
    assert!(
        inferred.contains(r#"name="i" type="xs:string""#),
        "{inferred}"
    );
    let schema = compile_str(&inferred, |_| None).unwrap();
    verdict(&schema, "<r><i>42</i><i> </i><i/></r>", true);
}

#[test]
fn latest_inference_preserves_integer_edges_and_optional_ordered_sequences() {
    for (value, ty) in [
        ("2147483647", "int"),
        ("2147483648", "long"),
        ("-2147483648", "int"),
        ("-2147483649", "long"),
    ] {
        let inferred = xsd::infer(&document(&format!("<r>{value}</r>"))).unwrap();
        assert!(
            inferred.contains(&format!(r#"type="xs:{ty}""#)),
            "{inferred}"
        );
    }
    let xml = "<r><item><a>1</a><b>2</b></item><item/></r>";
    let inferred = xsd::infer(&document(xml)).unwrap();
    assert!(
        inferred.contains(r#"<xs:sequence minOccurs="0">"#),
        "{inferred}"
    );
    let schema = compile_str(inferred, |_| None).unwrap();
    verdict(&schema, xml, true);
    verdict(&schema, "<r><item><a>1</a></item></r>", false);
    verdict(&schema, "<r><item><b>2</b><a>1</a></item></r>", false);
}

#[test]
fn sparse_attribute_merges_do_not_skip_absent_or_present_constraints() {
    let mut attributes = String::new();
    for index in 0..132 {
        let use_constraint = if matches!(index, 0 | 63 | 64 | 127 | 128 | 131) {
            r#" use="required""#
        } else {
            ""
        };
        write!(
            attributes,
            r#"<xs:attribute name="a{index}" type="xs:int"{use_constraint}/>"#
        )
        .unwrap();
    }
    let schema = compile_str(
        wrap_in_schema(&format!(
            r#"<xs:element name="r"><xs:complexType>{attributes}</xs:complexType></xs:element>"#
        )),
        |_| None,
    )
    .unwrap();
    let required = r#"a0="0" a63="63" a64="64" a127="127" a128="128" a131="131""#;
    verdict(&schema, &format!("<r {required}/>"), true);
    for name in ["a0", "a63", "a64", "a127", "a128", "a131"] {
        let missing = required
            .split_whitespace()
            .filter(|attribute| !attribute.starts_with(&format!("{name}=")))
            .collect::<Vec<_>>()
            .join(" ");
        let report = schema
            .validate(&document(&format!("<r {missing}/>")))
            .unwrap();
        assert_eq!(
            report.findings().len(),
            1,
            "{name}: {:?}",
            report.findings()
        );
        assert_eq!(
            report.findings()[0].category(),
            ValidationErrorCategory::Attribute
        );
        assert!(report.findings()[0].message().contains(name));
    }
    verdict(&schema, &format!(r#"<r {required} a1="bad"/>"#), false);
    let stream = crate::support::compile_streaming_str(
        wrap_in_schema(&format!(
            r#"<xs:element name="r"><xs:complexType>{attributes}</xs:complexType></xs:element>"#
        )),
        |_| None,
    )
    .unwrap();
    for (xml, valid) in [
        (format!("<r {required}/>"), true),
        ("<r/>".to_string(), false),
    ] {
        let mut session = stream.validate_events();
        let mut reader = StringEventReader::from_str(&xml);
        while let Some(event) = reader.next_event() {
            session.push(&event.unwrap()).unwrap();
        }
        assert_eq!(session.finish().unwrap().is_valid(), valid);
    }
}

#[test]
fn nullable_nested_repetitions_keep_exact_minimum_counts() {
    for (minimum, maximum) in [(0, "1"), (1, "1"), (2, "unbounded"), (3, "unbounded")] {
        let xsd = wrap_in_schema(&format!(
            r#"<xs:element name="r"><xs:complexType><xs:sequence>
          <xs:sequence minOccurs="{minimum}" maxOccurs="{maximum}"><xs:sequence>
            <xs:element name="a" type="xs:int"/><xs:element name="b" type="xs:int"/>
          </xs:sequence></xs:sequence>
        </xs:sequence></xs:complexType></xs:element>"#
        ));
        let schema = compile_str(xsd, |_| None).unwrap();
        for count in 0..=4 {
            let valid = count >= minimum && (maximum == "unbounded" || count <= 1);
            verdict(
                &schema,
                &format!("<r>{}</r>", "<a>1</a><b>2</b>".repeat(count)),
                valid,
            );
        }
        verdict(&schema, "<r><b>2</b><a>1</a></r>", false);
    }
    let schema = compile_str(wrap_in_schema(r#"<xs:element name="r"><xs:complexType><xs:sequence minOccurs="2" maxOccurs="4"><xs:element name="a" minOccurs="0" type="xs:int"/></xs:sequence></xs:complexType></xs:element>"#), |_| None).unwrap();
    verdict(&schema, "<r/>", true);
    verdict(&schema, "<r><a>1</a><a>2</a></r>", true);
    verdict(
        &schema,
        "<r><a>1</a><a>2</a><a>3</a><a>4</a><a>5</a></r>",
        false,
    );
}

#[test]
fn user_types_with_builtin_local_names_keep_namespace_identity() {
    for name in [
        "anySimpleType",
        "anyAtomicType",
        "NOTATION",
        "anyType",
        "error",
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:user" targetNamespace="urn:user">
          <xs:import namespace="urn:other" schemaLocation="other.xsd"/>
          <xs:simpleType name="{name}"><xs:restriction base="xs:string"><xs:enumeration value="yes"/></xs:restriction></xs:simpleType>
          <xs:simpleType name="D"><xs:restriction base="t:{name}"><xs:annotation/></xs:restriction></xs:simpleType>
          <xs:simpleType name="L"><xs:list itemType="t:D"/></xs:simpleType>
          <xs:simpleType name="U"><xs:union memberTypes="t:{name} xs:string"/></xs:simpleType>
          <xs:element name="r" type="t:L"/>
          <xs:element name="u" type="t:U"/>
        </xs:schema>"#
        );
        let schema = compile_str(xsd, |_| Some(format!(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:other"><xs:simpleType name="{name}"><xs:restriction base="xs:string"/></xs:simpleType></xs:schema>"#))).unwrap();
        verdict(&schema, "<r xmlns='urn:user'>yes yes</r>", true);
        verdict(&schema, "<r xmlns='urn:user'>no</r>", false);
        verdict(&schema, "<u xmlns='urn:user'>no</u>", true);
    }
}

#[test]
fn fixed_facets_compare_values_not_lexical_spellings_or_other_facet_names() {
    for (base, facet, value, equal, changed, extra) in [
        (
            "xs:string",
            "minLength",
            "2",
            "02",
            "3",
            r#"<xs:maxLength value="5"/>"#,
        ),
        (
            "xs:decimal",
            "minInclusive",
            "1.00",
            "+01.0",
            "2",
            r#"<xs:maxInclusive value="5"/>"#,
        ),
        (
            "xs:string",
            "whiteSpace",
            "replace",
            "replace",
            "collapse",
            r#"<xs:minLength value="1"/>"#,
        ),
        (
            "xs:dateTime",
            "explicitTimezone",
            "optional",
            "optional",
            "required",
            "",
        ),
    ] {
        for (own, valid) in [(equal, true), (changed, false)] {
            let schema = wrap_in_schema(&format!(
                r#"
              <xs:simpleType name="B"><xs:restriction base="{base}"><xs:{facet} value="{value}" fixed="true"/></xs:restriction></xs:simpleType>
              <xs:simpleType name="D"><xs:restriction base="B">{extra}<xs:{facet} value="{own}"/></xs:restriction></xs:simpleType>
              <xs:element name="r" type="D"/>"#
            ));
            let result = compile_str(schema, |_| None);
            assert_eq!(result.is_ok(), valid, "{facet}={own}: {result:?}");
            if !valid {
                assert!(result.unwrap_err().to_string().contains("fixed"));
            }
        }
    }
}

#[test]
fn whitespace_and_timezone_facets_can_only_narrow() {
    for (base, own, valid) in [
        ("preserve", "replace", true),
        ("replace", "replace", true),
        ("replace", "preserve", false),
        ("collapse", "replace", false),
        ("collapse", "collapse", true),
    ] {
        let xsd = wrap_in_schema(&format!(
            r#"<xs:simpleType name="B"><xs:restriction base="xs:string"><xs:whiteSpace value="{base}"/></xs:restriction></xs:simpleType><xs:simpleType name="D"><xs:restriction base="B"><xs:whiteSpace value="{own}"/></xs:restriction></xs:simpleType>"#
        ));
        assert_eq!(compile_str(xsd, |_| None).is_ok(), valid, "{base} -> {own}");
    }
    let xsd = wrap_in_schema(
        r#"<xs:simpleType name="D"><xs:restriction base="xs:dateTime"><xs:explicitTimezone value="prohibited"/></xs:restriction></xs:simpleType><xs:element name="r" type="D"/>"#,
    );
    let schema = compile_str(xsd, |_| None).unwrap();
    verdict(&schema, "<r>2000-01-01T00:00:00</r>", true);
    verdict(&schema, "<r>2000-01-01T00:00:00Z</r>", false);
}

#[test]
fn key_fields_use_each_targets_name_and_all_field_columns() {
    let xsd = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType><xs:sequence>
      <xs:element name="i" maxOccurs="unbounded"><xs:complexType><xs:attribute name="a" type="xs:int" use="required"/><xs:attribute name="b" type="xs:string" use="required"/></xs:complexType></xs:element>
    </xs:sequence></xs:complexType><xs:key name="k"><xs:selector xpath="./i"/><xs:field xpath="@a"/><xs:field xpath="@b"/></xs:key></xs:element>"#,
    );
    let schema = compile_str(xsd, |_| None).unwrap();
    verdict(&schema, r#"<r><i a="1" b="x"/><i a="1" b="y"/></r>"#, true);
    let report = schema
        .validate(&document(r#"<r><i a="1" b="x"/><i a="01" b="x"/></r>"#))
        .unwrap();
    assert_eq!(report.findings().len(), 1);
    assert_eq!(
        report.findings()[0].category(),
        ValidationErrorCategory::IdentityConstraint
    );
}

#[test]
fn annotation_and_identity_reference_shapes_are_not_confused() {
    let valid = wrap_in_schema(
        r#"<xs:element name="r"><xs:complexType/><xs:unique name="u"><xs:annotation/><xs:selector xpath="."/><xs:field xpath="@id"/></xs:unique></xs:element>"#,
    );
    let schema = compile_str(valid, |_| None).unwrap();
    verdict(&schema, "<r/>", true);
    for body in [
        r#"<xs:unique ref="u"><xs:selector xpath="."/><xs:field xpath="@id"/></xs:unique>"#,
        r#"<xs:unique ref="u" refer="u"/>"#,
    ] {
        let result = compile_str(
            wrap_in_schema(&format!(
                r#"<xs:element name="r"><xs:complexType/>{body}</xs:element>"#
            )),
            |_| None,
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("ref"));
    }
}

#[test]
fn regex_class_dash_subtraction_and_unicode_bitmaps_have_distinct_members() {
    for (pattern, good, bad) in [
        (r"[\P{IsBasicLatin}A]", vec!["A", "é"], vec!["a", "0"]),
        (r"[\dA\s]", vec!["1", "A", " "], vec!["x", "-"]),
        (r"[\s\d]", vec!["1", " "], vec!["x", "-"]),
        (r"[A\d]", vec!["1", "A"], vec!["x", "-"]),
        (r"[\sA]", vec![" ", "A"], vec!["x", "-"]),
        (r"[a-z-[b]]+", vec!["a", "z", "ac"], vec!["b", "ab"]),
        (r"[\]A-[B]]", vec!["A", "]"], vec!["B", "\\"]),
        (r"[a-z-]", vec!["a", "-"], vec!["0", "A"]),
    ] {
        let xsd = wrap_in_schema(&format!(
            r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="{pattern}"/></xs:restriction></xs:simpleType></xs:element>"#
        ));
        let schema = compile_str_with_options(
            xsd,
            |_| None,
            &SchemaOptions::new().with_version(SchemaVersion::Xsd10),
        )
        .unwrap();
        for value in good {
            verdict(&schema, &format!("<r>{value}</r>"), true);
        }
        for value in bad {
            verdict(&schema, &format!("<r>{value}</r>"), false);
        }
    }
}
#[test]
fn external_schema_names_and_namespace_repair_use_the_general_serializer() {
    use crate::tiny_document::{OwnedExpandedName, OwnedQName, TinyDocument};
    use exemel::dom::SourceDocument;
    let xml = wrap_in_schema(r#"<xs:element name="r" type="xs:string"/>"#);
    for variant in [0, 1, 2, 5] {
        let mut provider = TinyDocument::parse_provider(&xml);
        let root = provider.rows[0].first.unwrap() as usize;
        let child = provider.rows[root].first.unwrap() as usize;
        match variant {
            0 => provider.rows[root].namespace = None,
            1 => {
                provider.rows[child].name = Some(OwnedQName {
                    prefix: Some("other".into()),
                    local: "element".into(),
                });
            }
            2 => {
                provider.rows[child].expanded = Some(OwnedExpandedName {
                    namespace: Some("urn:other".into()),
                    local: "element".into(),
                });
            }
            3 => provider.rows[child].name = None,
            4 => provider.rows[child].expanded = None,
            _ => {
                provider.rows[child].name = Some(OwnedQName {
                    prefix: None,
                    local: "é".into(),
                });
                provider.rows[child].expanded = Some(OwnedExpandedName {
                    namespace: None,
                    local: "é".into(),
                });
            }
        }
        let source = SourceDocument::new(provider).unwrap();
        let result = crate::support::compile_document(source, |_| None);
        if variant == 1 {
            verdict(&result.unwrap(), "<r>text</r>", true);
        } else if variant == 2 || variant == 5 {
            assert!(result.unwrap_err().to_string().contains("foreign"));
        } else if variant == 0 {
            assert!(result.unwrap_err().to_string().contains("namespace"));
        } else {
            assert!(result.is_err(), "nameless supplied element {variant}");
        }
    }
    for prefix in ["xml", "xmlns", "xyzzy"] {
        let mut provider = TinyDocument::parse_provider(&wrap_in_schema(""));
        let root = provider.rows[0].first.unwrap() as usize;
        let binding = provider.rows[root].namespace.unwrap() as usize;
        provider.rows[root].name.as_mut().unwrap().prefix = Some(prefix.into());
        provider.rows[binding].binding.as_mut().unwrap().0 = Some(prefix.into());
        let result =
            crate::support::compile_document(SourceDocument::new(provider).unwrap(), |_| None);
        assert_eq!(result.is_ok(), prefix == "xyzzy", "{prefix}: {result:?}");
    }
}

#[test]
fn compilation_preserves_each_diagnostic_and_its_constraint_order() {
    let error = compile_str(
        wrap_in_schema(
            r#"<xs:group name="G" minOccurs="0" maxOccurs="2"><xs:sequence/></xs:group>"#,
        ),
        |_| None,
    )
    .unwrap_err();
    let messages = error
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.message().to_string())
        .filter(|message| message.contains("global xs:group definition"))
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        [
            "a global xs:group definition must not have 'minOccurs'",
            "a global xs:group definition must not have 'maxOccurs'",
        ]
    );
    let error = compile_str(wrap_in_schema(r#"<xs:element xmlns:o="urn:unimported" name="r" type="o:T" base="o:B" itemType="o:I"/>"#), |_| None).unwrap_err();
    let messages = error
        .diagnostics()
        .iter()
        .map(|diagnostic| diagnostic.message().to_string())
        .filter(|message| message.contains("undeclared namespace"))
        .collect::<Vec<_>>();
    assert_eq!(
        messages,
        [
            "'type' \"o:T\" refers to a component in an undeclared namespace",
            "'base' \"o:B\" refers to a component in an undeclared namespace",
            "'itemType' \"o:I\" refers to a component in an undeclared namespace",
        ]
    );
}

#[test]
fn sparse_id_scans_keep_version_declared_union_and_wildcard_cases_separate() {
    for (declared_ids, wildcard) in [(true, false), (false, true), (true, true), (false, false)] {
        let mut attributes = String::new();
        for index in 0..132 {
            let ty = if declared_ids && index < 2 {
                "U"
            } else {
                "xs:int"
            };
            write!(attributes, r#"<xs:attribute name="a{index}" type="{ty}"/>"#).unwrap();
        }
        if wildcard {
            attributes.push_str(r#"<xs:anyAttribute processContents="lax"/>"#);
        }
        let xsd = wrap_in_schema(&format!(
            r#"
          <xs:simpleType name="U"><xs:union memberTypes="xs:ID xs:int"/></xs:simpleType>
          <xs:attribute name="outside1" type="xs:ID"/><xs:attribute name="outside2" type="xs:ID"/>
          <xs:element name="r"><xs:complexType>{attributes}</xs:complexType></xs:element>"#
        ));
        let xml = if declared_ids {
            r#"<r a0="first" a1="second"/>"#
        } else {
            r#"<r outside1="first" outside2="second"/>"#
        };
        for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
            let schema = compile_str_with_options(
                &xsd,
                |_| None,
                &SchemaOptions::new().with_version(version),
            )
            .unwrap();
            let report = schema.validate(&document(xml)).unwrap();
            let messages = report
                .findings()
                .iter()
                .map(ValidationError::message)
                .collect::<Vec<_>>();
            if !declared_ids && !wildcard {
                assert_eq!(messages.len(), 2, "{version:?}: {messages:?}");
                assert!(
                    messages
                        .iter()
                        .all(|message| message.contains("undeclared attribute"))
                );
            } else if version == SchemaVersion::Xsd10 {
                assert_eq!(
                    messages,
                    ["an element must not have more than one attribute of type xs:ID (XSD 1.0)"]
                );
            } else {
                assert_eq!(report.findings(), []);
            }
        }
    }
}
