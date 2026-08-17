//! Content models: sequences, choices, `all` groups, model group references, occurrence bounds,
//! open content, and Unique Particle Attribution.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    ValidateLoadedDocument as _, bad_with, compile_and_validate, compile_and_validate_configured,
    compile_str_with_options, invalid_messages, messages, ok, order_errors, order_ok,
    rejected_with, wrap_in_schema,
};
use core::fmt::Write as _;
use exemel::ErrorCategory;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(not(feature = "readwrite-dom"))]
use exemel::dom::ReadOnlyDocument as Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::CompilationError;
use exemel::xsd::CompilationResource;
use exemel::xsd::UnknownBlockPolicy;
use exemel::xsd::{SchemaOptions, SchemaVersion, ValidationErrorCategory};

#[test]
fn backtracking_child_limit_is_not_a_content_model_violation() {
    let schema = crate::support::compile_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType>
            <xs:sequence minOccurs="2" maxOccurs="4">
              <xs:element name="a" type="xs:string" maxOccurs="unbounded"/>
            </xs:sequence>
          </xs:complexType></xs:element>
        </xs:schema>"#,
        |_| None,
    )
    .unwrap();
    for count in [2, 512, 513] {
        let xml = format!("<r>{}</r>", "<a/>".repeat(count));
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        match schema.validate(&document) {
            Ok(report) => assert!(report.is_valid(), "{count}: {:?}", report.findings()),
            Err(error) => {
                assert_eq!(count, 513);
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            }
        }
    }
}

#[test]
fn uniform_unbounded_repeat_groups_validate_beyond_the_backtracking_child_cap() {
    for width in [1, 2, 4] {
        let mut source = String::from(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
             <xs:element name='r'><xs:complexType><xs:sequence minOccurs='2' maxOccurs='unbounded'>\
             <xs:sequence maxOccurs='unbounded'>",
        );
        for index in 0..width {
            write!(source, "<xs:element name='a{index}' type='xs:int'/>").unwrap();
        }
        source.push_str("</xs:sequence></xs:sequence></xs:complexType></xs:element></xs:schema>");
        let schema = crate::support::compile_str(&source, |_| None).unwrap();
        for blocks in [1, 2, 128, 512, 1024] {
            let mut xml = String::from("<r>");
            for _ in 0..blocks {
                for index in 0..width {
                    write!(xml, "<a{index}>1</a{index}>").unwrap();
                }
            }
            xml.push_str("</r>");
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let report = schema
                .validate(&document)
                .expect("linear matcher has enough work");
            assert_eq!(
                report.is_valid(),
                blocks >= 2,
                "width={width}, blocks={blocks}"
            );
        }
    }
}

#[test]
fn unknown_children_in_large_repeatable_models_do_not_force_backtracking() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:sequence maxOccurs="2"><xs:element name="a" type="xs:string" maxOccurs="unbounded"/></xs:sequence>
        <xs:element name="b" type="xs:string"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default()
            .with_version(version)
            .with_unknown_block_policy(UnknownBlockPolicy::MatchAll);
        let schema = crate::support::compile_str_with_options(source, |_| None, &options).unwrap();
        for unknown_at in [None, Some(0), Some(256), Some(512)] {
            let mut xml = String::from("<root>");
            for index in 0..=512 {
                if unknown_at == Some(index) {
                    xml.push_str("<unknown/>");
                }
                if index < 512 {
                    xml.push_str("<a/>");
                }
            }
            xml.push_str("<b/></root>");
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            let report = schema
                .validate(&document)
                .expect("an impossible child name needs no budgeted occurrence-split search");
            assert_eq!(
                report.is_valid(),
                unknown_at.is_none(),
                "{version:?}: {unknown_at:?}"
            );
            if unknown_at.is_some() {
                assert!(report.findings().iter().any(|finding| {
                    finding.category() == ValidationErrorCategory::ContentModel
                        && finding
                            .message()
                            .contains("element 'unknown' is not allowed here")
                }));
            }
        }
    }
}

#[test]
fn large_exclusive_choices_reject_mixed_branches_but_repeated_choices_accept_them() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default().with_version(version);
        for wildcard in [false, true] {
            let term = if wildcard {
                r#"<xs:any namespace="urn:a" processContents="skip" maxOccurs="unbounded"/>"#
            } else {
                r#"<xs:element name="a" type="xs:string" maxOccurs="unbounded"/>"#
            };
            let child = if wildcard {
                r#"<a xmlns="urn:a"/>"#
            } else {
                "<a/>"
            };
            for (max, valid) in [("1", false), ("3", true), ("unbounded", true)] {
                let source = format!(
                    r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="root"><xs:complexType><xs:choice maxOccurs="{max}">
                    <xs:sequence maxOccurs="100">{term}</xs:sequence>
                    <xs:element name="b" type="xs:string"/>
                  </xs:choice></xs:complexType></xs:element>
                </xs:schema>"#
                );
                let schema =
                    crate::support::compile_str_with_options(&source, |_| None, &options).unwrap();
                for (body, expected) in [
                    (child.repeat(673), true),
                    ("<b/>".to_string(), true),
                    (
                        format!("{}<b/>{}", child.repeat(512), child.repeat(160)),
                        valid,
                    ),
                ] {
                    let xml = format!("<root>{body}</root>");
                    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                    let report = schema
                        .validate(&document)
                        .expect("choice exclusivity is decidable without occurrence-split search");
                    assert_eq!(
                        report.is_valid(),
                        expected,
                        "{version:?}, wildcard={wildcard}, max={max}"
                    );
                }
            }
        }
    }
}

#[test]
fn large_models_reject_impossible_named_occurrence_bounds_without_backtracking() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default().with_version(version);
        for (model, invalid, valid) in [
            (
                r#"<xs:sequence><xs:sequence maxOccurs="100"><xs:element name="a" type="xs:string" maxOccurs="unbounded"/></xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>"#,
                "<a/>".repeat(513),
                format!("{}<b/>", "<a/>".repeat(513)),
            ),
            (
                r#"<xs:sequence><xs:sequence maxOccurs="2"><xs:element name="a" type="xs:string" maxOccurs="128"/></xs:sequence><xs:element name="b" type="xs:string" maxOccurs="unbounded"/></xs:sequence>"#,
                format!("{}<b/>", "<a/>".repeat(513)),
                format!("{}{}", "<a/>".repeat(256), "<b/>".repeat(513)),
            ),
            (
                r#"<xs:sequence><xs:sequence minOccurs="3" maxOccurs="3"><xs:element name="a" type="xs:string"/></xs:sequence><xs:element name="b" type="xs:string" maxOccurs="unbounded"/></xs:sequence>"#,
                format!("<a/><a/>{}", "<b/>".repeat(513)),
                format!("<a/><a/><a/>{}", "<b/>".repeat(513)),
            ),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType>{model}</xs:complexType></xs:element>
            </xs:schema>"#
            );
            let schema =
                crate::support::compile_str_with_options(&source, |_| None, &options).unwrap();
            for (body, expected) in [(invalid, false), (valid, true)] {
                let xml = format!("<root>{body}</root>");
                let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                let report = schema
                    .validate(&document)
                    .expect("definite occurrence-count failures require no backtracking");
                assert_eq!(report.is_valid(), expected, "{version:?}: {model}");
            }
        }
    }
}

#[test]
fn schema_unbounded_occurrence_tokens_collapse_xml_whitespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="child" type="xs:int" maxOccurs="unbounded "/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<root><child>1</child><child>2</child></root>");
    bad_with(
        schema,
        "<root/>",
        ValidationErrorCategory::ContentModel,
        "/root",
    );
}

#[test]
fn prepared_open_content_preserves_wide_sequence_order_and_occurrence_bounds() {
    let mut declarations = String::new();
    let mut content = String::new();
    for index in 0..8 {
        write!(
            declarations,
            r#"<xs:element name="n{index}" type="xs:string"/>"#
        )
        .unwrap();
        write!(content, "<n{index}/>").unwrap();
    }
    for mode in ["interleave", "suffix"] {
        let schema = format!(
            r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType>
                <xs:openContent mode="{mode}">
                  <xs:any namespace="##other" processContents="skip"/>
                </xs:openContent>
                <xs:sequence>{declarations}</xs:sequence>
              </xs:complexType></xs:element>
            </xs:schema>"###
        );
        let model = crate::support::compile_str(&schema, |_| None).unwrap();
        let foreign = "<extra xmlns='urn:extra'/>";
        for (contents, valid) in [
            (content.clone(), true),
            (format!("{content}{foreign}"), true),
            (format!("{foreign}{content}"), mode == "interleave"),
            (format!("{content}<n0/>"), false),
            (content.replace("<n7/>", ""), false),
            (content.replace("<n0/><n1/>", "<n1/><n0/>"), false),
        ] {
            let xml = format!("<root>{contents}</root>");
            let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
            assert_eq!(
                model.validate(&document).unwrap().is_valid(),
                valid,
                "{mode}: {xml}"
            );
            #[cfg(feature = "readonly-dom")]
            {
                let compact = ReadOnlyDocument::from_document(&document).unwrap();
                assert_eq!(
                    model.validate(&compact).unwrap().is_valid(),
                    valid,
                    "compact {mode}: {xml}"
                );
            }
        }
    }
}

