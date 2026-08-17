use crate::support::{compile_str, wrap_in_schema};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::SchemaForStreaming;
#[cfg(all(feature = "serde", feature = "std"))]
use std::io;

#[test]
fn processing_dec11_plain_nil_does_not_change_identity_field_value_spaces() {
    let schema = compile_str(
        wrap_in_schema(
            r#"<xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="a"><xs:complexType><xs:simpleContent><xs:extension base="xs:decimal"><xs:attribute name="nil" type="xs:boolean"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>
            <xs:element name="b"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="nil" type="xs:boolean"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>
            </xs:sequence></xs:complexType><xs:unique name="u"><xs:selector xpath="a|b"/><xs:field xpath="."/></xs:unique></xs:element>"#,
        ),
        |_| None,
    )
    .expect("schema");
    let xml = "<root><a nil='true'>1</a><b nil='true'>1</b></root>";
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).expect("document");
    assert!(schema.validate(&document).expect("assessment").is_valid());
    let generic = crate::tiny_document::TinyDocument::parse(xml);
    assert!(
        schema
            .validate(&generic)
            .expect("generic assessment")
            .is_valid()
    );
}

#[test]
fn processing_dec11_bounded_quantifiers_require_the_closing_brace() {
    for pattern in ["a{2,3", "a{2,3x"] {
        let source = wrap_in_schema(&format!(
            "<xs:element name='r'><xs:simpleType><xs:restriction base='xs:string'><xs:pattern value='{pattern}'/></xs:restriction></xs:simpleType></xs:element>"
        ));
        assert!(compile_str(source, |_| None).is_err(), "{pattern}");
    }
}

#[test]
fn zero_dec11_reported_work_limits_govern_dom_and_streaming_assessments() {
    let source = wrap_in_schema(
        r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:string"><xs:pattern value="[A-Z]{2}-[0-9]{2}"/></xs:restriction></xs:simpleType></xs:element>"#,
    );
    for limit in [0, 64] {
        let schema = compile_str(source.clone(), |_| None)
            .expect("schema")
            .with_max_validation_work(limit);
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str("<r>AB-12</r>")).expect("document");
        assert_eq!(
            schema.validate(&document).is_ok(),
            schema.max_validation_work() != 0
        );
        let schema = SchemaForStreaming::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(&source)).expect("schema document"),
        )
        .expect("compile")
        .into_result()
        .expect("streaming schema")
        .with_max_validation_work(limit);
        assert_eq!(
            schema
                .validate_reader(StringEventReader::from_str("<r>AB-12</r>"))
                .is_ok(),
            schema.max_validation_work() != 0
        );
    }
}

#[test]
fn zero_dec11_unqualified_nil_attributes_do_not_nil_an_element() {
    let schema = compile_str(wrap_in_schema(
        r#"<xs:element name="r" nillable="true"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"><xs:attribute name="nil" type="xs:boolean"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>"#,
    ), |_| None).expect("schema");
    let document =
        ReadOnlyDocument::parse(StringEventReader::from_str("<r nil='true'>content</r>"))
            .expect("document");
    assert!(schema.validate(&document).expect("assessment").is_valid());
    let nilled = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true">content</r>"#,
    ))
    .expect("document");
    assert!(!schema.validate(&nilled).expect("assessment").is_valid());
}

#[test]
fn zero_dec11_attribute_form_default_qualifies_implicit_attribute_uses() {
    let schema = compile_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:forms" xmlns:t="urn:forms" attributeFormDefault="qualified"><xs:element name="r"><xs:complexType><xs:attribute name="value" type="xs:string" use="required"/></xs:complexType></xs:element></xs:schema>"#,
        |_| None,
    ).expect("schema");
    for (xml, expected) in [
        ("<t:r xmlns:t='urn:forms' t:value='yes'/>", true),
        ("<t:r xmlns:t='urn:forms' value='no'/>", false),
    ] {
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).expect("document");
        assert_eq!(
            schema.validate(&document).expect("assessment").is_valid(),
            expected,
            "{xml}"
        );
    }
}

#[test]
fn zero_dec11_overrides_check_original_component_content_across_chameleon_copies() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:a="urn:a" xmlns:b="urn:b"><xs:import namespace="urn:a" schemaLocation="a.xsd"/><xs:import namespace="urn:b" schemaLocation="b.xsd"/><xs:element name="r"><xs:complexType><xs:sequence><xs:element ref="a:n"/><xs:element ref="b:n"/></xs:sequence></xs:complexType></xs:element></xs:schema>"#;
    let a = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:a" targetNamespace="urn:a"><xs:override schemaLocation="base.xsd"><xs:simpleType name="T"><xs:restriction base="xs:string"><xs:enumeration value="a"/></xs:restriction></xs:simpleType></xs:override><xs:element name="n" type="t:T"/></xs:schema>"#;
    let b = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:b" targetNamespace="urn:b"><xs:override schemaLocation="base.xsd"><xs:simpleType name="T"><xs:restriction base="xs:string"><xs:enumeration value="b"/></xs:restriction></xs:simpleType></xs:override><xs:element name="n" type="t:T"/></xs:schema>"#;
    let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T"><xs:restriction base="xs:int"/></xs:simpleType></xs:schema>"#;
    let schema = compile_str(main, |location| match location {
        "a.xsd" => Some(a.into()),
        "b.xsd" => Some(b.into()),
        "base.xsd" => Some(base.into()),
        _ => None,
    })
    .expect("independent namespace overrides");
    for (a, b, expected) in [("a", "b", true), ("1", "2", false), ("b", "a", false)] {
        let xml = format!("<r xmlns:a='urn:a' xmlns:b='urn:b'><a:n>{a}</a:n><b:n>{b}</b:n></r>");
        let document =
            ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).expect("document");
        assert_eq!(
            schema.validate(&document).expect("assessment").is_valid(),
            expected,
            "{xml}"
        );
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn campaign_nilled_elements_ignore_empty_cdata_but_reject_whitespace_cdata() {
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r" type="xs:string" nillable="true"/>"#),
        |_| None,
    )
    .expect("schema");
    for text in ["", " "] {
        let mut doc = Document::parse(StringEventReader::from_str(
            r#"<r xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:nil="true"/>"#,
        ))
        .expect("instance");
        let root = doc.document_element_handle().expect("root").as_node();
        let cdata = doc.create_cdata(text).expect("CDATA").into_handle();
        doc.edit(root)
            .expect("editable root")
            .append_child(cdata)
            .expect("append CDATA");
        let report = schema.validate(&doc).expect("validation");
        assert_eq!(
            report.is_valid(),
            text.is_empty(),
            "{:?}",
            report.findings()
        );
    }
}

