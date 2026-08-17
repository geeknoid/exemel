//! Tests for the reusable compiled-schema validation API (`Schema::validate_*`).
//!
//! The point of this API is that a schema is compiled **once** and validated against many
//! documents. These tests pin both halves of that contract: that results are identical when a
//! schema is compiled afresh, and that repeated validation neither recompiles nor leaks state
//! between calls.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{ValidateLoadedDocument as _, compile_and_validate};
use core::cell::Cell;
use core::mem;
use exemel::dom::{ReadOnlyDocument, ReadOnlyDocument as Document};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::AssessmentError;
use exemel::xsd::{Schema, SchemaForStreaming};
#[cfg(feature = "std")]
use std::thread;

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Schema>();
};

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="person">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="name" type="xs:string"/>
        <xs:element name="age" type="xs:int"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

const VALID: &str = "<person><name>Ada</name><age>36</age></person>";

const INVALID: &str = "<person><name>Ada</name><age>not-a-number</age></person>";

#[cfg(feature = "std")]
#[test]
fn compiled_schema_validates_concurrently_without_cross_call_state() {
    use std::sync::Arc;

    const PATTERN_XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="codes"><xs:complexType><xs:sequence>
        <xs:element name="code" maxOccurs="unbounded"><xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
          </xs:restriction>
        </xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = Arc::new(crate::support::compile_str(PATTERN_XSD, |_| None).unwrap());
    let cases = [
        ("<codes><code>AB-12</code><code>CD-34</code></codes>", true),
        ("<codes><code>ab-12</code></codes>", false),
        ("<codes><code>ZX-99</code></codes>", true),
        ("<codes><code>AB-1!</code></codes>", false),
        ("<codes><code>AB-12</code><other/></codes>", false),
    ];
    let expected: Vec<_> = cases
        .iter()
        .map(|(xml, _)| {
            schema
                .validate_loaded_document(Document::parse(StringEventReader::from_str(xml)))
                .err()
                .map(|e| e.to_string())
        })
        .collect();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let schema = Arc::clone(&schema);
            let expected = expected.clone();
            thread::spawn(move || {
                for _ in 0..20 {
                    for ((xml, valid), message) in cases.iter().zip(&expected) {
                        let actual = schema
                            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                                xml,
                            )))
                            .err()
                            .map(|e| e.to_string());
                        assert_eq!(actual, *message);
                        assert_eq!(actual.is_none(), *valid);
                    }
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}

#[test]
fn included_schema_compiles_and_invalid_schema_reports_error() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="included.xsd"/>
    </xs:schema>"#;
    let included = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="fromInclude" type="xs:string"/>
    </xs:schema>"#;
    let model = crate::support::compile_str(main, |loc| {
        (loc == "included.xsd").then(|| included.to_string())
    })
    .unwrap();
    model
        .validate_loaded_document(Document::parse(StringEventReader::from_str(
            "<fromInclude/>",
        )))
        .unwrap();

    let err = crate::support::compile_str("<not-schema/>", |_| None).unwrap_err();
    assert!(format!("{err}").contains("schema root is not xs:schema"));
}

/// A schema compiled once validates any number of documents, and each document is judged on its
/// own merits rather than inheriting the previous document's verdict.
#[test]
fn compiled_schema_validates_many_documents() {
    let compiled = crate::support::compile_str(XSD, |_| None).expect("schema compiles");

    for _ in 0..3 {
        assert!(
            compiled
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    VALID
                )))
                .is_ok(),
            "valid document must stay valid across repeated calls"
        );
        assert!(
            compiled
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    INVALID
                )))
                .is_err(),
            "invalid document must stay invalid across repeated calls"
        );
    }
}

/// Errors are not accumulated across calls: validating an invalid document then a valid one must
/// not carry the first document's messages into the second result.
#[test]
fn errors_do_not_leak_between_calls() {
    let compiled = crate::support::compile_str(XSD, |_| None).expect("schema compiles");

    let first = compiled
        .validate_loaded_document(Document::parse(StringEventReader::from_str(INVALID)))
        .expect_err("invalid");
    assert!(matches!(&first, AssessmentError::Processing(errors) if !errors.is_empty()));

    compiled
        .validate_loaded_document(Document::parse(StringEventReader::from_str(VALID)))
        .expect("valid document is ok");

    // And the invalid document reports exactly the same messages the second time around.
    let second = compiled
        .validate_loaded_document(Document::parse(StringEventReader::from_str(INVALID)))
        .expect_err("invalid");
    assert_eq!(
        crate::support::invalid_messages(first),
        crate::support::invalid_messages(second),
        "repeated validation must be deterministic"
    );
}