#[test]
fn prepared_restrictions_preserve_wide_base_declarations_and_narrowed_values() {
    let declarations = |datatype| -> String {
        let mut declarations = String::new();
        for index in 0..8 {
            write!(
                declarations,
                r#"<xs:element name="n{index}" type="xs:{datatype}"/>"#
            )
            .unwrap();
        }
        declarations
    };
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Base"><xs:sequence>{}</xs:sequence></xs:complexType>
          <xs:complexType name="Narrow"><xs:complexContent>
            <xs:restriction base="Base"><xs:sequence>{}</xs:sequence></xs:restriction>
          </xs:complexContent></xs:complexType>
          <xs:element name="root" type="Narrow"/>
        </xs:schema>"#,
        declarations("integer"),
        declarations("positiveInteger"),
    );
    let model = crate::support::compile_str(&schema, |_| None).unwrap();
    let mut content = String::new();
    for index in 0..8 {
        write!(content, "<n{index}>1</n{index}>").unwrap();
    }
    for (contents, valid) in [
        (content.clone(), true),
        (content.replace("<n7>1</n7>", ""), false),
        (content.replace("<n7>1</n7>", "<n7>0</n7>"), false),
        (format!("{content}<n7>1</n7>"), false),
    ] {
        let xml = format!("<root>{contents}</root>");
        let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            model.validate(&document).unwrap().is_valid(),
            valid,
            "{xml}"
        );
        #[cfg(feature = "readonly-dom")]
        {
            let compact = ReadOnlyDocument::from_document(&document).unwrap();
            assert_eq!(model.validate(&compact).unwrap().is_valid(), valid, "{xml}");
        }
    }
}

fn wide_schema(width: usize) -> String {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="root"><xs:complexType><xs:all>"#,
    );
    for index in 0..width {
        write!(
            schema,
            r#"<xs:element name="field{index}" type="xs:string"/>"#
        )
        .unwrap();
    }
    schema.push_str("</xs:all></xs:complexType></xs:element></xs:schema>");
    schema
}

fn reverse_instance(width: usize) -> String {
    let mut xml = String::from("<root>");
    for index in (0..width).rev() {
        write!(xml, "<field{index}>v</field{index}>").unwrap();
    }
    xml.push_str("</root>");
    xml
}

#[test]
fn wide_all_groups_reject_missing_unknown_and_repeated_members() {
    for width in [8, 64, 256] {
        let model = crate::support::compile_str(wide_schema(width), |_| None).unwrap();
        let valid = reverse_instance(width);
        assert!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    &valid
                )))
                .is_ok(),
            "width {width}"
        );
        let missing = valid.replace("<field0>v</field0>", "");
        rejected_with(
            model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                &missing,
            ))),
            ValidationErrorCategory::ContentModel,
            "/root",
        );
        let unknown = valid.replace("</root>", "<unknown/></root>");
        rejected_with(
            model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                &unknown,
            ))),
            ValidationErrorCategory::ContentModel,
            "/root",
        );
        let repeated = valid.replace("</root>", "<field0>v</field0></root>");
        rejected_with(
            model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                &repeated,
            ))),
            ValidationErrorCategory::ContentModel,
            "/root",
        );
    }
}

#[test]
fn nested_repeated_declarations_preserve_order_and_counts_after_preparation() {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root"><xs:complexType><xs:sequence>"#,
    );
    for _ in 0..8 {
        schema.push_str(r#"<xs:sequence><xs:element name="value" type="xs:int"/></xs:sequence>"#);
    }
    schema.push_str("</xs:sequence></xs:complexType></xs:element></xs:schema>");
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    for (count, valid) in [(7, false), (8, true), (9, false)] {
        let xml = format!("<root>{}</root>", "<value>1</value>".repeat(count));
        assert_eq!(
            model
                .validate_loaded_document(Document::parse(StringEventReader::from_str(&xml)))
                .is_ok(),
            valid,
            "{xml}"
        );
    }
}

#[test]
fn prepared_nested_all_groups_retain_member_types_and_wildcards() {
    let mut schema = String::from(
        r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root"><xs:complexType><xs:all>
        <xs:group ref="members"/>
        <xs:any namespace="##other" processContents="skip" minOccurs="0"/>
        </xs:all></xs:complexType></xs:element>
        <xs:group name="members"><xs:all>"###,
    );
    for index in 0..8 {
        write!(schema, r#"<xs:element name="field{index}" type="xs:int"/>"#).unwrap();
    }
    schema.push_str("</xs:all></xs:group></xs:schema>");
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    let mut valid = String::from("<root><foreign xmlns='urn:other'/>");
    for index in (0..8).rev() {
        write!(valid, "<field{index}>{index}</field{index}>").unwrap();
    }
    valid.push_str("</root>");
    model
        .validate_loaded_document(Document::parse(StringEventReader::from_str(&valid)))
        .unwrap();
    for (invalid, category, path) in [
        (
            valid.replace("<field0>0</field0>", ""),
            ValidationErrorCategory::ContentModel,
            "/root",
        ),
        (
            valid.replace("<field0>0</field0>", "<field0>invalid</field0>"),
            ValidationErrorCategory::Value,
            "/root/field0",
        ),
        (
            valid.replace("</root>", "<unknown/></root>"),
            ValidationErrorCategory::ContentModel,
            "/root",
        ),
        (
            valid.replace("</root>", "<field0>0</field0></root>"),
            ValidationErrorCategory::ContentModel,
            "/root",
        ),
    ] {
        rejected_with(
            model.validate_loaded_document(Document::parse(StringEventReader::from_str(&invalid))),
            category,
            path,
        );
    }
}

#[test]
fn wildcard_and_substitution_groups_preserve_ordered_matching() {
    let wildcard = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root"><xs:complexType><xs:all>
          <xs:element name="a" type="xs:string"/>
          <xs:any namespace="##any" notQName="a" processContents="skip" minOccurs="0"/>
        </xs:all></xs:complexType></xs:element>
      </xs:schema>"###;
    let model = crate::support::compile_str(wildcard, |_| None).unwrap();
    assert!(
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<root><x/><a/></root>"
            )))
            .is_ok()
    );
    rejected_with(
        model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<root><x/><a/><x/></root>",
        ))),
        ValidationErrorCategory::ContentModel,
        "/root",
    );

    let substitution = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="head" type="xs:string" abstract="true"/>
        <xs:element name="member" type="xs:string" substitutionGroup="head"/>
        <xs:element name="root"><xs:complexType><xs:all>
          <xs:element ref="head"/><xs:element name="other" type="xs:string"/>
        </xs:all></xs:complexType></xs:element>
      </xs:schema>"#;
    let model = crate::support::compile_str(substitution, |_| None).unwrap();
    assert!(
        model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                "<root><other/><member>v</member></root>"
            )))
            .is_ok()
    );
    rejected_with(
        model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<root><other/><head>v</head></root>",
        ))),
        ValidationErrorCategory::Type,
        "/root/head",
    );
    rejected_with(
        model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
            "<root><other/></root>",
        ))),
        ValidationErrorCategory::ContentModel,
        "/root",
    );
}

#[test]
fn valid_document_passes() {
    order_ok(
        r#"<order currency="USD">
        <id>7</id>
        <note>rush</note>
        <item priority="high"><sku>A</sku><qty>2</qty></item>
        <item priority="low"><sku>B</sku><qty>5</qty></item>
    </order>"#,
    );
}