#[cfg(feature = "std")]
#[test]
fn campaign_streaming_debug_identifies_sessions_and_sticky_failure_state() {
    let source = ReadOnlyDocument::parse(StringEventReader::from_str(&wrap_in_schema(
        r#"<xs:element name="r" type="xs:string"/>"#,
    )))
    .expect("schema document");
    let schema = SchemaForStreaming::compile(source)
        .expect("compile")
        .into_result()
        .expect("streaming plan");
    let events = schema.validate_events();
    let debug = format!("{events:?}");
    assert!(debug.starts_with("EventValidator {"));
    assert!(debug.contains("failure: None"));
    let mut bytes = schema.byte_validator();
    let debug = format!("{bytes:?}");
    assert!(debug.starts_with("ByteValidator {"));
    assert!(debug.contains("input:"));
    assert!(debug.contains("failure: None"));
    assert!(bytes.push(b"<r></wrong>").is_err());
    let debug = format!("{bytes:?}");
    assert!(debug.contains("input:"));
    assert!(debug.contains("failure: Some("));
    bytes
        .finish()
        .expect_err("the malformed input failure remains sticky when finishing");
}

#[test]
fn campaign_unresolved_idrefs_report_the_full_owner_path() {
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r"><xs:complexType><xs:sequence><xs:element name="group"><xs:complexType><xs:sequence><xs:element name="ref" type="xs:IDREF"/></xs:sequence></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element>"#),
        |_| None,
    )
    .expect("schema");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<r><group><ref>missing</ref></group></r>",
    ))
    .expect("instance");
    let report = schema.validate(&doc).expect("validation");
    assert_eq!(report.findings().len(), 1);
    let finding = &report.findings()[0];
    assert_eq!(finding.path(), Some("/r/group/ref"));
    assert!(finding.message().contains("missing"));
}

#[test]
fn campaign_entities_accept_each_declared_unparsed_entity() {
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r" type="xs:ENTITIES"/>"#),
        |_| None,
    )
    .expect("schema");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<!DOCTYPE r [<!NOTATION image SYSTEM "image"><!ENTITY first SYSTEM "first" NDATA image><!ENTITY second SYSTEM "second" NDATA image>]><r>first second</r>"#,
    ))
    .expect("instance");
    let report = schema.validate(&doc).expect("validation");
    assert!(report.is_valid(), "{:?}", report.findings());
}

#[test]
fn campaign_unqualified_nil_is_an_ordinary_wildcard_attribute() {
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r" nillable="true"><xs:complexType><xs:simpleContent><xs:extension base="xs:string"><xs:anyAttribute processContents="skip"/></xs:extension></xs:simpleContent></xs:complexType></xs:element>"#),
        |_| None,
    )
    .expect("schema");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r nil='true'>text</r>"))
        .expect("instance");
    let report = schema.validate(&doc).expect("validation");
    assert!(report.is_valid(), "{:?}", report.findings());
}

#[test]
fn campaign_equal_length_and_digit_bounds_leave_nonempty_value_spaces() {
    for (base, facets, valid, invalid) in [
        (
            "string",
            r#"<xs:minLength value="2"/><xs:maxLength value="2"/>"#,
            "ab",
            "a",
        ),
        (
            "decimal",
            r#"<xs:totalDigits value="2"/><xs:fractionDigits value="2"/>"#,
            "0.12",
            "0.123",
        ),
    ] {
        let schema = compile_str(
            wrap_in_schema(&format!(
                r#"<xs:element name="r"><xs:simpleType><xs:restriction base="xs:{base}">{facets}</xs:restriction></xs:simpleType></xs:element>"#
            )),
            |_| None,
        )
        .expect("equal bounds are consistent");
        for (value, accepted) in [(valid, true), (invalid, false)] {
            let doc =
                ReadOnlyDocument::parse(StringEventReader::from_str(&format!("<r>{value}</r>")))
                    .expect("instance XML");
            let report = schema.validate(&doc).expect("validation completes");
            assert_eq!(report.is_valid(), accepted, "{base}: {value}");
        }
    }
}

#[cfg(all(feature = "serde", feature = "std"))]
#[test]
fn campaign_report_serialization_propagates_a_failed_struct_start() {
    struct RefuseOutput;
    impl io::Write for RefuseOutput {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("refused output"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let schema = compile_str(
        wrap_in_schema(r#"<xs:element name="r" type="xs:string"/>"#),
        |_| None,
    )
    .expect("schema");
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).expect("instance");
    let report = schema.validate(&doc).expect("validation");
    let mut serializer = serde_json::Serializer::new(RefuseOutput);
    assert!(serde::Serialize::serialize(&report, &mut serializer).is_err());
}