/// Reused and freshly compiled schemas agree, across a range of schema shapes and for
/// both conforming and non-conforming instances.
#[test]
fn agrees_with_freshly_compiled_schema() {
    const NS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                                   targetNamespace="urn:t" xmlns:t="urn:t"
                                   elementFormDefault="qualified">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="child" type="xs:date" maxOccurs="2"/>
        </xs:sequence><xs:attribute name="id" type="xs:ID" use="required"/></xs:complexType>
      </xs:element>
    </xs:schema>"#;

    const FACETS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Code">
        <xs:restriction base="xs:string">
          <xs:pattern value="[A-Z]{3}"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="code" type="Code"/>
    </xs:schema>"#;

    let cases: &[(&str, &[&str])] = &[
        (XSD, &[VALID, INVALID, "<person/>", "<other/>", ""]),
        (
            NS,
            &[
                r#"<root xmlns="urn:t" id="a"><child>2020-01-01</child></root>"#,
                r#"<root xmlns="urn:t"><child>2020-01-01</child></root>"#,
                r#"<root xmlns="urn:t" id="a"><child>nope</child></root>"#,
            ],
        ),
        (
            FACETS,
            &["<code>ABC</code>", "<code>abc</code>", "<code>ABCD</code>"],
        ),
    ];

    for (xsd, instances) in cases {
        let compiled = crate::support::compile_str(xsd, |_| None).expect("schema compiles");
        for xml in *instances {
            let fresh = crate::support::compile_str(xsd, |_| None)
                .expect("schema compiles")
                .validate_loaded_document(Document::parse(StringEventReader::from_str(xml)));
            let reused = compiled
                .validate_loaded_document(Document::parse(StringEventReader::from_str(xml)));
            match (fresh, reused) {
                (Ok(()), Ok(())) => {}
                (Err(a), Err(b)) => {
                    assert_eq!(
                        mem::discriminant(&a),
                        mem::discriminant(&b),
                        "error kinds differ for {xml}"
                    );
                    match (a, b) {
                        (AssessmentError::Processing(a), AssessmentError::Processing(b)) => {
                            assert_eq!(
                                a.iter().map(ToString::to_string).collect::<Vec<_>>(),
                                b.iter().map(ToString::to_string).collect::<Vec<_>>(),
                                "messages differ for {xml}"
                            );
                        }
                        (a, b) => {
                            assert_eq!(a.to_string(), b.to_string(), "messages differ for {xml}");
                        }
                    }
                }
                (a, b) => panic!("verdicts differ for {xml}: fresh={a:?} reused={b:?}"),
            }
        }
    }
}

/// A malformed schema is rejected when it is **compiled**, not on each validation. This is the one
/// visible behavioural difference between compilation and instance validation.
#[test]
fn faults_surface_at_compile_time() {
    // `dup` is indistinguishable at the point of decision, violating Unique Particle Attribution.
    const UPA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType>
          <xs:choice>
            <xs:element name="dup" type="xs:string"/>
            <xs:element name="dup" type="xs:int"/>
          </xs:choice>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    let compile_err =
        crate::support::compile_str(UPA, |_| None).expect_err("a UPA violation is a schema fault");
    let rendered = compile_err.to_string();
    assert!(
        rendered.contains("Unique Particle Attribution"),
        "compile error should name the constraint, got: {rendered}"
    );

    // A fresh compile rejects the same schema before validating an instance.
    let fresh =
        crate::support::compile_str(UPA, |_| None).expect_err("a fresh compile rejects it too");
    assert!(
        fresh.to_string().contains("Unique Particle Attribution"),
        "fresh compile should report the same constraint, got: {fresh:?}"
    );
}

/// The schema text is read exactly once, no matter how many documents are validated — the property
/// that makes this API worth having. The resolver is used as the observation point.
#[test]
fn is_compiled_only_once() {
    const MAIN: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:include schemaLocation="part.xsd"/>
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    const PART: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="other" type="xs:string"/>
    </xs:schema>"#;

    let calls = Cell::new(0_u32);
    let compiled = crate::support::compile_str(MAIN, |loc| {
        (loc == "part.xsd").then(|| {
            calls.set(calls.get() + 1);
            PART.to_string()
        })
    })
    .expect("schema compiles");

    let after_compile = calls.get();
    assert_eq!(
        after_compile, 1,
        "each schema location must be resolved and parsed exactly once"
    );

    for _ in 0..5 {
        compiled
            .validate_loaded_document(Document::parse(StringEventReader::from_str(
                "<root>x</root>",
            )))
            .expect("valid");
    }

    assert_eq!(
        calls.get(),
        after_compile,
        "validating documents must not re-resolve (and so must not recompile) the schema"
    );
}

/// `validate` accepts a caller-held document, and `validate_psvi` returns type
/// annotations for it.
#[test]
fn validates_caller_held_document_and_reports_psvi() {
    let compiled = crate::support::compile_str(XSD, |_| None).expect("schema compiles");
    let doc = Document::parse(StringEventReader::from_str(VALID)).expect("instance parses");

    compiled
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .expect("valid");

    let psvi = compiled
        .validate_psvi(&doc)
        .expect("assessment completed")
        .into_result()
        .expect("valid, with annotations");
    let root = doc.document_element_handle().expect("has a root");
    assert!(
        psvi.element_type(root).is_some(),
        "the root element must carry a PSVI type annotation"
    );
}