#[test]
fn optional_and_repeated_elements() {
    // note omitted; a single item.
    order_ok(r#"<order><id>1</id><item priority="p"><sku>x</sku><qty>0</qty></item></order>"#);
}

#[test]
fn missing_required_child_is_reported() {
    let e = order_errors(r#"<order><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#);
    assert!(e.iter().any(|m| m.contains("id")), "{e:?}");
}

#[test]
fn too_many_occurrences_is_reported() {
    // note has implicit maxOccurs=1.
    let e = order_errors(
        r#"<order><id>1</id><note>a</note><note>b</note><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#,
    );
    assert!(
        e.iter()
            .any(|m| m.contains("note") && m.contains("more than")),
        "{e:?}"
    );
}

#[test]
fn unexpected_and_undeclared_are_reported() {
    let e = order_errors(
        r#"<order zzz="1"><id>1</id><item priority="p"><sku>x</sku><qty>1</qty></item><bogus/></order>"#,
    );
    assert!(
        e.iter().any(|m| m.contains("undeclared attribute 'zzz'")),
        "{e:?}"
    );
    assert!(e.iter().any(|m| m.contains("bogus")), "{e:?}");
}

const CHOICE_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="contact">
    <xs:complexType>
      <xs:choice>
        <xs:element name="email" type="xs:string"/>
        <xs:element name="phone" type="xs:string"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn choice_allows_alternatives_and_rejects_others() {
    assert!(
        compile_and_validate(
            CHOICE_SCHEMA,
            "<contact><email>a@b.c</email></contact>",
            |_| None
        )
        .is_ok()
    );
    assert!(
        compile_and_validate(
            CHOICE_SCHEMA,
            "<contact><phone>123</phone></contact>",
            |_| None
        )
        .is_ok()
    );
    let e = invalid_messages(
        compile_and_validate(CHOICE_SCHEMA, "<contact><fax>1</fax></contact>", |_| None)
            .unwrap_err(),
    );
    assert!(
        e.iter()
            .any(|m| m.contains("fax") && m.contains("not allowed")),
        "{e:?}"
    );
}

#[test]
fn choice_rejects_multiple_different_branches() {
    // Two different branches of a choice must be rejected (only one alternative allowed).
    let e = invalid_messages(
        compile_and_validate(
            CHOICE_SCHEMA,
            "<contact><email>a</email><phone>1</phone></contact>",
            |_| None,
        )
        .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("only one")), "{e:?}");
}

const GROUPS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:group name="nameGroup">
    <xs:sequence>
      <xs:element name="first" type="xs:string"/>
      <xs:element name="last" type="xs:string"/>
    </xs:sequence>
  </xs:group>
  <xs:attributeGroup name="idAttrs">
    <xs:attribute name="id" type="xs:int" use="required"/>
  </xs:attributeGroup>
  <xs:element name="person">
    <xs:complexType>
      <xs:sequence>
        <xs:group ref="nameGroup"/>
        <xs:element name="age" type="xs:int"/>
      </xs:sequence>
      <xs:attributeGroup ref="idAttrs"/>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn named_group_and_attribute_group() {
    ok(
        GROUPS,
        r#"<person id="1"><first>A</first><last>B</last><age>30</age></person>"#,
    );
    bad_with(
        GROUPS,
        r#"<person><first>A</first><last>B</last><age>30</age></person>"#,
        ValidationErrorCategory::Attribute,
        "/person",
    ); // missing id
    bad_with(
        GROUPS,
        r#"<person id="1"><first>A</first><age>30</age></person>"#,
        ValidationErrorCategory::ContentModel,
        "/person",
    ); // missing last
}

const OPEN_DEFAULT_MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:include schemaLocation="open_inc.xsd"/>
  <xs:element name="doc">
    <xs:complexType><xs:sequence>
      <xs:element name="a" type="alpha"/>
      <xs:element name="b" type="beta"/>
    </xs:sequence></xs:complexType>
  </xs:element>
  <xs:complexType name="alpha"><xs:sequence/></xs:complexType>
</xs:schema>"#;

const OPEN_DEFAULT_INC: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:defaultOpenContent mode="suffix" appliesToEmpty="true">
    <xs:any namespace="http://open.com/" processContents="lax"/>
  </xs:defaultOpenContent>
  <xs:complexType name="beta"><xs:sequence/></xs:complexType>
</xs:schema>"#;

#[test]
fn default_open_content_is_scoped_to_its_own_document() {
    let resolver = |loc: &str| (loc == "open_inc.xsd").then(|| OPEN_DEFAULT_INC.to_string());
    // `beta` is declared in the included document, so it inherits *that* document's default open
    // content and admits an open.com element; `alpha` (main document, no default) does not (XSTS
    // Open/open041).
    assert!(
        compile_and_validate(
            OPEN_DEFAULT_MAIN,
            r#"<doc><a/><b><extra xmlns="http://open.com/"/></b></doc>"#,
            resolver
        )
        .is_ok()
    );
    // The included document's default must not leak onto `alpha` in the main document.
    rejected_with(
        compile_and_validate(
            OPEN_DEFAULT_MAIN,
            r#"<doc><a><extra xmlns="http://open.com/"/></a><b/></doc>"#,
            resolver,
        ),
        ValidationErrorCategory::ContentModel,
        "/doc/a",
    );
}

#[test]
fn default_open_content_with_applies_to_empty_false_still_applies_to_mixed_empty_type() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:defaultOpenContent mode="interleave" appliesToEmpty="false">
        <xs:any namespace="http://open.com/" processContents="lax"/>
      </xs:defaultOpenContent>
      <xs:element name="doc">
        <xs:complexType><xs:sequence>
          <xs:element name="empty">
            <xs:complexType><xs:sequence/></xs:complexType>
          </xs:element>
          <xs:element name="mixed">
            <xs:complexType mixed="true"><xs:sequence/></xs:complexType>
          </xs:element>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    assert!(
        compile_and_validate(
            schema,
            r#"<doc><empty/><mixed><extra xmlns="http://open.com/"/></mixed></doc>"#,
            |_| None,
        )
        .is_ok()
    );
    rejected_with(
        compile_and_validate(
            schema,
            r#"<doc><empty><extra xmlns="http://open.com/"/></empty><mixed/></doc>"#,
            |_| None,
        ),
        ValidationErrorCategory::ContentModel,
        "/doc/empty",
    );
}

const UPA_CHOICE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:choice>
        <xs:element name="a" type="xs:int"/>
        <xs:element name="a" type="xs:int"/>
      </xs:choice>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn upa_violation_in_choice_is_reported() {
    let e = compile_and_validate(UPA_CHOICE, "<v><a>1</a></v>", |_| None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("Unique Particle Attribution"), "{e:?}");
}

// The exact UPA check catches collisions across intervening nullable particles.
const UPA_CROSS_NULLABLE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" minOccurs="0" type="xs:int"/>
        <xs:element name="b" minOccurs="0" type="xs:int"/>
        <xs:element name="a" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn upa_cross_nullable_sequence_is_reported() {
    let e = compile_and_validate(UPA_CROSS_NULLABLE, "<v><a>1</a></v>", |_| None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("Unique Particle Attribution"), "{e:?}");
}

// A repeated element separated by a required, distinctly-named element is deterministic and must
// NOT be flagged (guards the exact check against false positives).
const UPA_VALID_SEQUENCE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="a" type="xs:int"/>
        <xs:element name="b" type="xs:int"/>
        <xs:element name="a" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn upa_valid_separated_repeat_not_flagged() {
    let r = compile_and_validate(
        UPA_VALID_SEQUENCE,
        "<v><a>1</a><b>2</b><a>3</a></v>",
        |_| None,
    );
    assert!(r.is_ok(), "{:?}", r.err());
}

#[test]
fn open_content_interleave_and_suffix() {
    let interleave = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType>
        <xs:openContent mode="interleave"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
        <xs:sequence><xs:element name="head" type="xs:string"/></xs:sequence>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    ok(
        interleave,
        r#"<root xmlns="urn:a" xmlns:e="urn:e"><e:extra/><head>h</head><e:tail/></root>"#,
    );
    bad_with(
        interleave,
        r#"<root xmlns="urn:a"><extra/><head>h</head></root>"#,
        ValidationErrorCategory::ContentModel,
        "/root",
    );

    let suffix = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:a" xmlns="urn:a" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType>
        <xs:openContent mode="suffix"><xs:any namespace="##other" processContents="skip"/></xs:openContent>
        <xs:sequence><xs:element name="head" type="xs:string"/></xs:sequence>
      </xs:complexType></xs:element>
    </xs:schema>"###;
    ok(
        suffix,
        r#"<root xmlns="urn:a" xmlns:e="urn:e"><head>h</head><e:tail/></root>"#,
    );
    bad_with(
        suffix,
        r#"<root xmlns="urn:a" xmlns:e="urn:e"><e:extra/><head>h</head></root>"#,
        ValidationErrorCategory::ContentModel,
        "/root",
    );
}

