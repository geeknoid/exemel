//! Schema inference from instance documents (`exemel::xsd::infer`).
#![expect(
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::compile_str;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(not(feature = "readwrite-dom"))]
use exemel::dom::ReadOnlyDocument as Document;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::infer;

#[test]
fn inference_rejects_namespaced_roots_instead_of_emitting_unusable_schemas() {
    let doc = Document::parse(StringEventReader::from_str(r#"<r xmlns="urn:example"/>"#)).unwrap();
    let error = infer(&doc).unwrap_err();
    assert!(
        error.to_string().contains("namespaced document element"),
        "{error}"
    );
}

#[test]
fn inferred_schema_validates_its_source_instance() {
    let cases = [
        // Repeated records with typed simple content and attributes.
        r#"<catalog><item id="1"><name>Pen</name><price>1.50</price></item><item id="2"><name>Cup</name><price>3</price></item></catalog>"#,
        // Element with an optional attribute (present on one, absent on another).
        r#"<list><e a="1">x</e><e>y</e></list>"#,
        // Nested structure and boolean/int text.
        r#"<root><flag>true</flag><count>42</count><meta><ok>false</ok></meta></root>"#,
        // Empty and attribute-only elements.
        r#"<doc><empty/><marker kind="star"/></doc>"#,
        // NEL and LINE SEPARATOR are text, not XML whitespace, so the content must be mixed.
        "<root><c/>&#x85;&#x2028;</root>",
    ];
    for xml in cases {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let xsd = infer(&doc).unwrap();
        assert!(
            crate::support::compile_and_validate(&xsd, xml, |_| None).is_ok(),
            "inferred schema did not validate its source\n--- xsd ---\n{xsd}\n--- xml ---\n{xml}\n--- errors ---\n{:?}",
            crate::support::compile_and_validate(&xsd, xml, |_| None).err()
        );
    }
}

#[test]
fn inference_merges_unqualified_elements_below_foreign_wrappers() {
    for xml in [
        r#"<root xmlns:f="urn:foreign"><f:wrapper><c><b y="42"/></c><b y="7"/></f:wrapper><item><b/></item></root>"#,
        r#"<root xmlns:f="urn:foreign"><item><b/></item><f:wrapper><c><b y="42"/></c><b y="7"/></f:wrapper></root>"#,
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let draft = infer(&doc).unwrap();
        assert!(
            draft.contains(r#"<xs:attribute name="y" type="xs:int" use="optional"/>"#),
            "{draft}"
        );
        assert!(!draft.contains(r#"<xs:element name="wrapper""#), "{draft}");
        assert!(!draft.contains(r#"<xs:element name="c""#), "{draft}");
        let schema = compile_str(&draft, |_| None).unwrap();
        assert!(schema.validate(&doc).unwrap().is_valid(), "{draft}");
        let invalid = Document::parse(StringEventReader::from_str(
            "<root><item><b y='not-an-int'/></item></root>",
        ))
        .unwrap();
        assert!(!schema.validate(&invalid).unwrap().is_valid());
        #[cfg(feature = "readonly-dom")]
        {
            let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
            assert_eq!(infer(&read_only).unwrap(), draft);
            assert!(schema.validate(&read_only).unwrap().is_valid());
        }
    }
}

#[test]
fn inference_prunes_unused_globals_but_keeps_hidden_transitive_child_dependencies() {
    let xml = r#"<root xmlns:f="urn:foreign">
      <f:wrapper><unused><leaf/></unused><b><c><d>42</d></c></b><f:d>text</f:d></f:wrapper>
      <item><b/></item>
    </root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let draft = infer(&doc).unwrap();
    for name in ["unused", "leaf", "wrapper"] {
        assert!(
            !draft.contains(&format!(r#"<xs:element name="{name}""#)),
            "{draft}"
        );
    }
    for name in ["root", "item", "b", "c"] {
        assert!(
            draft.contains(&format!(r#"<xs:element name="{name}""#)),
            "{draft}"
        );
    }
    assert!(
        draft.contains(r#"<xs:element name="d" type="xs:int"/>"#),
        "{draft}"
    );
    let schema = compile_str(&draft, |_| None).unwrap();
    assert!(schema.validate(&doc).unwrap().is_valid(), "{draft}");
    let invalid = Document::parse(StringEventReader::from_str(
        "<root><item><b><c><d>not-an-int</d></c></b></item></root>",
    ))
    .unwrap();
    assert!(!schema.validate(&invalid).unwrap().is_valid());
    #[cfg(feature = "readonly-dom")]
    {
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
        assert_eq!(infer(&read_only).unwrap(), draft);
        assert!(schema.validate(&read_only).unwrap().is_valid());
    }
}

#[test]
fn inference_merges_types_across_foreign_wrappers_without_merging_foreign_names() {
    for (xml, expected_type) in [
        (
            r#"<root xmlns:f="urn:foreign"><f:wrapper><b>text</b></f:wrapper><item><b>7</b></item></root>"#,
            "string",
        ),
        (
            r#"<root xmlns:f="urn:foreign"><f:b>text</f:b><item><b>7</b></item></root>"#,
            "int",
        ),
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let draft = infer(&doc).unwrap();
        assert!(
            draft.contains(&format!(
                r#"<xs:element name="b" type="xs:{expected_type}"/>"#
            )),
            "{draft}"
        );
        assert!(
            compile_str(&draft, |_| None)
                .unwrap()
                .validate(&doc)
                .unwrap()
                .is_valid()
        );
    }
}

#[test]
fn inferred_schema_narrows_simple_types() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<r><n>7</n><f>1.5</f><b>true</b><s>hello</s></r>"#,
    ))
    .unwrap();
    let xsd = infer(&doc).unwrap();
    assert!(
        xsd.contains(r#"<xs:element name="n" type="xs:int"/>"#),
        "{xsd}"
    );
    assert!(
        xsd.contains(r#"<xs:element name="f" type="xs:decimal"/>"#),
        "{xsd}"
    );
    assert!(
        xsd.contains(r#"<xs:element name="b" type="xs:boolean"/>"#),
        "{xsd}"
    );
    assert!(
        xsd.contains(r#"<xs:element name="s" type="xs:string"/>"#),
        "{xsd}"
    );
}

fn infer_xml(xml: &str) -> exemel::Result<String> {
    infer(&Document::parse(StringEventReader::from_str(xml))?)
}

#[cfg(feature = "readonly-dom")]
#[test]
fn inference_accepts_both_navigator_stores() {
    let xml = r#"<root xmlns:p="urn:p" p:attr="x"><item>42</item><p:other/></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(infer(&doc).unwrap(), infer(&read_only).unwrap());
}

#[test]
fn whitespace_only_cdata_infers_a_string_value_space() {
    let xsd = infer_xml("<root><![CDATA[ \t\n ]]></root>").unwrap();
    assert!(xsd.contains(r#"name="root" type="xs:string""#), "{xsd}");
}

#[test]
fn collect_count_accumulates_with_addition_not_multiplication() {
    let xsd = infer_xml(r#"<root><item a="x"/><item a="y"/></root>"#).unwrap();
    assert!(xsd.contains("use=\"required\""), "{xsd}");
}

#[test]
fn collect_attr_present_accumulates_with_addition_not_multiplication() {
    let xsd = infer_xml(r#"<root b="hello"/>"#).unwrap();
    assert!(xsd.contains("use=\"required\""), "{xsd}");
}

#[test]
fn collect_mixed_flag_requires_both_children_and_text() {
    let xsd = infer_xml(r"<root><child/></root>").unwrap();
    assert!(!xsd.contains("mixed=\"true\""), "{xsd}");
}

#[test]
fn emit_content_model_uses_choice_when_child_sequences_differ() {
    let xsd =
        infer_xml(r"<root><parent><a/><b/></parent><parent><b/><a/></parent></root>").unwrap();
    assert!(xsd.contains("xs:choice"), "{xsd}");
    assert!(!xsd.contains("xs:sequence"), "{xsd}");

    let shorter =
        infer_xml(r"<root><parent><a/><b/></parent><parent><a/></parent></root>").unwrap();
    assert!(shorter.contains("xs:choice"), "{shorter}");
    assert!(!shorter.contains("xs:sequence"), "{shorter}");
    let doc = Document::parse(StringEventReader::from_str(
        r"<root><parent><a/><b/></parent><parent><a/></parent></root>",
    ))
    .unwrap();
    assert!(
        compile_str(&shorter, |_| None)
            .unwrap()
            .validate(&doc)
            .unwrap()
            .is_valid()
    );
}

#[test]
fn emit_content_model_uses_sequence_when_child_sequences_same() {
    let xsd =
        infer_xml(r"<root><parent><a/><b/></parent><parent><a/><b/></parent></root>").unwrap();
    assert!(xsd.contains("xs:sequence"), "{xsd}");
}

#[test]
fn emit_content_model_uses_choice_when_first_seq_has_duplicate() {
    let xsd = infer_xml(r"<root><parent><a/><a/></parent></root>").unwrap();
    assert!(xsd.contains("xs:choice"), "{xsd}");
}

#[test]
fn inference_preserves_mixed_text_and_schema_indentation() {
    let xsd = infer_xml("<root><child/>text</root>").expect("inference");
    assert!(xsd.contains(r#"<xs:complexType mixed="true">"#), "{xsd}");
    assert!(
        xsd.contains("      <xs:sequence>"),
        "content-model indentation is part of stable generated output: {xsd}"
    );
}

#[test]
fn empty_element_with_attributes_indents_its_attribute_declarations() {
    let xsd = infer_xml(r#"<root><child a="1"/></root>"#).expect("inference");
    assert!(
        xsd.contains("\n      <xs:attribute name=\"a\" type=\"xs:int\" use=\"required\"/>\n"),
        "{xsd}"
    );
}

#[test]
fn only_namespaced_children_produce_a_wildcard_only_content_model() {
    let xsd = infer_xml(r#"<root xmlns:p="urn:p"><p:child/></root>"#).expect("inference");
    assert!(xsd.contains("      <xs:sequence>\n"), "{xsd}");
    assert!(
        xsd.contains("<xs:any namespace=\"##other\" processContents=\"lax\""),
        "{xsd}"
    );
    assert!(!xsd.contains("<xs:element ref="), "{xsd}");
}

#[test]
fn text_and_children_in_different_occurrences_yield_mixed_content() {
    let xsd = infer_xml("<root><e><c/></e><e>text</e></root>").expect("inference");
    assert!(xsd.contains(r#"<xs:complexType mixed="true">"#), "{xsd}");
    let plain = infer_xml("<root><e><c/></e></root>").expect("inference");
    assert!(!plain.contains(r#"mixed="true""#), "{plain}");
}

#[test]
fn inference_preserves_empty_mixed_optional_and_foreign_shapes() {
    assert_eq!(
        infer_xml("<root/>").unwrap(),
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\n",
            "  <xs:element name=\"root\"><xs:complexType/></xs:element>\n",
            "</xs:schema>\n",
        )
    );
    let with_attr = infer_xml(r#"<root id="7">1.5</root>"#).unwrap();
    assert!(with_attr.contains("        <xs:extension base=\"xs:decimal\">"));
    assert!(with_attr.lines().any(|line| {
        line == "          <xs:attribute name=\"id\" type=\"xs:int\" use=\"required\"/>"
    }));
    assert!(!with_attr.contains("xs:anyAttribute"));

    let complex_attr = infer_xml(r#"<root id="7"><child/></root>"#).unwrap();
    assert!(complex_attr.lines().any(|line| {
        line == "      <xs:attribute name=\"id\" type=\"xs:int\" use=\"required\"/>"
    }));
    assert!(!complex_attr.contains("xs:anyAttribute"));

    let formatted = infer_xml("<root>\n  <child/>\n</root>").unwrap();
    assert!(!formatted.contains("mixed=\"true\""));
    let required = infer_xml("<root><a/><b/></root>").unwrap();
    assert!(required.contains("      <xs:sequence>"));
    assert!(!required.contains("<xs:sequence minOccurs=\"0\">"));
    let repeated = infer_xml("<root><a/><a/></root>").unwrap();
    assert!(repeated.contains("<xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">"));
    assert!(!repeated.contains("<xs:any namespace=\"##other\""));
    let foreign = infer_xml(r#"<root xmlns:f="urn:f"><f:a/></root>"#).unwrap();
    assert!(foreign.contains(
        "<xs:any namespace=\"##other\" processContents=\"lax\" minOccurs=\"0\" maxOccurs=\"unbounded\"/>"
    ));
}

#[test]
fn inference_requires_every_observation_to_fit_the_selected_type() {
    let cases = [
        (
            "<root><v>true</v><v>other</v></root>",
            r#"<xs:element name="v" type="xs:string"/>"#,
        ),
        (
            "<root><v>1</v><v>true</v></root>",
            r#"<xs:element name="v" type="xs:boolean"/>"#,
        ),
        (
            "<root><v>0</v><v>false</v></root>",
            r#"<xs:element name="v" type="xs:boolean"/>"#,
        ),
        (
            "<root><v>1</v><v>2147483648</v></root>",
            r#"<xs:element name="v" type="xs:long"/>"#,
        ),
        (
            "<root><v>1.5</v></root>",
            r#"<xs:element name="v" type="xs:decimal"/>"#,
        ),
    ];
    for (xml, expected) in cases {
        let inferred = infer_xml(xml).unwrap();
        assert!(inferred.contains(expected), "{inferred}");
    }
}

#[test]
fn inference_observes_complete_xml_lexical_values() {
    for value in [
        "true<!--split-->false",
        "1<![CDATA[.]]>2",
        "tr<![CDATA[ue]]>",
        "inf",
        "-inf",
        "infinity",
        "NaN",
        "INF",
        "+INF",
        "-INF",
        "1e2",
        "\u{a0}2\u{a0}",
        "++1",
        "+-1",
    ] {
        let doc =
            Document::parse(StringEventReader::from_str(&(format!("<r>{value}</r>")))).unwrap();
        let draft = infer(&doc).unwrap();
        compile_str(&draft, |_| None)
            .unwrap()
            .validate(&doc)
            .expect("assessment completed")
            .into_result()
            .unwrap();
    }
}

#[test]
fn inference_preserves_signed_attribute_lexical_values() {
    for (value, expected_type) in [
        ("++1", "string"),
        ("+-1", "string"),
        ("+1", "int"),
        ("-1", "int"),
        ("2147483648", "long"),
    ] {
        let xml = format!(r#"<r a="{value}"/>"#);
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let draft = infer(&doc).unwrap();
        assert!(
            draft.contains(&format!(r#"type="xs:{expected_type}""#)),
            "{draft}"
        );
        compile_str(&draft, |_| None)
            .unwrap()
            .validate(&doc)
            .unwrap()
            .into_result()
            .unwrap();
    }
}