/// A compiled schema validates a document assembled from a configured event reader.
#[test]
fn validates_from_a_reader() {
    let compiled = crate::support::compile_str(XSD, |_| None).expect("schema compiles");

    let mut reader = StringEventReader::from_str(VALID);
    let doc = crate::support::parse_events(&mut reader).expect("instance parses");
    compiled
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .expect("valid");

    let mut bad = StringEventReader::from_str(INVALID);
    let doc = crate::support::parse_events(&mut bad).expect("instance parses");
    compiled
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .expect_err("invalid instance is rejected through the reader path too");

    let mut malformed = StringEventReader::from_str("<person>");
    let err = crate::support::parse_events(&mut malformed)
        .expect_err("reader parse errors are surfaced while building the document");
    assert!(
        !err.to_string().is_empty(),
        "the reader error should retain its parser diagnostic"
    );
}

#[test]
fn compiled_schemas_remain_send_and_sync() {
    fn require_send_sync<T: Send + Sync>() {}
    require_send_sync::<Schema>();
    require_send_sync::<SchemaForStreaming>();
}

#[test]
fn entry_points_reject_empty_documents_non_schemas_and_incomplete_input() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    let empty = Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap();
    let compiled = crate::support::compile_str(schema, |_| None).unwrap();
    assert!(
        compiled
            .validate(&empty)
            .expect("assessment completed")
            .into_result()
            .unwrap_err()
            .to_string()
            .contains("instance has no document element")
    );
    assert!(
        compiled
            .validate_psvi(&empty)
            .expect("assessment completed")
            .into_result()
            .is_err()
    );
    assert!(
        compile_and_validate("<not-schema/>", "<root/>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    assert!(matches!(
        compile_and_validate(schema, "<root>", |_| None),
        Err(crate::support::TestXsdError::Parse(_))
    ));

    let mut reader = StringEventReader::from_str("<root>");
    assert!(crate::support::parse_events(&mut reader).is_err());
}

#[cfg(feature = "xsd")]
#[test]
fn compiles_custom_schema_and_validates_custom_instances() {
    use crate::tiny_document::TinyDocument;

    use exemel::dom::Navigator;

    let schema = TinyDocument::parse(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='value' type='xs:int'/></xs:schema>",
    );
    let schema = Schema::compile(schema).unwrap().into_result().unwrap();
    assert!(
        schema
            .validate(&TinyDocument::parse("<value>42</value>") as &dyn Navigator)
            .unwrap()
            .is_valid()
    );
    assert!(
        !schema
            .validate(&TinyDocument::parse("<value>bad</value>"))
            .unwrap()
            .is_valid()
    );
}

#[test]
fn validation_work_limit_is_reported_and_enforced_by_both_schema_forms() {
    use exemel::xsd::AssessmentError;

    let xsd = crate::support::schema_with_pattern("[A-Z]{2}-[0-9]{2}");
    let schema = crate::support::compile_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(1);
    assert_eq!(schema.max_validation_work(), 1);
    let document = Document::parse(StringEventReader::from_str("<v>AB-12</v>")).unwrap();
    assert!(matches!(
        schema.validate(&document),
        Err(AssessmentError::Processing(_))
    ));
    let streaming = crate::support::compile_streaming_str(&xsd, |_| None)
        .unwrap()
        .with_max_validation_work(1);
    assert_eq!(streaming.max_validation_work(), 1);
    assert!(matches!(
        streaming.validate_reader(StringEventReader::from_str("<v>AB-12</v>")),
        Err(AssessmentError::Processing(_))
    ));
}

#[test]
fn custom_schema_source_with_a_repeated_attribute_is_rejected() {
    use crate::tiny_document::{OwnedExpandedName, OwnedQName, Row, TinyDocument};
    use exemel::dom::SourceDocument;
    use exemel::model::NodeKind;
    use exemel::xsd::CompilationError;

    let mut provider = TinyDocument::parse_provider(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='a' type='xs:string'/></xs:schema>",
    );
    let element = u32::try_from(
        provider
            .rows
            .iter()
            .rposition(|row| row.kind == NodeKind::Element)
            .unwrap(),
    )
    .unwrap();
    let mut repeated = Row::new(NodeKind::Attribute, Some(element));
    repeated.name = Some(OwnedQName {
        prefix: None,
        local: "name".into(),
    });
    repeated.expanded = Some(OwnedExpandedName {
        namespace: None,
        local: "name".into(),
    });
    repeated.value = "b".into();
    provider.append(repeated);
    let error = Schema::compile(SourceDocument::new(provider).unwrap()).unwrap_err();
    assert!(
        matches!(error, CompilationError::Navigator { location: None, .. }),
        "{error:?}"
    );
}