#[test]
fn relaxed_all_group_allows_wildcards_and_larger_occurrences() {
    let schema = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:all>
        <xs:element name="a" type="xs:string" maxOccurs="2"/>
        <xs:any namespace="##any" notQName="a" processContents="skip" minOccurs="0" maxOccurs="2"/>
      </xs:all></xs:complexType></xs:element>
    </xs:schema>"###;
    ok(schema, "<root><x/><a>1</a><a>2</a></root>");
}

#[test]
fn upa_accounts_for_wildcards_and_substitution_group_members() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v10 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let v11 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };

    // Element-vs-wildcard competition is a UPA violation in XSD 1.0, but allowed in XSD 1.1 (an
    // element declaration takes priority over a competing wildcard, so they do not compete).
    let element_wildcard = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:choice>
        <xs:any namespace="##any" processContents="skip"/>
        <xs:element name="a" type="xs:string"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"###;
    assert!(
        v10(element_wildcard, "<root><a>x</a></root>").is_err(),
        "1.0: element-vs-wildcard is a UPA violation"
    );
    assert!(
        v11(element_wildcard, "<root><a>x</a></root>").is_ok(),
        "1.1: element takes priority over the wildcard"
    );

    // Two overlapping wildcards remain a UPA violation in both versions.
    let wildcard_wildcard = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:choice>
        <xs:any namespace="##any" processContents="skip"/>
        <xs:any namespace="##any" processContents="skip"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"###;
    assert!(v10(wildcard_wildcard, "<root><a>x</a></root>").is_err());
    assert!(v11(wildcard_wildcard, "<root><a>x</a></root>").is_err());

    // A head and one of its substitution-group members competing in a choice is a UPA violation in
    // both versions (element-vs-element via substitution-group expansion).
    let substitution_overlap = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="head" type="xs:string"/>
      <xs:element name="member" type="xs:string" substitutionGroup="head"/>
      <xs:element name="root"><xs:complexType><xs:choice>
        <xs:element ref="head"/>
        <xs:element ref="member"/>
      </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(v10(substitution_overlap, "<root><member>x</member></root>").is_err());
    assert!(v11(substitution_overlap, "<root><member>x</member></root>").is_err());
}

#[test]
fn all_group_max_occurs_zero_is_xsd11_only() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let v10 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let v11 = |s: &str, x: &str| {
        compile_and_validate_configured(
            s,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // XSD 1.1 relaxes cos-all-limited.2 to allow an all-group maxOccurs of 0 or 1; XSD 1.0 fixes it
    // at 1. An empty all-group (minOccurs="0" maxOccurs="0") is valid under 1.1.
    let empty_all = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:all minOccurs="0" maxOccurs="0"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(
        v11(empty_all, "<root/>").is_ok(),
        "1.1 allows all maxOccurs=0"
    );
    assert!(
        v10(empty_all, "<root/>").is_err(),
        "1.0 fixes all maxOccurs at 1"
    );

    // maxOccurs="0" with the default minOccurs="1" is invalid even in 1.1 (minOccurs > maxOccurs).
    let bad_all = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:all maxOccurs="0"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(
        v11(bad_all, "<root/>").is_err(),
        "1.1: all minOccurs(1) > maxOccurs(0) is invalid"
    );
}

#[test]
fn content_matcher_backtracks_over_repeatable_subgroups() {
    // A repeating sequence wrapping a repeating element requires backtracking: the greedy matcher
    // lets the inner element{1,unbounded} consume everything, starving the outer sequence{2,unbounded}
    // of its second iteration. The correct verdict accepts two elements (XSTS ComplexType_w3c/ctZ006).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:sequence minOccurs="2" maxOccurs="unbounded">
          <xs:element name="e" type="xs:string" maxOccurs="unbounded"/>
        </xs:sequence>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    ok(schema, "<root><e>a</e><e>b</e></root>");
    ok(schema, "<root><e>a</e><e>b</e><e>c</e></root>");
    // A single element cannot satisfy the outer sequence's minOccurs=2.
    bad_with(
        schema,
        "<root><e>a</e></root>",
        ValidationErrorCategory::ContentModel,
        "/root",
    );
}

#[test]
fn open_content_interleave_absorbs_over_count_element() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // XSD 1.1 open content (interleave): an element matching a declared name but beyond that name's
    // maximum occurrences is attributed to the open-content wildcard (here skip), not re-validated
    // against the declared type (XSTS Open/open047.v3).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="R">
        <xs:openContent mode="interleave"><xs:any processContents="skip"/></xs:openContent>
        <xs:sequence>
          <xs:element name="a"/>
          <xs:element name="b" minOccurs="0" type="xs:int"/>
        </xs:sequence>
      </xs:complexType>
      <xs:element name="doc" type="R"/>
    </xs:schema>"#;
    let v = |x: &str| {
        compile_and_validate_configured(
            schema,
            x,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    // First b is the declared int; a second b is over-count -> open (skip) content, so its non-int
    // value is not rejected.
    assert!(v("<doc><a/><b>23</b><b>not-a-number</b></doc>").is_ok());
    // The single declared b is still type-checked.
    rejected_with(
        v("<doc><a/><b>not-a-number</b></doc>"),
        ValidationErrorCategory::Value,
        "/doc/b",
    );
}

#[test]
fn recursive_element_content_is_validated_at_depth() {
    // A self-referential element (`node` contains `node`) is validated to the instance's actual
    // depth, not just one level: the compile-time cycle-break placeholder is re-resolved against
    // the fully-compiled global element during validation (saxon Id/id005 list-of-IDREF nesting).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="node"><xs:complexType>
        <xs:choice minOccurs="0" maxOccurs="unbounded">
          <xs:element ref="node"/>
          <xs:element name="leaf" type="xs:int"/>
        </xs:choice>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    // Valid to any depth.
    ok(
        schema,
        r#"<node><node><node><leaf>1</leaf></node></node></node>"#,
    );
    // A type error deep inside a recursive nest is still caught (leaf not an int).
    bad_with(
        schema,
        r#"<node><node><node><leaf>notanint</leaf></node></node></node>"#,
        ValidationErrorCategory::Value,
        "/node/node/node/leaf",
    );
    // An undeclared element deep inside is still rejected.
    bad_with(
        schema,
        r#"<node><node><bogus/></node></node>"#,
        ValidationErrorCategory::ContentModel,
        "/node/node",
    );
}

#[test]
fn all_group_merges_group_ref_to_all_and_interleaves() {
    // XSD 1.1: an <xs:group ref> to an <xs:all> nested in an enclosing <xs:all> merges, so members
    // interleave freely and each honours its own maxOccurs>1 bound (XSTS All/all007).
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="doc"><xs:complexType><xs:all>
        <xs:element name="a" minOccurs="0" maxOccurs="5"/>
        <xs:group ref="g"/>
      </xs:all></xs:complexType></xs:element>
      <xs:group name="g"><xs:all>
        <xs:element name="b" minOccurs="1" maxOccurs="5"/>
        <xs:element name="c" minOccurs="2" maxOccurs="unbounded"/>
        <xs:element name="d"/>
      </xs:all></xs:group>
    </xs:schema>"#;
    // Interleaved repeats across the merged all-group.
    assert!(
        compile_and_validate(
            schema,
            "<doc><a/><b/><d/><c/><a/><c/><c/><a/><a/><b/></doc>",
            |_| None
        )
        .is_ok()
    );
    // c below its minOccurs of 2 is still rejected.
    rejected_with(
        compile_and_validate(schema, "<doc><b/><c/><d/></doc>", |_| None),
        ValidationErrorCategory::ContentModel,
        "/doc",
    );
}

#[test]
fn sequence_boundary_wildcard_upa_is_relaxed_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    // A repeatable wildcard immediately followed by an element it can match `(##any+, e2)` is a
    // Unique Particle Attribution violation in XSD 1.0, but XSD 1.1 relaxes UPA so competing
    // wildcards/elements do not clash (XSTS Additional_w3c/addB121).
    let schema = r###"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
      <xsd:complexType name="B"><xsd:sequence>
        <xsd:any namespace="##any" minOccurs="1" maxOccurs="unbounded"/>
        <xsd:element name="e2"/>
      </xsd:sequence></xsd:complexType>
    </xsd:schema>"###;
    let v10 = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let v11 = SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v10).is_err(),
        "1.0: repeatable wildcard then element is a UPA violation"
    );
    assert!(
        crate::support::compile_str_with_options(schema, |_| None, &v11).is_ok(),
        "1.1: wildcard/element competition is allowed"
    );
}

