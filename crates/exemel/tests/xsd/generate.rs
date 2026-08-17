//! Rust code generation from schemas (`exemel::xsd::generate`).
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use exemel::ErrorCategory;
use exemel::dom::{ReadOnlyDocument, ReadOnlyDocument as Document};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::{generate, infer};

#[test]
fn unsupported_only_generation_is_successful_but_incomplete() {
    use exemel::xsd::GenerationIssueKind;

    let doc = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="Code"><xs:restriction base="xs:string"/></xs:simpleType>
          <xs:element name="scalar" type="xs:string"/>
        </xs:schema>"#,
    ))
    .expect("parse schema");
    let generated = generate(&doc).expect("generate");
    assert!(!generated.is_complete());
    assert_eq!(generated.type_names, Vec::<String>::new());
    assert!(!generated.source.contains("pub struct"));
    assert_eq!(generated.issues.len(), 2);
    assert_eq!(
        generated.issues[0].kind,
        GenerationIssueKind::OmittedDeclaration
    );
    assert_eq!(generated.issues[0].declaration.as_deref(), Some("Code"));
    assert_eq!(generated.issues[0].path, "/xs:schema/xs:simpleType[1]");
    assert_eq!(generated.issues[1].declaration.as_deref(), Some("scalar"));
}

#[test]
fn mixed_generation_reports_inner_omissions_and_lossy_types() {
    use exemel::xsd::GenerationIssueKind;

    let doc = Document::parse(StringEventReader::from_str(r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="scalar" type="xs:string"/>
          <xs:element name="record"><xs:complexType><xs:sequence>
            <xs:element name="known" type="xs:string"/>
            <xs:element name="price" type="xs:decimal"/>
            <xs:element ref="scalar"/>
            <xs:choice><xs:element name="alternative" type="xs:string"/></xs:choice>
          </xs:sequence><xs:attribute name="ignored" type="xs:string"/></xs:complexType></xs:element>
        </xs:schema>"#))
    .expect("parse schema");
    let generated = generate(&doc).expect("generate");
    assert!(!generated.is_complete());
    assert_eq!(generated.type_names, ["Record"]);
    assert!(generated.source.contains("pub known: String"));
    assert!(generated.source.contains("pub price: f64"));
    assert!(!generated.source.contains("alternative"));
    assert_eq!(generated.issues.len(), 5);
    for issue in &generated.issues {
        assert_ne!(issue.reason, "");
        assert!(issue.path.starts_with("/xs:schema/"));
    }
    assert!(generated.issues.iter().any(|issue| {
        issue.kind == GenerationIssueKind::LossyType
            && issue.declaration.as_deref() == Some("record")
            && issue.path.ends_with("/xs:element[2]/@type")
    }));
    assert_eq!(
        generated,
        xsd::generate(&doc).expect("deterministic generation")
    );
}

const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="person">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="name" type="xs:string"/>
        <xs:element name="age" type="xs:int"/>
        <xs:element name="active" type="xs:boolean" minOccurs="0"/>
        <xs:element name="tag" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn generates_struct_with_mapped_types() {
    let code = Document::parse(StringEventReader::from_str(SCHEMA))
        .and_then(|doc| generate(&doc))
        .unwrap()
        .source;
    assert!(code.contains("pub struct Person {"), "code was:\n{code}");
    assert!(code.contains("pub name: String,"));
    assert!(code.contains("pub age: i64,"));
    assert!(
        code.contains("pub active: Option<bool>,"),
        "code was:\n{code}"
    );
    assert!(code.contains("pub tag: Vec<String>,"));
    assert!(code.contains("exemel::serialization::ToXmlElement"));
}

#[test]
fn optional_and_repeated_mapping() {
    let code = Document::parse(StringEventReader::from_str(SCHEMA))
        .and_then(|doc| generate(&doc))
        .unwrap()
        .source;
    assert!(code.contains("Option<bool>"));
    assert!(code.contains("Vec<String>"));
}

#[test]
fn type_names_listed() {
    assert_eq!(
        ReadOnlyDocument::parse(StringEventReader::from_str(SCHEMA))
            .and_then(|doc| generate(&doc))
            .unwrap()
            .type_names,
        ["Person"]
    );
}

#[test]
fn type_names_match_generate_output() {
    // A top-level element without an inline complexType/sequence produces no struct or name.
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="scalar" type="xs:string"/>
        <xs:element name="thing">
            <xs:complexType><xs:sequence>
                <xs:element name="a" type="xs:string"/>
            </xs:sequence></xs:complexType>
        </xs:element>
        <xs:element name="other-record">
            <xs:complexType><xs:sequence>
                <xs:element name="b" type="xs:string"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let generated = Document::parse(StringEventReader::from_str(schema))
        .and_then(|doc| generate(&doc))
        .unwrap();
    assert_eq!(generated.type_names, ["Thing", "OtherRecord"]);
    assert!(generated.source.contains("pub struct Thing"));
    assert!(generated.source.contains("pub struct OtherRecord"));
    assert!(
        generated.source.find("pub struct Thing").unwrap()
            < generated.source.find("pub struct OtherRecord").unwrap()
    );
    assert!(!generated.source.contains("Scalar"));
}

#[test]
fn rejects_non_schema_root() {
    let error = Document::parse(StringEventReader::from_str("<notschema/>"))
        .and_then(|doc| generate(&doc))
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert_eq!(error.context(), Some("root is not xs:schema"));
}

const TRICKY: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="my-record">
    <xs:complexType>
      <xs:sequence>
        <xs:annotation/>
        <xs:element type="xs:string"/>
        <xs:element name="first-name" type="xs:string"/>
        <xs:element name="type" type="xs:date"/>
        <xs:element name="count" type="xs:unsignedInt"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn handles_separators_keywords_and_unknown_particles() {
    let code = Document::parse(StringEventReader::from_str(TRICKY))
        .and_then(|doc| generate(&doc))
        .unwrap()
        .source;
    // pascal_case across '-' separator
    assert!(code.contains("pub struct MyRecord {"), "code:\n{code}");
    // sanitize '-' to '_'
    assert!(code.contains("pub first_name: String,"));
    // keyword field gets trailing underscore with a rename to the real name; unknown
    // xs:date maps to String
    assert!(code.contains(r#"#[xml(rename = "type")]"#), "code:\n{code}");
    assert!(code.contains("pub type_: String,"));
    assert!(code.contains("pub count: u64,"));
}

#[test]
fn schema_parsing_reports_errors_before_generation() {
    assert!(
        ReadOnlyDocument::parse(StringEventReader::from_str("<<<not xml"))
            .and_then(|doc| generate(&doc))
            .is_err()
    );
}

#[test]
fn generated_identifiers_are_valid_rust() {
    // Names starting with a digit must not produce invalid Rust identifiers.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="1person"><xs:complexType><xs:sequence><xs:element name="1st-item" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let code = Document::parse(StringEventReader::from_str(xsd))
        .and_then(|doc| generate(&doc))
        .expect("generate")
        .source;
    assert!(code.contains("pub struct _1person"), "{code}");
    assert!(!code.contains(" 1st"), "{code}");

    let empty_name = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name=""><xs:complexType><xs:sequence><xs:element name="field" type="xs:string"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let code = Document::parse(StringEventReader::from_str(empty_name))
        .and_then(|doc| generate(&doc))
        .expect("generate")
        .source;
    assert!(code.contains("pub struct X"), "{code}");
}

#[test]
fn generated_schema_names_cannot_add_rust_tokens() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="safe}&#10;fn injected() {}&#10;pub struct Other">
            <xs:complexType><xs:sequence>
                <xs:element name="bad&quot;)]&#10;fn injected() {}&#10;#[xml(rename = &quot;other"
                            type="xs:string"/>
            </xs:sequence></xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let generated = Document::parse(StringEventReader::from_str(xsd))
        .and_then(|doc| generate(&doc))
        .unwrap();
    let code = &generated.source;
    assert!(code.contains("pub struct Safe_"), "{code}");
    assert!(!code.contains("\nfn injected()"), "{code}");
    assert!(code.contains(r#"bad\""#), "{code}");
    assert!(code.contains("pub bad_"), "{code}");
    assert_eq!(generated.type_names.len(), 1);
    assert!(generated.type_names[0].starts_with("Safe_"));
    assert!(
        generated
            .source
            .contains(&format!("pub struct {} {{", generated.type_names[0]))
    );
}

#[test]
fn is_xsd_requires_both_namespace_and_local_name() {
    let bad_root = r#"<xs:notSchema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#;
    assert!(
        ReadOnlyDocument::parse(StringEventReader::from_str(bad_root))
            .and_then(|doc| generate(&doc))
            .is_err()
    );

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:annotation/>
    </xs:schema>"#;
    let generated = Document::parse(StringEventReader::from_str(xsd))
        .and_then(|doc| generate(&doc))
        .unwrap();
    assert_eq!(generated.type_names, [] as [String; 0]);
    assert!(
        !generated.source.contains("pub struct"),
        "{}",
        generated.source
    );
}

#[test]
fn emit_struct_max_occurs_greater_than_one_yields_vec() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="root">
            <xs:complexType>
                <xs:sequence>
                    <xs:element name="items" type="xs:string" maxOccurs="2"/>
                </xs:sequence>
            </xs:complexType>
        </xs:element>
    </xs:schema>"#;
    let result = Document::parse(StringEventReader::from_str(xsd))
        .and_then(|doc| generate(&doc))
        .unwrap()
        .source;
    assert!(result.contains("Vec<String>"), "{result}");
    assert!(!result.contains("Option<String>"), "{result}");
}

#[test]
fn generation_preserves_exact_structure_and_ignores_foreign_particles() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:f">
      <xs:element name="root-name"><xs:complexType><xs:sequence>
        <f:element name="ignored" type="xs:int"/>
        <xs:element name="plain"/>
        <xs:element name="hyphen-name"/>
        <xs:element name="many" type="xs:double" maxOccurs="2"/>
        <xs:element name="maybe" type="xs:int" minOccurs="0"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    assert_eq!(
        ReadOnlyDocument::parse(StringEventReader::from_str(xsd))
            .and_then(|doc| generate(&doc))
            .unwrap()
            .source,
        concat!(
            "// Generated by exemel. Do not edit by hand.\n\n",
            "#[derive(Debug, Clone, exemel::serialization::ToXmlElement, exemel::serialization::FromXmlElement)]\n",
            "pub struct RootName {\n",
            "    pub plain: String,\n",
            "    #[xml(rename = \"hyphen-name\")]\n",
            "    pub hyphen_name: String,\n",
            "    pub many: Vec<f64>,\n",
            "    pub maybe: Option<i64>,\n",
            "}\n\n",
        )
    );
    assert_eq!(
        ReadOnlyDocument::parse(StringEventReader::from_str("<root/>"))
            .and_then(|doc| generate(&doc))
            .unwrap_err()
            .context(),
        Some("root is not xs:schema")
    );
}

#[test]
fn generation_sanitizes_identifiers_and_inference_rejects_empty_input() {
    let generated = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="1-order.item"><xs:complexType><xs:sequence>
            <xs:element name="type" type="xs:string"/>
            <xs:element name="1bad-name" type="xs:int"/>
            <xs:element name="" type="xs:string"/>
          </xs:sequence></xs:complexType></xs:element>
          <xs:element name="ignored" type="xs:string"/>
        </xs:schema>"#,
    ))
    .and_then(|doc| generate(&doc))
    .unwrap();
    assert_eq!(generated.type_names, ["_1OrderItem"]);
    assert!(generated.source.contains("pub struct _1OrderItem"));
    assert!(generated.source.contains("pub type_: String"));
    assert!(generated.source.contains("pub _1bad_name: i64"));
    assert!(generated.source.contains("pub _: String"));

    let doc = Document::parse(StringEventReader::from_str(
        r#"<root>
          <item id="1">42</item>
          <item>9000000000000</item>
          <flag>true</flag>
          <decimal>1.25</decimal>
          <double>1e2</double>
          <big>170141183460469231731687303715884105728</big>
          <empty attr="x"/>
          <mixed>text<child/>tail</mixed>
          <choice><a/><b/><a/></choice>
        </root>"#,
    ))
    .unwrap();
    let inferred = infer(&doc).unwrap();
    assert!(inferred.contains("name=\"root\""));
    assert!(inferred.contains("type=\"xs:int\""));
    assert!(inferred.contains("type=\"xs:boolean\""));
    assert!(inferred.contains("type=\"xs:decimal\""));
    assert!(inferred.contains("type=\"xs:double\""));
    assert!(inferred.contains("type=\"xs:integer\""));
    assert!(inferred.contains("type=\"xs:string\""));
    assert!(inferred.contains("mixed=\"true\""));
    assert!(inferred.contains("maxOccurs=\"unbounded\""));
    assert!(inferred.contains("use=\"optional\""));
    assert!(
        infer(
            &ReadOnlyDocument::parse(StringEventReader::from_str(
                "<root><n>9000000000000</n></root>"
            ))
            .unwrap()
        )
        .unwrap()
        .contains("type=\"xs:long\"")
    );
    assert!(
        infer(&Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap())
            .is_err()
    );
}

#[test]
fn generation_skips_annotations_and_reports_float_widening() {
    use exemel::xsd::GenerationIssueKind;

    let generated = Document::parse(StringEventReader::from_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="reading"><xs:annotation/><xs:complexType><xs:annotation/><xs:sequence>
            <xs:element name="value" type="xs:float"><xs:annotation/></xs:element>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
    ))
    .and_then(|doc| generate(&doc))
    .unwrap();
    assert_eq!(generated.type_names, ["Reading"]);
    assert!(generated.source.contains("pub value: f64"));
    let [issue] = generated.issues.as_slice() else {
        panic!("only the float field is lossy: {:?}", generated.issues);
    };
    assert_eq!(issue.kind, GenerationIssueKind::LossyType);
    assert_eq!(
        issue.reason,
        "XSD float is widened to f64 without retaining its 32-bit value space"
    );
    assert!(
        issue.path.ends_with("/xs:element[1]/@type"),
        "{}",
        issue.path
    );
    assert_eq!(
        issue.to_string(),
        format!("{}: {}", issue.path, issue.reason)
    );

    assert!(
        generate(&Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap())
            .is_err()
    );
}