#[test]
fn content_model_positional_assignment_and_wildcard_precedence() {
    // The structural content-model matcher attributes each child to the particle it *structurally*
    // matches, not by name. Two same-named local elements that differ by position are validated
    // against their own declarations (XSTS Additional_w3c/isDefault079, Element_w3c/QFE1700c2), and
    // a skip wildcard may consume an extra declared-name child while a lax/strict wildcard yields to
    // a competing local element declaration (XSTS Wild/wild062).
    let positional = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="v" type="xs:string" fixed="first"/>
        <xs:element name="v" type="xs:string" fixed="second"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    // Each v carries a distinct fixed value bound to its position (same type, so EDC is satisfied).
    ok(positional, "<root><v>first</v><v>second</v></root>");
    bad_with(
        positional,
        "<root><v>second</v><v>second</v></root>",
        ValidationErrorCategory::Value,
        "/root/v",
    );

    // A skip wildcard between two references consumes the first same-named child unassessed, the
    // trailing element ref validates the second (QFE1700c2 shape).
    let skip_wild = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="e2" type="xs:int"/>
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="e1" type="xs:string"/>
        <xs:any namespace="##any" processContents="skip"/>
        <xs:element ref="e2"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"###;
    // First e2 is skip-validated (its non-int content is ignored); the trailing e2 must be a valid int.
    ok(
        skip_wild,
        "<root><e1>x</e1><e2>not-an-int</e2><e2>5</e2></root>",
    );
    bad_with(
        skip_wild,
        "<root><e1>x</e1><e2>whatever</e2><e2>bad</e2></root>",
        ValidationErrorCategory::Value,
        "/root/e2",
    );

    // A lax wildcard yields to a competing local element declaration of the same name: an extra 'e'
    // is typed by the local e:date, not the global e:time reachable through the wildcard (wild062).
    let lax_wild = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:complexType name="zing"><xs:sequence>
        <xs:element name="e" type="xs:date"/>
        <xs:element name="f" type="xs:string"/>
        <xs:any namespace="##local" processContents="lax"/>
      </xs:sequence></xs:complexType>
      <xs:element name="doc" type="zing"/>
      <xs:element name="e" type="xs:time"/>
    </xs:schema>"###;
    // The third 'e' (a time value) is invalid as the local e:date, so the instance is rejected.
    bad_with(
        lax_wild,
        "<doc><e>2008-11-03</e><f/><e>12:20:02</e></doc>",
        ValidationErrorCategory::ContentModel,
        "/doc/e",
    );
}

#[test]
fn upa_boundary_ignores_elements_separated_by_a_required_group() {
    // A required group fixes the boundary between same-named repeatable elements, so the model is
    // not UPA-ambiguous (XSTS saxonData/All/all234).
    let ok = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="b" minOccurs="1" maxOccurs="3"/>
        <xs:choice>
          <xs:element name="d"/><xs:element name="c"/><xs:element name="a"/>
        </xs:choice>
        <xs:element name="b" minOccurs="1" maxOccurs="2"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(crate::support::compile_str(ok, |_| None).is_ok());
    // A genuinely adjacent repeatable same-named element pair is still rejected (UPA).
    let bad = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="b" minOccurs="1" maxOccurs="3"/>
        <xs:element name="b" minOccurs="1" maxOccurs="2"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad, |_| None).is_err());
    // A same-named element reachable past only a *nullable* group is still ambiguous.
    let bad_nullable = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" elementFormDefault="qualified">
      <xs:element name="doc"><xs:complexType><xs:sequence>
        <xs:element name="b" minOccurs="1" maxOccurs="3"/>
        <xs:choice minOccurs="0"><xs:element name="d"/></xs:choice>
        <xs:element name="b" minOccurs="1" maxOccurs="2"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert!(crate::support::compile_str(bad_nullable, |_| None).is_err());
}

/// A root `<xs:sequence minOccurs="2" maxOccurs="2">` must repeat the whole group, not be flattened
/// to a single occurrence. (XSTS Particles_w3c/particlesA006.)
#[test]
fn root_sequence_occurrence_bounds_are_honored() {
    let schema = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">
        <xsd:element name="doc"><xsd:complexType><xsd:choice>
          <xsd:element name="elem" type="elem"/></xsd:choice></xsd:complexType></xsd:element>
        <xsd:complexType name="elem"><xsd:sequence minOccurs="2" maxOccurs="2">
          <xsd:element name="e1"/><xsd:element name="e2"/></xsd:sequence></xsd:complexType>
      </xsd:schema>"#;
    assert!(
        compile_and_validate(
            schema,
            "<doc><elem><e1/><e2/><e1/><e2/></elem></doc>",
            |_| None
        )
        .is_ok()
    );
    rejected_with(
        compile_and_validate(schema, "<doc><elem><e1/><e2/></elem></doc>", |_| None),
        ValidationErrorCategory::ContentModel,
        "/doc/elem",
    );
    rejected_with(
        compile_and_validate(
            schema,
            "<doc><elem><e1/><e2/><e1/><e2/><e1/><e2/></elem></doc>",
            |_| None,
        ),
        ValidationErrorCategory::ContentModel,
        "/doc/elem",
    );
}

/// An optional `<xs:group ref minOccurs="0">` must accept the empty content. (XSTS
/// Particles_w3c/particlesEb001.)
#[test]
fn optional_group_ref_accepts_empty() {
    let schema = r#"<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema"
            targetNamespace="u" xmlns:x="u" elementFormDefault="qualified">
        <xsd:group name="A"><xsd:sequence>
          <xsd:element name="a1"/><xsd:element name="a2"/></xsd:sequence></xsd:group>
        <xsd:element name="doc"><xsd:complexType>
          <xsd:group ref="x:A" minOccurs="0"/></xsd:complexType></xsd:element>
      </xsd:schema>"#;
    assert!(compile_and_validate(schema, r#"<doc xmlns="u"/>"#, |_| None).is_ok());
    assert!(compile_and_validate(schema, r#"<doc xmlns="u"><a1/><a2/></doc>"#, |_| None).is_ok());
    rejected_with(
        compile_and_validate(schema, r#"<doc xmlns="u"><a1/></doc>"#, |_| None),
        ValidationErrorCategory::ContentModel,
        "/doc",
    );
}

/// Substitution-group-aware Unique Particle Attribution (XSTS Element_w3c/elemZ028*, W3C Bugzilla
/// 4337): a content model where a member of a substitution group competes with an explicit
/// reference to another member is a UPA violation; an abstract head is version-dependent — excluded
/// from the *actual* substitution group in XSD 1.0 (so it does not compete) but included in 1.1.
#[test]
fn upa_is_substitution_group_aware_and_version_sensitive() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c10 = |s: String| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let c11 = |s: String| {
        crate::support::compile_str_with_options(
            s,
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    // `a` substitutes for `b`; a choice referencing both `a` and `b` is ambiguous (element `a`
    // matches both particles) → UPA violation in both versions (elemZ028d).
    let compete = format!(
        r#"<xs:schema {ns}>
            <xs:element name="a" substitutionGroup="b" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
            <xs:complexType name="t"><xs:choice>
              <xs:element ref="a"/><xs:element ref="b"/>
            </xs:choice></xs:complexType>
            <xs:element name="doc" type="t"/>
        </xs:schema>"#
    );
    assert!(
        c10(compete.clone()).is_err(),
        "1.0: member competes with its head's ref"
    );
    assert!(
        c11(compete).is_err(),
        "1.1: member competes with its head's ref"
    );

    // Sandy Gao bug 4337: `e1` is an abstract member of `e`. A choice of `ref e` and a local
    // (qualified) element named `e1` competes only if `e1` is in the actual substitution group of
    // `e`. Abstract members are excluded in XSD 1.0 (valid) but included in XSD 1.1 (invalid).
    let abstract_sg = format!(
        r#"<xs:schema {ns} xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
            <xs:element name="e" type="xs:string"/>
            <xs:element name="e1" substitutionGroup="t:e" abstract="true"/>
            <xs:complexType name="T"><xs:choice>
              <xs:element ref="t:e"/><xs:element name="e1" type="xs:string"/>
            </xs:choice></xs:complexType>
            <xs:element name="test" type="t:T"/>
        </xs:schema>"#
    );
    assert!(
        c10(abstract_sg.clone()).is_ok(),
        "1.0: abstract member excluded from actual substitution group"
    );
    assert!(
        c11(abstract_sg).is_err(),
        "1.1: abstract member is in the substitution group and competes"
    );
}

/// In XSD 1.0 an abstract member is left out of the Element Declarations Consistent check, and
/// `abstract` is an `xs:boolean`, so `abstract="1"` excludes the member as `abstract="true"` does.
#[test]
fn abstract_member_written_as_one_is_left_out_of_edc_in_xsd10() {
    let options = SchemaOptions::default().with_version(SchemaVersion::Xsd10);
    let schema = |flag: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
              <xs:element name="e" type="xs:string"/>
              <xs:element name="e1" substitutionGroup="t:e" abstract="{flag}" type="xs:string"/>
              <xs:complexType name="T"><xs:sequence>
                <xs:element ref="t:e"/><xs:element name="e1" type="xs:int"/>
              </xs:sequence></xs:complexType>
              <xs:element name="test" type="t:T"/>
            </xs:schema>"#
        )
    };
    for flag in ["1", "true", " true "] {
        let result = crate::support::compile_str_with_options(schema(flag), |_| None, &options);
        assert!(result.is_ok(), "abstract={flag:?}: {result:?}");
    }
    for flag in ["0", "false"] {
        assert!(
            crate::support::compile_str_with_options(schema(flag), |_| None, &options).is_err(),
            "abstract={flag:?} keeps the member in the check"
        );
    }
}

/// UPA applies across imports: a wildcard competes with the leading term of an imported group
/// (XSTS Additional_w3c/addB177).
#[test]
fn upa_runs_across_an_imported_group() {
    let ns2 = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="ns2">
        <xs:group name="g1"><xs:sequence>
          <xs:any namespace="##other" minOccurs="0" processContents="strict"/>
        </xs:sequence></xs:group>
      </xs:schema>"###;
    let main = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:ns2="ns2" xmlns:tns="ns1" targetNamespace="ns1">
        <xs:import schemaLocation="ns2.xsd" namespace="ns2"/>
        <xs:complexType name="ct"><xs:sequence>
          <xs:any processContents="lax" minOccurs="0" namespace="##other"/>
          <xs:group ref="ns2:g1"/>
        </xs:sequence></xs:complexType>
        <xs:element name="a" type="tns:ct"/>
      </xs:schema>"###;
    let resolve = |loc: &str| (loc == "ns2.xsd").then(|| ns2.to_string());
    assert!(crate::support::compile_str(main, resolve).is_err());
    // Positive control: a disjoint leading particle keeps the imported group valid.
    let ok = main.replace(
        r###"<xs:any processContents="lax" minOccurs="0" namespace="##other"/>"###,
        r#"<xs:element name="lead" minOccurs="0"/>"#,
    );
    assert!(crate::support::compile_str(&ok, resolve).is_ok());
}

/// A huge but well-formed `maxOccurs` (beyond `u32`) must be treated as effectively unbounded, not
/// silently collapsed to 1 (XSTS Element_w3c/elemZ031, Group_w3c/groupF009v). Two same-named
/// elements where the first is (huge→)unbounded make a sequence ambiguous — a UPA violation.
#[test]
fn huge_max_occurs_is_treated_as_unbounded() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    // A huge maxOccurs allows many occurrences in an instance (not just one).
    let many = format!(
        r#"<xs:schema {ns}>
             <xs:element name="root"><xs:complexType><xs:sequence>
               <xs:element name="e" type="xs:int" maxOccurs="79228162514264337593543950335"/>
             </xs:sequence></xs:complexType></xs:element>
           </xs:schema>"#
    );
    assert!(
        crate::support::compile_and_validate(
            &many,
            "<root><e>1</e><e>2</e><e>3</e></root>",
            |_| None
        )
        .is_ok()
    );

    // Two same-named elements where the first has a huge maxOccurs are ambiguous → schema-invalid.
    let ambiguous = format!(
        r#"<xs:schema {ns}>
             <xs:complexType name="t"><xs:sequence>
               <xs:element name="e1" maxOccurs="79228162514264337593543950335"/>
               <xs:element name="e1"/>
             </xs:sequence></xs:complexType>
           </xs:schema>"#
    );
    assert!(crate::support::compile_str(ambiguous, |_| None).is_err());
}

/// Model-group structure: named xs:group has exactly one compositor, xs:all maxOccurs is 0/1,
/// and a complexType defines content with at most one simpleContent/complexContent (XSTS
/// Particles_w3c/particlesEd001, ComplexType_w3c/ctB005,ctB006).
#[test]
fn model_group_and_content_structure() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(c(r#"<xs:group name="g"><xs:sequence/><xs:all/></xs:group>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:all maxOccurs="2"><xs:element name="e"/></xs:all></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType>"#).is_err());
    assert!(c(r#"<xs:complexType name="t"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent><xs:complexContent><xs:restriction base="xs:anyType"/></xs:complexContent></xs:complexType>"#).is_err());
    // A well-formed named group + all is fine; XSD 1.1 lets an all particle repeat.
    assert!(
        c(r#"<xs:group name="g"><xs:sequence><xs:element name="e"/></xs:sequence></xs:group>"#)
            .is_ok()
    );
    assert!(c(r#"<xs:complexType name="t"><xs:all><xs:element name="e" maxOccurs="2"/></xs:all></xs:complexType>"#).is_ok());
}

/// An xs:all's maxOccurs is fixed at 1, and its element names must be distinct (XSTS
/// ModelGroups_w3c/mgC009,mgO001,mgQ001).
#[test]
fn all_group_maxoccurs_and_distinct_elements() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // maxOccurs="0" on an all group.
    assert!(c(r#"<xs:complexType name="t"><xs:all maxOccurs="0"><xs:element name="a"/></xs:all></xs:complexType>"#).is_err());
    // Duplicate element name within an all group.
    assert!(c(r#"<xs:element name="e1" type="xs:string"/><xs:complexType name="t"><xs:all><xs:element ref="e1"/><xs:element ref="e1"/></xs:all></xs:complexType>"#).is_err());
    // A well-formed all group with distinct names stays valid.
    assert!(c(r#"<xs:complexType name="t"><xs:all minOccurs="0"><xs:element name="a"/><xs:element name="b"/></xs:all></xs:complexType>"#).is_ok());
}

/// A local group/attributeGroup reference may only contain an annotation, never its own content
/// (XSTS AttributeGroup_w3c/attgD037).
#[test]
fn group_reference_has_no_content() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // An attributeGroup reference that also declares an attribute.
    assert!(c(r#"<xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup><xs:complexType name="t"><xs:attributeGroup ref="g"><xs:attribute name="b"/></xs:attributeGroup></xs:complexType>"#).is_err());
    // A group reference that also nests a particle.
    assert!(c(r#"<xs:group name="g"><xs:sequence><xs:element name="a"/></xs:sequence></xs:group><xs:complexType name="t"><xs:sequence><xs:group ref="g"><xs:element name="b"/></xs:group></xs:sequence></xs:complexType>"#).is_err());
    // A bare reference stays valid.
    assert!(c(r#"<xs:attributeGroup name="g"><xs:attribute name="a" type="xs:int"/></xs:attributeGroup><xs:complexType name="t"><xs:attributeGroup ref="g"/></xs:complexType>"#).is_ok());
}

/// A sequence/choice/all minOccurs may not exceed its (default 1) maxOccurs, and two same-named
/// elements in one content model must share a type (XSTS ModelGroups_w3c/mgG002,mgR002).
#[test]
fn occurrence_bounds_and_element_consistency() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // minOccurs=2 with default maxOccurs=1.
    assert!(c(r#"<xs:complexType name="t"><xs:sequence minOccurs="2"><xs:element name="e"/></xs:sequence></xs:complexType>"#).is_err());
    // Two "e1" elements with different types in one content model.
    assert!(c(r#"<xs:complexType name="t"><xs:sequence><xs:element name="e1" type="xs:string"/><xs:element name="e1" type="xs:integer"/></xs:sequence></xs:complexType>"#).is_err());
    // Same name and same type is fine.
    assert!(c(r#"<xs:complexType name="t"><xs:sequence><xs:element name="e1" type="xs:string"/><xs:element name="e1" type="xs:string"/></xs:sequence></xs:complexType>"#).is_ok());
}

/// A model group definition may not reference itself, directly or transitively (XSTS Group_w3c/
/// groupB012, groupC003).
#[test]
fn circular_model_group_reference() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A group whose content references itself is circular.
    assert!(c(r#"<xs:group name="foo"><xs:sequence><xs:element name="a"/><xs:group ref="foo"/></xs:sequence></xs:group>"#).is_err());
    // An indirect cycle through a second group is also circular.
    assert!(c(r#"<xs:group name="a"><xs:sequence><xs:group ref="b"/></xs:sequence></xs:group><xs:group name="b"><xs:choice><xs:group ref="a"/></xs:choice></xs:group>"#).is_err());
    // A non-recursive group is valid.
    assert!(c(r#"<xs:group name="a"><xs:sequence><xs:element name="x"/></xs:sequence></xs:group><xs:group name="b"><xs:sequence><xs:group ref="a"/></xs:sequence></xs:group>"#).is_ok());
}

#[test]
fn recursive_model_groups_through_local_anonymous_types_validate_every_level() {
    for extension in [false, true] {
        let local_type = if extension {
            r#"<xs:complexType><xs:complexContent><xs:extension base="Prefix">
              <xs:group ref="nodes"/>
            </xs:extension></xs:complexContent></xs:complexType>"#
        } else {
            r#"<xs:complexType><xs:sequence>
              <xs:element name="required" type="xs:string"/>
              <xs:group ref="nodes"/>
            </xs:sequence><xs:attribute name="code" type="xs:int" use="required"/></xs:complexType>"#
        };
        // The permissive global namesake must not replace the local recursive declaration.
        let source = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:complexType name="Prefix"><xs:sequence>
            <xs:element name="required" type="xs:string"/>
          </xs:sequence><xs:attribute name="code" type="xs:int" use="required"/></xs:complexType>
          <xs:group name="nodes"><xs:sequence>
            <xs:element name="value" type="xs:int"/>
            <xs:element name="next" minOccurs="0">{local_type}</xs:element>
          </xs:sequence></xs:group>
          <xs:element name="root"><xs:complexType><xs:group ref="nodes"/></xs:complexType></xs:element>
          <xs:element name="next"/>
        </xs:schema>"#
        );
        for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
            let options = SchemaOptions::default().with_version(version);
            let schema =
                crate::support::compile_str_with_options(&source, |_| None, &options).unwrap();
            let leaf =
                Document::parse(StringEventReader::from_str("<root><value>1</value></root>"))
                    .unwrap();
            assert!(schema.validate(&leaf).unwrap().is_valid());
            for (inner, valid) in [
                (
                    r#"<next code="4"><required>s</required><value>5</value></next>"#,
                    true,
                ),
                (
                    r#"<next code="4"><required>s</required><value>bad</value></next>"#,
                    false,
                ),
                (r#"<next code="4"><value>5</value></next>"#, false),
                (r#"<next code="4"><required>s</required></next>"#, false),
                (
                    r#"<next><required>s</required><value>5</value></next>"#,
                    false,
                ),
                (r#"<next code="4"><anything/></next>"#, false),
            ] {
                let xml = format!(
                    r#"<root><value>1</value><next code="2"><required>r</required><value>3</value>{inner}</next></root>"#
                );
                let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                assert_eq!(
                    schema.validate(&document).unwrap().is_valid(),
                    valid,
                    "{version:?}, extension={extension}: {xml}"
                );
            }
            let error = crate::support::compile_str_with_options(
                &source,
                |_| None,
                &options.with_max_component_expansions(32),
            )
            .unwrap_err();
            assert!(
                matches!(
                    error,
                    CompilationError::ResourceLimit {
                        resource: CompilationResource::ComponentExpansions,
                        limit: 32,
                        ..
                    }
                ),
                "{error}"
            );
        }
    }
}

#[test]
fn local_anonymous_group_links_do_not_legalize_compositor_or_derivation_cycles() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        let options = SchemaOptions::default().with_version(version);
        for (definitions, message) in [
            (
                r#"<xs:group name="nodes"><xs:sequence>
                  <xs:group ref="nodes"/>
                  <xs:element name="next" minOccurs="0"><xs:complexType><xs:group ref="nodes"/></xs:complexType></xs:element>
                </xs:sequence></xs:group>"#,
                "cyclic group",
            ),
            (
                r#"<xs:complexType name="Loop"><xs:complexContent><xs:extension base="Loop"/></xs:complexContent></xs:complexType>
                <xs:group name="nodes"><xs:sequence>
                  <xs:element name="next" minOccurs="0"><xs:complexType><xs:complexContent><xs:extension base="Loop">
                    <xs:group ref="nodes"/>
                  </xs:extension></xs:complexContent></xs:complexType></xs:element>
                </xs:sequence></xs:group>"#,
                "derives from itself",
            ),
        ] {
            let source = format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              {definitions}
              <xs:element name="root"><xs:complexType><xs:group ref="nodes"/></xs:complexType></xs:element>
            </xs:schema>"#
            );
            let error =
                crate::support::compile_str_with_options(&source, |_| None, &options).unwrap_err();
            assert!(error.to_string().contains(message), "{version:?}: {error}");
        }
    }
}

/// Two wildcard branches of an xs:choice whose namespaces overlap are ambiguous (Unique Particle
/// Attribution; XSTS Wildcards_w3c/wildI009).
#[test]
fn choice_overlapping_wildcards() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(
            format!("<xs:schema {ns} targetNamespace=\"t\">{body}</xs:schema>"),
            |_| None,
        )
    };
    // ##other overlaps a specific non-target namespace "A" -> ambiguous.
    assert!(c("<xs:complexType name=\"ct\"><xs:choice><xs:any namespace=\"##other\"/><xs:any namespace=\"A\"/></xs:choice></xs:complexType>").is_err());
    // Disjoint specific namespaces do not overlap.
    assert!(c("<xs:complexType name=\"ct\"><xs:choice><xs:any namespace=\"A\"/><xs:any namespace=\"B\"/></xs:choice></xs:complexType>").is_ok());
}

/// A repeatable wildcard immediately followed in a sequence by a particle it can match is ambiguous
/// (Unique Particle Attribution; XSTS Wildcards_w3c/wildI013, Additional_w3c/addB121). A
/// maxOccurs="0" wildcard is exempt (XSTS Particles_w3c/particlesJd005).
#[test]
fn sequence_repeatable_wildcard_ambiguity() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(
            format!("<xs:schema {ns} targetNamespace=\"t\">{body}</xs:schema>"),
            |_| None,
        )
    };
    let cv = |body: &str, v: SchemaVersion| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns} targetNamespace=\"t\">{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(v),
        )
    };
    // An unbounded ##any wildcard followed by an element it can match is ambiguous — a Unique
    // Particle Attribution violation in XSD 1.0, but XSD 1.1 relaxes UPA so an element wins over a
    // competing wildcard (RelaxationOfUPA; XSTS Additional_w3c/addB121).
    let ambiguous = "<xs:complexType name=\"ct\"><xs:sequence><xs:any namespace=\"##any\" maxOccurs=\"unbounded\"/><xs:element name=\"e2\"/></xs:sequence></xs:complexType>";
    assert!(cv(ambiguous, SchemaVersion::Xsd10).is_err());
    assert!(cv(ambiguous, SchemaVersion::Xsd11).is_ok());
    // A maxOccurs=0 wildcard never occurs, so it is not ambiguous.
    assert!(c("<xs:complexType name=\"ct\"><xs:sequence><xs:any namespace=\"##any\" minOccurs=\"0\" maxOccurs=\"0\"/><xs:element name=\"e2\"/></xs:sequence></xs:complexType>").is_ok());
    // A single (non-repeatable) required wildcard then an element is deterministic.
    assert!(c("<xs:complexType name=\"ct\"><xs:sequence><xs:any namespace=\"##any\"/><xs:element name=\"e2\"/></xs:sequence></xs:complexType>").is_ok());
}

/// A flexible-count element followed by a same-named element in a sequence is ambiguous, but a
/// fixed-count (minOccurs==maxOccurs) one is not (XSTS Additional_w3c/addB113; ModelGroups_w3c/mgZ005).
#[test]
fn sequence_same_name_element_ambiguity() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // a{1,2} followed by a is ambiguous.
    assert!(c(r#"<xs:complexType name="ct"><xs:sequence><xs:element name="a" maxOccurs="2"/><xs:element name="a"/></xs:sequence></xs:complexType>"#).is_err());
    // b{2,2} (fixed count) followed by b is deterministic.
    assert!(c(r#"<xs:complexType name="ct"><xs:sequence><xs:element name="b" minOccurs="2" maxOccurs="2"/><xs:element name="b"/></xs:sequence></xs:complexType>"#).is_ok());
    // Two distinct fixed elements are fine.
    assert!(c(r#"<xs:complexType name="ct"><xs:sequence><xs:element name="a" maxOccurs="2"/><xs:element name="b"/></xs:sequence></xs:complexType>"#).is_ok());
}

/// Two branches of an xs:choice beginning with the same required element are ambiguous (Unique
/// Particle Attribution; XSTS ModelGroups_w3c/mgS002).
#[test]
fn choice_branches_shared_leading_element() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // Both branches begin with element "b" -> ambiguous.
    assert!(c(r#"<xs:complexType name="ct"><xs:sequence><xs:element name="a"/><xs:choice><xs:sequence><xs:element name="b"/><xs:element name="c"/></xs:sequence><xs:sequence><xs:element name="b"/><xs:element name="d"/></xs:sequence></xs:choice></xs:sequence></xs:complexType>"#).is_err());
    // Distinct leading elements are fine.
    assert!(c(r#"<xs:complexType name="ct"><xs:choice><xs:sequence><xs:element name="b"/><xs:element name="c"/></xs:sequence><xs:sequence><xs:element name="e"/><xs:element name="d"/></xs:sequence></xs:choice></xs:complexType>"#).is_ok());
    // An optional shared leading element is also ambiguous: seeing "b" cannot decide the branch
    // (the exact UPA automaton catches this where a leading-name heuristic could not).
    assert!(c(r#"<xs:complexType name="ct"><xs:choice><xs:sequence><xs:element name="b" minOccurs="0"/><xs:element name="c"/></xs:sequence><xs:sequence><xs:element name="b" minOccurs="0"/><xs:element name="d"/></xs:sequence></xs:choice></xs:complexType>"#).is_err());
    // Distinct optional leads with distinct following elements are fine.
    assert!(c(r#"<xs:complexType name="ct"><xs:choice><xs:sequence><xs:element name="b" minOccurs="0"/><xs:element name="c"/></xs:sequence><xs:sequence><xs:element name="e" minOccurs="0"/><xs:element name="d"/></xs:sequence></xs:choice></xs:complexType>"#).is_ok());
}

#[test]
fn named_group_model_group_has_no_occurrence() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!(r"<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A named group's child compositor may not carry maxOccurs/minOccurs (XSTS Additional_w3c/test73457).
    assert!(c(r#"<xs:group name="g"><xs:choice maxOccurs="2"><xs:element name="a"/></xs:choice></xs:group>"#).is_err());
    assert!(c(r#"<xs:group name="g"><xs:sequence minOccurs="0"><xs:element name="a"/></xs:sequence></xs:group>"#).is_err());
    // Occurrence belongs on the reference, which is valid.
    assert!(c(r#"<xs:group name="g"><xs:choice><xs:element name="a"/></xs:choice></xs:group><xs:complexType name="t"><xs:sequence><xs:group ref="g" maxOccurs="2"/></xs:sequence></xs:complexType>"#).is_ok());
}

/// An `xs:all` group must be the whole content model, so a `<group ref>` to an all-group may not be
/// nested inside another model group (XSD cos-all-limited; XSTS ModelGroups_w3c/mgA020).
#[test]
fn all_group_reference_may_not_be_nested() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |body: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:group name=\"g\"><xs:all><xs:element name=\"b\"/></xs:all></xs:group><xs:complexType name=\"T\">{body}</xs:complexType></xs:schema>"
            ),
            |_| None,
        )
    };
    // Nested inside a sequence -> invalid.
    assert!(c("<xs:sequence><xs:element name=\"a\"/><xs:group ref=\"g\"/></xs:sequence>").is_err());
    // The all-group reference as the sole content model -> valid.
    assert!(c("<xs:group ref=\"g\"/>").is_ok());
}

/// XSD 1.1 lets an `xs:all` group reference another all-group (composition). The reference must
/// resolve to an all-group and have minOccurs = maxOccurs = 1; in XSD 1.0 no group ref is allowed in
/// an `all` (XSTS All/all007,all008,all009,all011).
#[test]
fn all_group_may_reference_an_all_group_in_xsd11() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c11 = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    let c10 = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let ct = |inner: &str, group: &str| {
        format!(
            "<xs:complexType name=\"t\"><xs:all><xs:element name=\"a\" minOccurs=\"0\" maxOccurs=\"5\"/>{inner}</xs:all></xs:complexType>{group}"
        )
    };
    let all_group = "<xs:group name=\"g\"><xs:all><xs:element name=\"b\"/></xs:all></xs:group>";
    let seq_group =
        "<xs:group name=\"g\"><xs:sequence><xs:element name=\"b\"/></xs:sequence></xs:group>";
    // Valid in 1.1: an all-group reference with default (1/1) occurrence.
    assert!(c11(&ct("<xs:group ref=\"g\"/>", all_group)).is_ok());
    // Invalid in 1.1: the referenced group is a sequence, not an all-group (all008/all011).
    assert!(c11(&ct("<xs:group ref=\"g\"/>", seq_group)).is_err());
    // Invalid in 1.1: minOccurs=0 on the all-group reference (all009 — must be exactly 1).
    assert!(c11(&ct("<xs:group ref=\"g\" minOccurs=\"0\"/>", all_group)).is_err());
    // Invalid in 1.1: an inline group (no ref) inside an all (particles00102m1).
    assert!(c11(&ct("<xs:group><xs:sequence/></xs:group>", "")).is_err());
    // Invalid in XSD 1.0: no group reference is allowed inside an all at all.
    assert!(c10(&ct("<xs:group ref=\"g\"/>", all_group)).is_err());
}

#[test]
fn content_model_failure_emits_one_specific_occurrence_diagnostic() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="a" type="xs:string"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let errors = messages(xsd, "<root/>");
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].contains("element 'a' occurs 0 time(s), fewer than the required 1"),
        "{errors:?}"
    );
}

#[test]
fn element_only_content_uses_xml_whitespace() {
    for version in [SchemaVersion::Xsd10, SchemaVersion::Xsd11] {
        for recursive in [false, true] {
            for mixed in [false, true] {
                let child = if recursive {
                    r#"<xs:element ref="r" minOccurs="0"/>"#
                } else {
                    r#"<xs:element name="a" minOccurs="0"/>"#
                };
                let xsd = wrap_in_schema(&format!(
                    r#"<xs:element name="r"><xs:complexType mixed="{mixed}"><xs:sequence>{child}</xs:sequence></xs:complexType></xs:element>"#
                ));
                let compiled = crate::support::compile_str_with_options(
                    &xsd,
                    |_| None,
                    &SchemaOptions::default().with_version(version),
                )
                .unwrap();
                for text in [" \t\r\n", "\u{a0}", "\u{2003}", "\u{202f}"] {
                    for cdata in [false, true] {
                        let text_value = if cdata {
                            format!("<![CDATA[{text}]]>")
                        } else {
                            text.to_string()
                        };
                        let xml = if recursive {
                            format!("<r><r>{text_value}</r></r>")
                        } else {
                            format!("<r>{text_value}<a/></r>")
                        };
                        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
                        let result = compiled.validate(&doc).unwrap().into_result();
                        if mixed || text == " \t\r\n" {
                            assert!(result.is_ok(), "{version:?} {xml}: {result:?}");
                        } else {
                            let errors = result.unwrap_err();
                            assert!(
                                errors.iter().any(|error| error.category()
                                    == ValidationErrorCategory::ContentModel)
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn automaton_charges_field_xpath_default_namespace_in_xsd11_content_model() {
    let xsd = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    xmlns:t="urn:t" targetNamespace="urn:t" elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType>
          <xs:choice>
            <xs:element name="item">
              <xs:complexType>
                <xs:sequence>
                  <xs:element name="k" maxOccurs="unbounded">
                    <xs:complexType>
                      <xs:sequence><xs:element name="v" type="xs:string"/></xs:sequence>
                    </xs:complexType>
                  </xs:element>
                </xs:sequence>
              </xs:complexType>
              <xs:unique name="u">
                <xs:selector xpath="t:k"/>
                <xs:field xpath="v" xpathDefaultNamespace="##targetNamespace"/>
              </xs:unique>
            </xs:element>
            <xs:element name="other" type="xs:string"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"###;
    let compiled = compile_str_with_options(
        xsd,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    )
    .unwrap();
    let valid = Document::parse(StringEventReader::from_str(
        r#"<root xmlns="urn:t"><item><k><v>a</v></k><k><v>b</v></k></item></root>"#,
    ))
    .unwrap();
    assert!(compiled.validate(&valid).unwrap().is_valid());
    let dup = Document::parse(StringEventReader::from_str(
        r#"<root xmlns="urn:t"><item><k><v>a</v></k><k><v>a</v></k></item></root>"#,
    ))
    .unwrap();
    let errors = compiled.validate(&dup).unwrap().into_result().unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.message().contains("duplicate value"))
    );
}
