#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]
//! Streaming XSD validation parity and bounded-memory regression checks.

use crate::support::ValidateLoadedDocument as _;
use crate::xsd_reader::ValidateReader as _;
use exemel::ErrorCategory;
use exemel::dom::ReadOnlyDocument;
use exemel::model::{DoctypeInfo, EventKind, XmlEvent, XmlName, XmlText};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::{EventReader, IoEventReader, StringEventReader};
use exemel::xsd::{self, AssessmentError, SchemaForStreaming, ValidationErrorKind};
use std::io::{self, Read};
use std::vec;

/// The verdict and the sorted (category, path) findings of one validation. A parse failure is one
/// verdict whatever its message.
type Outcome = Result<Vec<(String, Option<String>)>, &'static str>;

type Findings = &'static [(&'static str, Option<&'static str>)];

/// Inputs on which streaming and DOM findings differ, with the exact streaming and DOM findings.
const KNOWN_DIVERGENCES: &[(&str, Findings, Findings)] = &[];

fn outcome(result: Result<(), AssessmentError>) -> Outcome {
    match result {
        Ok(()) => Ok(Vec::new()),
        Err(AssessmentError::Parse(_)) => Err("parse failure"),
        Err(AssessmentError::Processing(errors)) => {
            let mut findings: Vec<_> = errors
                .iter()
                .map(|error| {
                    (
                        format!("{:?}", error.category()),
                        error.path().map(str::to_owned),
                    )
                })
                .collect();
            findings.sort();
            Ok(findings)
        }
        Err(other) => panic!("unexpected assessment error: {other}"),
    }
}

fn has_findings(outcome: &Outcome, expected: Findings) -> bool {
    outcome.as_ref().is_ok_and(|findings| {
        findings
            .iter()
            .map(|(category, path)| (category.as_str(), path.as_deref()))
            .eq(expected.iter().copied())
    })
}

/// Asserts that byte-fed streaming validation and DOM validation reach the same verdict with the
/// same (category, path) findings, apart from the exact [`KNOWN_DIVERGENCES`].
#[track_caller]
fn assert_stream_agrees(model: &xsd::Schema, prepared: &SchemaForStreaming, xml: &str) {
    let dom = outcome(
        model.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml))),
    );
    let mut validator = prepared.byte_validator();
    let streamed = outcome(match validator.push(xml.as_bytes()) {
        Ok(()) => validator
            .finish()
            .and_then(|report| report.into_result().map_err(AssessmentError::Processing)),
        Err(error) => Err(error),
    });
    let known = KNOWN_DIVERGENCES
        .iter()
        .any(|&(input, streaming, document)| {
            input == xml && has_findings(&streamed, streaming) && has_findings(&dom, document)
        });
    if !known {
        assert_eq!(streamed, dom, "streaming and DOM findings differ for {xml}");
    }
}

fn streaming_diagnostics(error: &xsd::CompilationError) -> &[xsd::ValidationError] {
    let xsd::CompilationError::Streaming(errors) = error else {
        panic!("expected streaming support findings, got {error}");
    };
    errors.as_slice()
}

const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="data"><xs:complexType>
    <xs:sequence>
      <xs:element name="code" minOccurs="1" maxOccurs="unbounded">
        <xs:simpleType><xs:restriction base="xs:string">
          <xs:pattern value="[A-Z]{2}-[0-9]{2}"/>
          <xs:length value="5"/>
        </xs:restriction></xs:simpleType>
      </xs:element>
      <xs:element name="end" minOccurs="0" type="xs:int"/>
    </xs:sequence>
    <xs:attribute name="batch" type="xs:integer" use="required"/>
  </xs:complexType></xs:element>
</xs:schema>"#;

#[test]
fn streaming_xsi_hints_and_dynamic_controls_have_distinct_outcomes() {
    let schema = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    for (attribute, unsupported) in [
        ("xsi:schemaLocation='urn:test test.xsd'", false),
        ("xsi:noNamespaceSchemaLocation='test.xsd'", false),
        ("xsi:type='Missing'", true),
        ("xsi:nil='false'", true),
        ("xsi:nil='true'", true),
    ] {
        let xml =
            format!("<data xmlns:xsi='{xsi}' batch='1' {attribute}><code>AA-01</code></data>");
        let reader = schema.validate_reader(StringEventReader::from_str(&xml));
        if unsupported {
            let AssessmentError::Processing(errors) = reader.unwrap_err() else {
                panic!("processing error")
            };
            assert!(errors.iter().any(|error| {
                error.category() == xsd::ValidationErrorCategory::UnsupportedFeature
            }));
        } else {
            assert!(reader.unwrap().is_valid());
        }
        for chunk_size in [1, xml.len()] {
            let mut bytes = schema.byte_validator();
            let pushed = xml
                .as_bytes()
                .chunks(chunk_size)
                .try_for_each(|chunk| bytes.push(chunk));
            let result = pushed.and_then(|()| bytes.finish());
            if unsupported {
                let AssessmentError::Processing(errors) = result.unwrap_err() else {
                    panic!("processing error")
                };
                assert!(errors.iter().any(|error| {
                    error.category() == xsd::ValidationErrorCategory::UnsupportedFeature
                }));
            } else {
                assert!(result.unwrap().is_valid());
            }
        }
    }
    // Unsupported controls remain operational errors after an earlier validity finding.
    let xml = format!("<data xmlns:xsi='{xsi}'><code xsi:nil='false'>AA-01</code></data>");
    schema
        .validate_reader(StringEventReader::from_str(&xml))
        .unwrap_err();
}

#[test]
fn streaming_element_only_content_accepts_only_xml_whitespace() {
    let schema = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    for (text, valid) in [
        (" \t\r\n", true),
        ("&#xA0;", false),
        ("&#x2003;", false),
        ("&#x85;", false),
    ] {
        let xml = format!("<data batch='1'><code>AA-01</code>{text}</data>");
        assert_eq!(
            schema
                .validate_reader(StringEventReader::from_str(&xml))
                .unwrap()
                .is_valid(),
            valid,
            "{text}"
        );
        let mut bytes = schema.byte_validator();
        for byte in xml.as_bytes().chunks(1) {
            bytes.push(byte).unwrap();
        }
        assert_eq!(bytes.finish().unwrap().is_valid(), valid, "{text}");
    }
}

#[test]
fn validation_work_is_shared_across_streaming_pushes_and_reset_with_workspaces() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:string" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let xml = format!("<root>{}</root>", "<item>ok</item>".repeat(100));
    let mut workspace = xsd::ValidationWorkspace::default();
    for (limit, succeeds) in [(80, false), (10_000, true)] {
        let schema = crate::support::compile_streaming_str(source, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        for _ in 0..2 {
            let mut reader = StringEventReader::from_str(&xml);
            let mut validation = schema.validate_events_with_workspace(&mut workspace);
            let mut failure = None;
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                if let Err(error) = validation.push(&event) {
                    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                    assert_eq!(
                        validation.push(&event).unwrap_err().to_string(),
                        error.to_string()
                    );
                    failure = Some(error.to_string());
                    break;
                }
            }
            assert_eq!(failure.is_none(), succeeds);
            match failure {
                Some(error) => assert_eq!(validation.finish().unwrap_err().to_string(), error),
                None => assert!(validation.finish().unwrap().is_valid()),
            }
        }
        let mut validation = schema.byte_validator_with_workspace(&mut workspace);
        let mut failure = None;
        for byte in xml.as_bytes().chunks(1) {
            if let Err(error) = validation.push(byte) {
                assert_eq!(error.category(), ErrorCategory::ResourceLimit);
                assert_eq!(
                    validation.push(b"").unwrap_err().to_string(),
                    error.to_string()
                );
                failure = Some(error.to_string());
                break;
            }
        }
        assert_eq!(failure.is_none(), succeeds);
        match failure {
            Some(error) => assert_eq!(validation.finish().unwrap_err().to_string(), error),
            None => assert!(validation.finish().unwrap().is_valid()),
        }
    }
}

#[test]
fn validation_work_charges_each_event_and_every_attribute_and_text_byte() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType>
        <xs:sequence>
          <xs:element name="item"><xs:complexType>
            <xs:attribute name="code" type="xs:string"/>
          </xs:complexType></xs:element>
          <xs:element name="name" type="xs:string"/>
        </xs:sequence>
        <xs:attribute name="a" type="xs:string"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let xml = r#"<root a="xyz"><item code="hello"/><name>text</name></root>"#;
    // A start tag costs 1 plus 1 and the value length per attribute, text costs its length plus
    // 1, and every other event costs 1. Neither the schema nor the input needs pattern or
    // content-model backtracking work.
    let charge = [
        1,                       // start of document
        1 + (1 + "xyz".len()),   // <root a="xyz">
        1 + (1 + "hello".len()), // <item code="hello">
        1,                       // </item>
        1,                       // <name>
        "text".len() + 1,        // text
        1,                       // </name>
        1,                       // </root>
        1,                       // end of document
    ]
    .iter()
    .sum::<usize>();
    let error = crate::work_budget::assert_exact_work_limit(charge as u64, |limit| {
        let schema = crate::support::compile_streaming_str(source, |_| None)
            .unwrap()
            .with_max_validation_work(limit);
        let mut reader = StringEventReader::from_str(xml);
        let mut validation = schema.validate_events();
        while let Some(event) = reader.next_event() {
            validation.push(&event.unwrap())?;
        }
        validation
            .finish()
            .map(|report| assert!(report.is_valid(), "{report:?}"))
    });
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn long_text_release_preserves_validation_of_following_siblings() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:simpleType>
          <xs:restriction base="xs:string">
            <xs:minLength value="2"/><xs:maxLength value="8192"/>
          </xs:restriction>
        </xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (last, valid) in [("ok", true), ("x", false)] {
        let xml = format!(
            "<root><item>{}</item><item>{last}</item></root>",
            "x".repeat(8192)
        );
        assert_stream_agrees(&model, &prepared, &xml);
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    &xml
                )))
                .is_ok(),
            valid
        );
        assert_eq!(
            prepared
                .collect_reader(&mut StringEventReader::from_str(&xml))
                .is_ok(),
            valid
        );
        let mut validator = prepared.byte_validator();
        for chunk in xml.as_bytes().chunks(4093) {
            validator.push(chunk).unwrap();
        }
        assert_eq!(validator.finish().unwrap().is_valid(), valid);
    }
}

#[test]
fn simple_identity_targets_preserve_missing_field_rules_in_mixed_tuples() {
    for (constraint, valid) in [("unique", true), ("key", false)] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="root"><xs:complexType><xs:sequence>
                <xs:element name="item" type="xs:string" maxOccurs="unbounded"/>
              </xs:sequence></xs:complexType>
              <xs:{constraint} name="values"><xs:selector xpath="item"/>
                <xs:field xpath="."/><xs:field xpath="@absent"/>
              </xs:{constraint}>
              </xs:element>
            </xs:schema>"#
        );
        let model = crate::support::compile_str(&schema, |_| None).unwrap();
        let prepared = crate::support::compile_streaming_str(&schema, |_| None).unwrap();
        let xml = "<root><item>same</item><item>same</item></root>";
        assert_stream_agrees(&model, &prepared, xml);
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid
        );
        let result = prepared.collect_reader(&mut StringEventReader::from_str(xml));
        if valid {
            result.unwrap();
        } else {
            let AssessmentError::Processing(error) = result.unwrap_err() else {
                panic!("a missing key field must produce a validation finding");
            };
            assert!(
                error
                    .to_string()
                    .contains("key 'values' is missing a field value")
            );
            assert_eq!(error.as_slice()[0].path(), Some("/root"));
        }
    }
}

#[test]
fn caller_fed_validation_accepts_single_pushes_above_the_source_chunk_boundary() {
    let schema = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let row = "<code>AB-12</code>";
    let envelope = "<data batch='1'></data>".len();
    let repeats = (128 * 1024 - envelope) / row.len() + 1;
    let xml = format!("<data batch='1'>{}</data>", row.repeat(repeats));
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    for input in [xml.as_bytes(), utf16.as_slice()] {
        assert!(input.len() > 128 * 1024);
        for chunk_size in [input.len(), 8191] {
            let mut validator = schema.byte_validator();
            for chunk in input.chunks(chunk_size) {
                validator.push(chunk).unwrap();
            }
            assert!(validator.finish().unwrap().is_valid());
        }
    }
}

const IDENTITY_SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="root"><xs:complexType><xs:sequence>
    <xs:element name="section" maxOccurs="unbounded">
      <xs:complexType><xs:sequence>
        <xs:element name="link" minOccurs="0" maxOccurs="unbounded">
          <xs:complexType><xs:attribute name="code" type="xs:int"/></xs:complexType>
        </xs:element>
        <xs:element name="item" minOccurs="0" maxOccurs="unbounded">
          <xs:complexType><xs:attribute name="code" type="xs:decimal"/>
            <xs:attribute name="label" type="xs:string"/></xs:complexType>
        </xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="itemKey"><xs:selector xpath="./item"/><xs:field xpath="@code"/></xs:key>
      <xs:unique name="itemLabel"><xs:selector xpath="item"/><xs:field xpath="@label"/></xs:unique>
      <xs:keyref name="itemLink" refer="itemKey">
        <xs:selector xpath="link"/><xs:field xpath="./@code"/>
      </xs:keyref>
    </xs:element>
  </xs:sequence></xs:complexType></xs:element>
</xs:schema>"#;

#[test]
fn prepared_schema_for_streaming_reuses_preflight_with_fresh_instance_state() {
    let prepared: SchemaForStreaming =
        crate::support::compile_streaming_str(IDENTITY_SCHEMA, |_| None).unwrap();
    assert!(format!("{prepared:?}").contains("SchemaForStreaming"));

    for (xml, valid) in [
        (
            r#"<root><section><item code="1" label="A"/></section></root>"#,
            true,
        ),
        (
            r#"<root><section><link code="2"/><item code="1" label="A"/></section></root>"#,
            false,
        ),
        (
            r#"<root><section><link code="1"/><item code="1" label="B"/></section></root>"#,
            true,
        ),
    ] {
        let actual = prepared.collect_reader(&mut StringEventReader::from_str(xml));
        let convenience = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
        assert_eq!(
            actual.is_ok(),
            convenience.is_ok(),
            "{xml}: {convenience:?}"
        );
    }
    assert!(matches!(
        prepared.collect_reader(&mut StringEventReader::from_str("<root>")),
        Err(AssessmentError::Parse(_))
    ));
}

#[test]
fn caller_fed_validation_matches_pull_reader_across_text_chunk_boundaries() {
    let prepared = crate::support::compile_streaming_str(IDENTITY_SCHEMA, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<root><section><link code="1"/><item code="1.0" label="é"/></section></root>"#,
            true,
        ),
        (
            r#"<root><section><link code="2"/><item code="1" label="A"/></section></root>"#,
            false,
        ),
        (
            r#"<root><section><item code="1" label="A"/><item code="01" label="B"/></section></root>"#,
            false,
        ),
    ] {
        let expected = prepared.collect_reader(&mut StringEventReader::from_str(xml));
        assert_eq!(expected.is_ok(), valid, "{expected:?}");
        for chunk_size in [1, 2, 7, xml.len()] {
            let mut validator = prepared.byte_validator();
            let mut actual = Ok(());
            for chunk in xml.as_bytes().chunks(chunk_size) {
                actual = validator.push(chunk);
                if actual.is_err() {
                    break;
                }
            }
            if actual.is_ok() {
                actual = validator
                    .finish()
                    .and_then(|report| report.into_result().map_err(AssessmentError::Processing));
            }
            assert_eq!(
                actual.is_ok(),
                expected.is_ok(),
                "{xml} at {chunk_size}: {actual:?}"
            );
            if let (
                Err(AssessmentError::Processing(actual)),
                Err(AssessmentError::Processing(expected)),
            ) = (&actual, &expected)
            {
                assert_eq!(actual.to_string(), expected.to_string());
            }
        }
    }
}

#[test]
fn caller_fed_validation_reports_early_errors_and_incomplete_input() {
    let prepared = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();

    let mut invalid = prepared.byte_validator();
    invalid.push(r#"<data batch="1"><wrong/>"#).unwrap();
    invalid.push("</data>").unwrap();
    let report = invalid.finish().unwrap();
    assert!(!report.is_valid());
    assert_ne!(report.findings(), []);

    let mut malformed = prepared.byte_validator();
    let original = malformed
        .push(r#"<data batch="1"><code></data>"#)
        .unwrap_err();
    let repeated = malformed.push("ignored").unwrap_err();
    let finished = malformed.finish().unwrap_err();
    for error in [repeated, finished] {
        let (AssessmentError::Parse(actual), AssessmentError::Parse(expected)) =
            (&error, &original)
        else {
            panic!("terminal parse failure changed: {error:?}");
        };
        assert_eq!(actual.position(), expected.position());
        assert_eq!(actual.to_string(), expected.to_string());
    }

    let mut truncated = prepared.byte_validator();
    truncated.push(r#"<data batch="1"><code>AB-"#).unwrap();
    assert!(matches!(truncated.finish(), Err(AssessmentError::Parse(_))));

    let mut missing_child = prepared.byte_validator();
    missing_child.push(r#"<data batch="1">"#).unwrap();
    missing_child.push("</data>").unwrap();
    assert!(!missing_child.finish().unwrap().is_valid());
}

#[test]
fn caller_fed_validation_honors_reader_limits() {
    let streamable = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let xml = r#"<data batch="1"><code>AB-12</code></data>"#;
    let mut unrestricted = streamable.byte_validator();
    unrestricted.push(xml).unwrap();
    assert!(unrestricted.finish().unwrap().is_valid());

    let mut bounded = streamable
        .byte_validator_with_options(&ReaderOptions::default().with_max_depth(1))
        .expect("compatible reader options");
    let original = bounded.push(xml).unwrap_err();
    let AssessmentError::Parse(error) = &original else {
        panic!("expected parser limit error, got {original:?}");
    };
    assert!(error.is_depth_limit_exceeded());
    assert_eq!(
        bounded.push("ignored").unwrap_err().to_string(),
        original.to_string()
    );
    assert_eq!(
        bounded.finish().unwrap_err().to_string(),
        original.to_string()
    );
}

fn utf16_bytes(text: &str, little_endian: bool, bom: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    if bom {
        bytes.extend(if little_endian {
            [0xff, 0xfe]
        } else {
            [0xfe, 0xff]
        });
    }
    for unit in text.encode_utf16() {
        bytes.extend(if little_endian {
            unit.to_le_bytes()
        } else {
            unit.to_be_bytes()
        });
    }
    bytes
}

#[test]
fn caller_fed_validation_decodes_xml_encodings_at_arbitrary_byte_boundaries() {
    let streamable = crate::support::compile_streaming_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="n"><xs:simpleType><xs:restriction base="xs:string">
            <xs:enumeration value="caf&#xE9;&#x1F600;"/>
            <xs:enumeration value="caf&#xE9;&#x20AC;"/>
            <xs:enumeration value="caf&#xE9;"/>
          </xs:restriction></xs:simpleType></xs:element>
        </xs:schema>"#,
        |_| None,
    )
    .unwrap();
    let text = "<n>caf\u{e9}\u{1f600}</n>";
    let mut sources = vec![text.as_bytes().to_vec()];
    let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
    utf8_bom.extend_from_slice(text.as_bytes());
    sources.push(utf8_bom);
    for little_endian in [true, false] {
        for bom in [true, false] {
            sources.push(utf16_bytes(text, little_endian, bom));
        }
    }
    sources.push(b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><n>caf\xe9\x80</n>".to_vec());
    sources.push(b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><n>caf\xe9</n>".to_vec());
    for bytes in sources {
        streamable
            .collect_reader(&mut IoEventReader::from_reader(bytes.as_slice()))
            .unwrap();
        for chunk_size in [1, 2, 3, 7, bytes.len()] {
            let mut validator = streamable.byte_validator();
            for chunk in bytes.chunks(chunk_size) {
                validator.push(chunk).unwrap();
            }
            assert!(validator.finish().unwrap().is_valid());
        }
    }
    let mut wrong_value = streamable.byte_validator();
    wrong_value.push(b"<n>wrong</n>").unwrap();
    assert!(!wrong_value.finish().unwrap().is_valid());
}

#[test]
fn caller_fed_validation_preserves_decoding_failures() {
    let streamable = crate::support::compile_streaming_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="n" type="xs:string"/></xs:schema>"#,
        |_| None,
    )
    .unwrap();
    for bytes in [
        b"<n>\xff</n>".as_slice(),
        b"<?xml version=\"1.0\" encoding=\"us-ascii\"?><n>\x80</n>".as_slice(),
        b"\xef\xbb\xbf<?xml version=\"1.0\" encoding=\"UTF-16\"?><n/>".as_slice(),
    ] {
        let mut validator = streamable.byte_validator();
        let original = validator.push(bytes).unwrap_err();
        let AssessmentError::Parse(error) = &original else {
            panic!("expected decoding failure, got {original:?}");
        };
        assert!(error.is_invalid_encoding(), "{error:?}");
        for repeated in [
            validator.push(b"<n/>").unwrap_err(),
            validator.finish().unwrap_err(),
        ] {
            let AssessmentError::Parse(error) = repeated else {
                panic!("decoding failure changed: {repeated:?}");
            };
            assert!(error.is_invalid_encoding());
            assert_eq!(error.to_string(), original.to_string());
        }
    }
}

#[test]
fn caller_fed_validation_flushes_incomplete_encoded_characters_at_finish() {
    let streamable = crate::support::compile_streaming_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="n" type="xs:string"/></xs:schema>"#,
        |_| None,
    )
    .unwrap();
    let mut odd_utf16 = utf16_bytes("<n/>", true, true);
    odd_utf16.push(b'x');
    let mut high_surrogate = utf16_bytes("<n>", false, true);
    high_surrogate.extend_from_slice(&0xd800u16.to_be_bytes());
    for bytes in [b"<n>\xf0\x9f".to_vec(), odd_utf16, high_surrogate] {
        let mut validator = streamable.byte_validator();
        for chunk in bytes.chunks(1) {
            validator.push(chunk).unwrap();
        }
        let AssessmentError::Parse(error) = validator.finish().unwrap_err() else {
            panic!("expected truncated encoding error");
        };
        assert!(error.is_invalid_encoding(), "{error:?}");
    }
}

#[test]
fn caller_fed_validation_limits_cumulative_encoded_source_bytes() {
    let streamable = crate::support::compile_streaming_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
            <xs:element name="n" type="xs:string"/></xs:schema>"#,
        |_| None,
    )
    .unwrap();
    let bytes = utf16_bytes("<n>value</n>", true, true);
    for (limit, valid) in [(bytes.len(), true), (bytes.len() - 1, false)] {
        let mut validator = streamable
            .byte_validator_with_options(&ReaderOptions::default().with_max_document_size(limit))
            .expect("compatible reader options");
        let mut result = Ok(());
        for chunk in bytes.chunks(1) {
            result = validator.push(chunk);
            if result.is_err() {
                break;
            }
        }
        assert_eq!(result.is_ok(), valid, "{result:?}");
        if valid {
            assert!(validator.finish().unwrap().is_valid());
        } else {
            let AssessmentError::Parse(error) = result.unwrap_err() else {
                panic!("expected byte limit error");
            };
            assert!(error.to_string().contains("document size limit"));
            assert_eq!(
                validator.finish().unwrap_err().to_string(),
                error.to_string()
            );
        }
    }
}

#[test]
fn caller_fed_validation_releases_completed_source_chunks() {
    let prepared = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let mut validator = prepared.byte_validator();
    validator.push(r#"<data batch="1">"#).unwrap();
    for _ in 0..1000 {
        validator.push("<code>AB-12</code>").unwrap();
    }
    assert!(
        format!("{validator:?}").contains("buffered_bytes: 0"),
        "{validator:?}"
    );
    validator.push("</data>").unwrap();
    assert!(validator.finish().unwrap().is_valid());
}

#[test]
fn caller_fed_validation_releases_decoded_utf16_source_chunks() {
    let streamable = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    let mut validator = streamable.byte_validator();
    validator
        .push(utf16_bytes(r#"<data batch="1">"#, true, true))
        .unwrap();
    for _ in 0..1000 {
        validator
            .push(utf16_bytes("<code>AB-12</code>", true, false))
            .unwrap();
        assert!(
            format!("{validator:?}").contains("buffered_bytes: 0"),
            "{validator:?}"
        );
    }
    validator.push(utf16_bytes("</data>", true, false)).unwrap();
    assert!(validator.finish().unwrap().is_valid());
}

#[test]
fn streaming_preparation_rejects_unsupported_schema_before_input() {
    let error = crate::support::compile_streaming_str(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="when" type="xs:dateTime"/>
        </xs:schema>"#,
        |_| None,
    )
    .unwrap_err();
    assert_eq!(
        streaming_diagnostics(&error)[0].kind(),
        ValidationErrorKind::Schema
    );
    assert!(
        error
            .to_string()
            .contains("streaming XSD validation does not support")
    );
}

#[test]
fn event_stream_accepts_string_readers() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:int"/></xs:schema>"#;

    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    for (xml, valid) in [("<root>42</root>", true), ("<root>wrong</root>", false)] {
        let from_string = prepared.collect_reader(&mut StringEventReader::from_str(xml));
        let from_io = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(from_string.is_ok(), valid, "{xml}: {from_string:?}");
        assert_eq!(from_string.is_ok(), from_io.is_ok(), "{xml}");
        if let (Err(AssessmentError::Processing(a)), Err(AssessmentError::Processing(b))) =
            (from_string, from_io)
        {
            assert_eq!(a.to_string(), b.to_string());
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one scripted reader fixture covers malformed document sequences"
)]
fn custom_event_readers_reject_invalid_document_sequences() {
    struct Events {
        events: vec::IntoIter<exemel::Result<XmlEvent<'static, 'static>>>,
    }

    impl EventReader<'static> for Events {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.events.next()
        }
    }

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string"/></xs:schema>"#;

    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    let start = || XmlEvent::start_element(XmlName::new("root"));
    let end = || XmlEvent::end_element(XmlName::new("root"));
    let start_document = || XmlEvent::new(EventKind::StartDocument { declaration: None });
    let end_document = || XmlEvent::new(EventKind::EndDocument);
    let reader = |events: Vec<XmlEvent<'static, 'static>>| Events {
        events: events.into_iter().map(Ok).collect::<Vec<_>>().into_iter(),
    };
    prepared
        .collect_reader(&mut reader(vec![
            start_document(),
            start(),
            end(),
            end_document(),
        ]))
        .unwrap();
    prepared
        .collect_reader(&mut reader(vec![
            start_document(),
            XmlEvent::text(" \n"),
            start(),
            end(),
            XmlEvent::text("\n"),
            end_document(),
        ]))
        .unwrap();

    for (events, expected) in [
        (vec![], "end of"),
        (vec![start()], "start of"),
        (vec![start_document(), start()], "end of"),
        (vec![start_document(), start(), end()], "end of"),
        (vec![start_document(), end()], "mismatched"),
        (
            vec![start_document(), start(), end_document()],
            "end of document",
        ),
        (
            vec![
                start_document(),
                start(),
                XmlEvent::end_element(XmlName::new("other")),
            ],
            "mismatched",
        ),
        (
            vec![start_document(), start(), end(), start(), end()],
            "single root",
        ),
        (
            vec![start_document(), start_document(), start(), end()],
            "start of document",
        ),
        (
            vec![start_document(), start(), end(), end_document(), start()],
            "after end",
        ),
        (
            vec![start_document(), XmlEvent::text("orphan")],
            "single root",
        ),
        (
            vec![start_document(), XmlEvent::new(EventKind::CData("orphan"))],
            "single root",
        ),
    ] {
        let error = prepared.collect_reader(&mut reader(events)).unwrap_err();
        assert!(matches!(error, AssessmentError::Parse(_)), "{error:?}");
        assert!(error.to_string().contains(expected), "{error}");
    }

    for events in [
        vec![
            start_document(),
            XmlEvent::new(EventKind::Doctype(DoctypeInfo {
                name: XmlText::from("root"),
                public_id: None,
                system_id: None,
            })),
        ],
        vec![
            start_document(),
            start(),
            XmlEvent::new(EventKind::EntityReference("missing")),
        ],
    ] {
        let error = prepared.collect_reader(&mut reader(events)).unwrap_err();
        assert!(matches!(error, AssessmentError::Processing(_)), "{error:?}");
        assert!(
            error
                .to_string()
                .contains("DTD and unexpanded entity references"),
            "{error}"
        );
    }
}

#[test]
fn identity_indexes_are_typed_scoped_and_resolve_forward_references() {
    let model =
        crate::support::compile_str(IDENTITY_SCHEMA, |_| None).expect("identity schema compiles");
    let prepared = crate::support::compile_streaming_str(IDENTITY_SCHEMA, |_| None).unwrap();
    for (xml, valid, message) in [
        (
            r#"<root><section><link code="1"/><item code="1.0" label="A"/>
             <item code="2" label="B"/></section></root>"#,
            true,
            "",
        ),
        (
            r#"<root><section><item code="1" label="A"/></section>
             <section><link code="1"/><item code="2" label="B"/></section></root>"#,
            false,
            "keyref",
        ),
        (
            r#"<root><section><item code="1" label="A"/>
             <item code="01.0" label="B"/></section></root>"#,
            false,
            "duplicate value for key",
        ),
        (
            r#"<root><section><item code="1" label="A"/>
             <item code="2" label="A"/></section></root>"#,
            false,
            "duplicate value for unique",
        ),
        (
            r#"<root><section><item label="A"/></section></root>"#,
            false,
            "missing a field",
        ),
        (
            r#"<root><section><item code="1"/><item code="2"/></section></root>"#,
            true,
            "",
        ),
        (
            r#"<root><section><link/><item code="1"/></section></root>"#,
            true,
            "",
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let result = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(result.is_ok(), valid, "stream: {xml}: {result:?}");
        let dom = model
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)));
        assert_eq!(dom.is_ok(), valid, "DOM: {xml}");
        if let Err(error) = result {
            let AssessmentError::Processing(errors) = error else {
                panic!("expected invalid instance, got {error:?}");
            };
            assert_eq!(errors.as_slice()[0].kind(), ValidationErrorKind::Instance);
            assert_eq!(errors.as_slice()[0].path(), Some("/root/section"));
            assert!(
                errors.as_slice()[0].to_string().contains(message),
                "{errors:?}"
            );
            let dom = dom.expect_err("invalid stream must also be invalid in DOM");
            let AssessmentError::Processing(dom) = dom else {
                panic!("expected invalid instance, got {dom:?}")
            };
            assert_eq!(errors.as_slice()[0].path(), dom.as_slice()[0].path());
            assert!(
                dom.iter().any(|m| m.to_string().contains(message)),
                "{dom:?}"
            );
        }
    }
}

#[test]
fn identity_element_values_and_composite_fields_match_dom() {
    let simple = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:decimal" maxOccurs="unbounded"/>
        <xs:element name="link" type="xs:int" minOccurs="0" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType>
      <xs:key name="numbers"><xs:selector xpath="item"/><xs:field xpath="."/></xs:key>
      <xs:keyref name="links" refer="numbers"><xs:selector xpath="link"/>
        <xs:field xpath="."/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let composite = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="code" type="xs:int"/>
          <xs:attribute name="region" type="xs:string"/>
        </xs:complexType></xs:element>
        <xs:element name="link" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="code" type="xs:int"/>
          <xs:attribute name="region" type="xs:string"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="pairs"><xs:selector xpath="item"/>
        <xs:field xpath="@code"/><xs:field xpath="@region"/></xs:key>
      <xs:keyref name="links" refer="pairs"><xs:selector xpath="link"/>
        <xs:field xpath="@code"/><xs:field xpath="@region"/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    for (schema, cases) in [
        (
            simple,
            &[
                ("<root><item>1.0</item><link>1</link></root>", true),
                ("<root><item>1</item><item>01.0</item></root>", false),
                ("<root><item>1</item><link>2</link></root>", false),
            ][..],
        ),
        (
            composite,
            &[
                (
                    r#"<root><item code="1" region="A"/><item code="1" region="B"/>
                <link code="1" region="B"/></root>"#,
                    true,
                ),
                (
                    r#"<root><item code="1" region="A"/>
                <item code="01" region="A"/></root>"#,
                    false,
                ),
                (
                    r#"<root><item code="1" region="A"/>
                <link code="1" region="B"/></root>"#,
                    false,
                ),
            ][..],
        ),
    ] {
        let model =
            crate::support::compile_str(schema, |_| None).expect("identity schema compiles");
        let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
        for &(xml, valid) in cases {
            assert_stream_agrees(&model, &prepared, xml);
            let streamed = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
            assert_eq!(streamed.is_ok(), valid, "{xml}: {streamed:?}");
            assert_eq!(
                model
                    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                        xml
                    )))
                    .is_ok(),
                valid,
                "DOM: {xml}"
            );
        }
    }
}

#[test]
fn identity_self_selector_checks_simple_root_and_missing_keys() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="code" type="xs:int">
        <xs:key name="rootValue"><xs:selector xpath="."/><xs:field xpath="."/></xs:key>
      </xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for xml in ["<code>1</code>", "<code>01</code>"] {
        assert_stream_agrees(&model, &prepared, xml);
        assert!(
            prepared
                .collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()))
                .is_ok(),
            "{xml}"
        );
        assert!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            "DOM rejected {xml}"
        );
    }
    let error = prepared
        .collect_reader(&mut IoEventReader::from_reader(&b"<code/>"[..]))
        .expect_err("empty int is not a valid identity value");
    let AssessmentError::Processing(error) = error else {
        panic!("expected invalid instance, got {error:?}")
    };
    assert_eq!(error.as_slice()[0].path(), Some("/code"));
    let error = prepared
        .collect_reader(&mut IoEventReader::from_reader(
            &b"<code extra=\"1\">2</code>"[..],
        ))
        .expect_err("simple elements cannot have undeclared attributes");
    let AssessmentError::Processing(error) = error else {
        panic!("expected invalid instance, got {error:?}")
    };
    assert_eq!(error.as_slice()[0].path(), Some("/code"));
    assert!(error.to_string().contains("undeclared attribute"));
}

#[test]
fn identity_element_fields_support_inline_atomic_restrictions() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:simpleType>
          <xs:restriction base="xs:decimal"/>
        </xs:simpleType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="numbers"><xs:selector xpath="item"/>
        <xs:field xpath="."/></xs:key>
      </xs:element>
    </xs:schema>"#;
    let model =
        crate::support::compile_str(schema, |_| None).expect("inline identity schema compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        ("<root><item>1.0</item><item>2</item></root>", true),
        ("<root><item>1.0</item><item>01</item></root>", false),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let streamed = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(streamed.is_ok(), valid, "{xml}: {streamed:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn identity_keyrefs_to_unique_boolean_values_are_canonicalized() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="flag" minOccurs="0" maxOccurs="unbounded">
          <xs:complexType><xs:attribute name="value" type="xs:boolean"/>
          </xs:complexType></xs:element>
        <xs:element name="link" minOccurs="0" maxOccurs="unbounded">
          <xs:complexType><xs:attribute name="value" type="xs:boolean"/>
          </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:unique name="flags"><xs:selector xpath="flag"/>
        <xs:field xpath="@value"/></xs:unique>
      <xs:keyref name="links" refer="flags"><xs:selector xpath="link"/>
        <xs:field xpath="@value"/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).expect("boolean identities compile");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<root><flag value="true"/><flag value="false"/>
              <link value="1"/><link value="0"/></root>"#,
            true,
        ),
        (
            r#"<root><flag value="true"/><link value="false"/></root>"#,
            false,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
    }
}

#[test]
fn identity_keyref_cannot_use_another_keyref_as_its_target() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:int"/>
      </xs:sequence></xs:complexType>
      <xs:key name="actual"><xs:selector xpath="item"/>
        <xs:field xpath="."/></xs:key>
      <xs:keyref name="middle" refer="actual"><xs:selector xpath="item"/>
        <xs:field xpath="."/></xs:keyref>
      <xs:keyref name="outer" refer="middle"><xs:selector xpath="item"/>
        <xs:field xpath="."/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let error = crate::support::compile_str(schema, |_| None)
        .expect_err("a keyref is not a valid referent");
    assert!(
        error
            .to_string()
            .contains("does not name a visible key/unique"),
        "{error}"
    );
}

#[test]
fn identity_keyref_skips_unrelated_constraints_before_its_referent() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" type="xs:int"/>
        <xs:element name="link" type="xs:int"/>
      </xs:sequence></xs:complexType>
      <xs:key name="other"><xs:selector xpath="link"/>
        <xs:field xpath="."/></xs:key>
      <xs:key name="target"><xs:selector xpath="item"/>
        <xs:field xpath="."/></xs:key>
      <xs:keyref name="links" refer="target"><xs:selector xpath="link"/>
        <xs:field xpath="."/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None)
        .expect("multiple identity constraints compile");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        ("<root><item>1</item><link>01</link></root>", true),
        ("<root><item>1</item><link>2</link></root>", false),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let streamed = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(streamed.is_ok(), valid, "{xml}: {streamed:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn qualified_identity_names_use_schema_prefixes() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
        xmlns:p="urn:items" targetNamespace="urn:items" elementFormDefault="qualified">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="id" form="qualified" type="xs:int"/>
        </xs:complexType></xs:element>
        <xs:element name="link" minOccurs="0" maxOccurs="unbounded"><xs:complexType>
          <xs:attribute name="id" form="qualified" type="xs:int"/>
        </xs:complexType></xs:element>
      </xs:sequence></xs:complexType>
      <xs:key name="keys"><xs:selector xpath="p:item"/>
        <xs:field xpath="@p:id"/></xs:key>
      <xs:keyref name="links" refer="p:keys"><xs:selector xpath="./p:link"/>
        <xs:field xpath="./@p:id"/></xs:keyref>
      </xs:element>
    </xs:schema>"#;
    let model =
        crate::support::compile_str(xsd, |_| None).expect("qualified identity schema compiles");
    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    let unqualified_reference = xsd.replace("refer=\"p:keys\"", "refer=\"keys\"");
    crate::support::compile_str(&unqualified_reference, |_| None).unwrap_err();
    for (xml, valid) in [
        (
            r#"<p:root xmlns:p="urn:items"><p:item p:id="1"/>
          <p:link p:id="1"/></p:root>"#,
            true,
        ),
        (
            r#"<p:root xmlns:p="urn:items"><p:item p:id="1"/>
          <p:link p:id="2"/></p:root>"#,
            false,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let streamed = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(streamed.is_ok(), valid, "{xml}: {streamed:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn checks_values_attributes_occurrences_and_parse_errors() {
    let model = crate::support::compile_str(SCHEMA, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(SCHEMA, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<data batch="9"><code>AB-12</code><code>CD-34</code><end>42</end></data>"#,
            true,
        ),
        (r#"<data batch="9"><code>AB-12</code></data>"#, true),
        (
            r#"<data batch="9"><code>AA-12</code><code>ab-12</code></data>"#,
            false,
        ),
        (
            r#"<data batch="9"><code>AA-12</code><end>oops</end></data>"#,
            false,
        ),
        (r#"<data batch="9"><end>1</end></data>"#, false),
        (
            r#"<data batch="9"><code>AA-12</code><end>1</end><code>AB-12</code></data>"#,
            false,
        ),
        (r#"<data batch="invalid"><code>AA-12</code></data>"#, false),
        (r"<data><code>AA-12</code></data>", false),
        (
            r#"<data batch="9" extra="1"><code>AA-12</code></data>"#,
            false,
        ),
        (r#"<wrong batch="9"/>"#, false),
        (
            r#"<data batch="9"><code>AA-12</code><code>AA-12</data>"#,
            false,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let result = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(result.is_ok(), valid, "stream: {xml}: {result:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
        if let Err(errors) = result {
            if xml.contains("AA-12</data>") {
                assert!(matches!(errors, AssessmentError::Parse(_)), "{errors:?}");
            }
            if xml.contains("ab-12") {
                let AssessmentError::Processing(findings) = &errors else {
                    panic!("expected invalid instance, got {errors:?}")
                };
                assert_eq!(findings.as_slice()[0].path(), Some("/data/code"));
                assert_eq!(findings.as_slice()[0].kind(), ValidationErrorKind::Instance);
                assert!(findings.as_slice()[0].message().contains("pattern"));
            }
            if xml.starts_with("<wrong") {
                let AssessmentError::Processing(findings) = &errors else {
                    panic!("expected invalid instance, got {errors:?}")
                };
                assert_eq!(findings.as_slice()[0].path(), Some("/wrong"));
            }
        }
    }
}

#[test]
fn normalizes_facets_and_joins_split_text_events() {
    struct OneByte<'a>(&'a [u8]);
    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n"><xs:complexType><xs:simpleContent>
        <xs:extension base="xs:int"/>
      </xs:simpleContent></xs:complexType></xs:element>
    </xs:schema>"#;

    let error = crate::support::compile_streaming_str(xsd, |_| None).unwrap_err();
    assert_eq!(
        streaming_diagnostics(&error)[0].kind(),
        ValidationErrorKind::Schema
    );
    assert!(error.to_string().contains("derived"), "{error}");

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n"><xs:simpleType><xs:restriction base="xs:decimal">
        <xs:minInclusive value="5"/><xs:maxExclusive value="10"/>
        <xs:enumeration value="5.0"/><xs:enumeration value="7"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(xsd, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        ("<n> 5.00 </n>", true),
        ("<n><![CDATA[5]]>.0</n>", true),
        ("<n>7</n>", true),
        ("<n>10</n>", false),
        ("<n>8</n>", false),
        ("<n>five</n>", false),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let actual =
            prepared.collect_reader(&mut IoEventReader::from_reader(OneByte(xml.as_bytes())));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn resolves_qualified_element_and_named_type() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:t="urn:codes" targetNamespace="urn:codes" elementFormDefault="qualified">
      <xs:simpleType name="Code"><xs:restriction base="xs:string">
        <xs:pattern value="[A-Z]{2}"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="data"><xs:complexType><xs:sequence>
        <xs:element name="code" type="t:Code" maxOccurs="unbounded"/>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<t:data xmlns:t="urn:codes"><t:code>AB</t:code></t:data>"#,
            true,
        ),
        (r#"<data xmlns="urn:codes"><code>ab</code></data>"#, false),
        (r#"<data xmlns="urn:other"><code>AB</code></data>"#, false),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn rejects_schema_before_reading_and_does_not_fallback() {
    for unsupported in [
        r#"<xs:element name="root"><xs:complexType><xs:choice>
          <xs:element name="a"/><xs:element name="b"/>
        </xs:choice></xs:complexType></xs:element>"#,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
          <xs:any/>
        </xs:sequence></xs:complexType></xs:element>"#,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="a" type="xs:string"/>
          <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType></xs:element>"#,
        r#"<xs:element name="root" type="xs:QName"/>"#,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType><xs:unique name="k">
          <xs:selector xpath=".//a"/><xs:field xpath="."/>
        </xs:unique></xs:element>"#,
        r#"<xs:element name="root"><xs:complexType><xs:sequence>
          <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType><xs:key name="k">
          <xs:selector xpath="a"/><xs:field xpath="child/@code"/>
        </xs:key></xs:element>"#,
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{unsupported}</xs:schema>"#
        );

        let errors = crate::support::compile_streaming_str(&xsd, |_| None)
            .expect_err("unsupported construct is rejected before input is read");
        assert!(
            streaming_diagnostics(&errors)[0].kind() == ValidationErrorKind::Schema,
            "{errors:?}"
        );
        assert!(
            errors
                .to_string()
                .contains("streaming XSD validation does not support")
                || errors.to_string().contains("schema:"),
            "{errors:?}"
        );
    }
}

#[test]
fn reports_streaming_content_and_attribute_errors_at_the_offending_path() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="empty"><xs:complexType/></xs:element>
        <xs:element name="number" type="xs:int" minOccurs="1" maxOccurs="2"/>
      </xs:sequence><xs:attribute name="enabled" type="xs:boolean" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, path, diagnostic) in [
        (
            r#"<root enabled="true"><empty><child/></empty><number>1</number></root>"#,
            "/root/empty",
            "child elements",
        ),
        (
            r#"<root enabled="true"><empty>text</empty><number>1</number></root>"#,
            "/root/empty",
            "empty",
        ),
        (
            r#"<root enabled="true"><empty/><number>1<child/></number></root>"#,
            "/root/number",
            "child elements",
        ),
        (
            r#"<root enabled="true"><empty/><number>1</number>text</root>"#,
            "/root",
            "element-only",
        ),
        (
            r#"<root enabled="true"><empty/></root>"#,
            "/root",
            "expected at least",
        ),
        (
            r#"<root enabled="true"><empty/><number>1</number><number>2</number><number>3</number></root>"#,
            "/root",
            "unexpected child",
        ),
        (
            r#"<root enabled="true"><empty/><number>bad</number></root>"#,
            "/root/number",
            "Int",
        ),
        (
            r#"<root enabled="invalid"><empty/><number>1</number></root>"#,
            "/root",
            "enabled",
        ),
        (
            r#"<root enabled="true" extra="1"><empty/><number>1</number></root>"#,
            "/root",
            "undeclared attribute",
        ),
        (
            "<root><empty/><number>1</number></root>",
            "/root",
            "missing required",
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let error = prepared
            .collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()))
            .expect_err(xml);
        let AssessmentError::Processing(error) = error else {
            panic!("expected invalid instance, got {error:?}")
        };
        assert_eq!(error.as_slice()[0].path(), Some(path), "{xml}: {error:?}");
        assert!(
            error.as_slice()[0].to_string().contains(diagnostic),
            "{xml}: {error:?}"
        );
    }
    for xml in [
        r#"<root enabled="1"><empty/><number>1</number></root>"#,
        r#"<root enabled="false"><empty/><number>1</number><number>2</number></root>"#,
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        assert!(
            prepared
                .collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()))
                .is_ok(),
            "{xml}"
        );
    }
}

#[test]
fn preflight_rejects_nonstreamable_types_and_constraints_without_reading_input() {
    for (declaration, expected) in [
        (
            r#"<xs:element name="root" type="xs:date"/>"#,
            "built-in type",
        ),
        (
            r#"<xs:element name="root" nillable="true" type="xs:string"/>"#,
            "element declaration",
        ),
        (
            r#"<xs:element name="root"><xs:simpleType><xs:list itemType="xs:int"/>
              </xs:simpleType></xs:element>"#,
            "list or union",
        ),
        (
            r#"<xs:element name="root"><xs:complexType>
              <xs:attribute name="id" type="xs:date"/>
              </xs:complexType></xs:element>"#,
            "attribute type",
        ),
        (
            r#"<xs:element name="root"><xs:complexType>
              <xs:attribute name="id" type="xs:string" default="x"/>
              </xs:complexType></xs:element>"#,
            "attribute declaration",
        ),
        (
            r#"<xs:element name="root"><xs:complexType><xs:sequence>
              <xs:element name="item"><xs:complexType/></xs:element>
              </xs:sequence></xs:complexType><xs:key name="k">
              <xs:selector xpath="item"/><xs:field xpath="."/>
              </xs:key></xs:element>"#,
            "non-simple selector",
        ),
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{declaration}</xs:schema>"#
        );

        let error = crate::support::compile_streaming_str(&xsd, |_| None).expect_err(declaration);
        assert_eq!(
            streaming_diagnostics(&error)[0].kind(),
            ValidationErrorKind::Schema
        );
        assert!(
            error.to_string().contains(expected),
            "{declaration}: {error:?}"
        );
    }
}

#[test]
fn identity_preflight_rejects_element_value_fields_on_non_simple_selectors() {
    for declaration in [
        r#"<xs:element name="root"><xs:complexType/>
          <xs:key name="k"><xs:selector xpath="child"/>
            <xs:field xpath="."/></xs:key></xs:element>"#,
        r#"<xs:element name="root" type="xs:string">
          <xs:key name="k"><xs:selector xpath="child"/>
            <xs:field xpath="."/></xs:key></xs:element>"#,
    ] {
        let xsd = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{declaration}</xs:schema>"#
        );

        let error = crate::support::compile_streaming_str(&xsd, |_| None)
            .expect_err("non-simple field cannot be streamed");
        assert_eq!(
            streaming_diagnostics(&error)[0].kind(),
            ValidationErrorKind::Schema
        );
        assert!(
            error.to_string().contains("non-simple selector"),
            "{declaration}: {error}"
        );
    }
}

#[test]
fn unprefixed_builtin_attribute_types_keep_streaming_value_checks() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="value" type="xs:int"/>
      </xs:sequence><xs:attribute name="value" type="int" use="required"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        ("<root value='7'><value>8</value></root>", true),
        ("<root value='invalid'><value>8</value></root>", false),
        ("<root value='7'><value>invalid</value></root>", false),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
        assert_eq!(
            prepared
                .collect_reader(&mut StringEventReader::from_str(xml))
                .is_ok(),
            valid,
            "streamed: {xml}"
        );
    }
}

#[test]
fn named_types_boolean_enumerations_and_empty_content_agree_with_dom() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Flag"><xs:restriction base="xs:boolean">
        <xs:enumeration value="true"/>
      </xs:restriction></xs:simpleType>
      <xs:complexType name="Container"><xs:sequence>
        <xs:element name="empty"><xs:complexType/></xs:element>
        <xs:element name="flag" type="Flag"/>
      </xs:sequence><xs:attribute name="active" type="Flag" use="required"/>
      </xs:complexType>
      <xs:element name="root" type="Container"/>
    </xs:schema>"#;
    let model = crate::support::compile_str(schema, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        (r#"<root active="1"><empty/><flag>true</flag></root>"#, true),
        (r#"<root active="true"><empty/><flag>1</flag></root>"#, true),
        (
            r#"<root active="false"><empty/><flag>true</flag></root>"#,
            false,
        ),
        (
            r#"<root active="true"><empty/><flag>0</flag></root>"#,
            false,
        ),
        (
            r#"<root active="true"><empty>content</empty><flag>1</flag></root>"#,
            false,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let streamed = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(streamed.is_ok(), valid, "{xml}: {streamed:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn qualified_named_complex_type_resolves_in_target_namespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:t="urn:orders" targetNamespace="urn:orders">
      <xs:complexType name="Order"><xs:sequence>
        <xs:element name="quantity" type="xs:int"/>
      </xs:sequence></xs:complexType>
      <xs:element name="order" type="t:Order"/>
    </xs:schema>"#;
    let model =
        crate::support::compile_str(schema, |_| None).expect("qualified named type compiles");
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<t:order xmlns:t="urn:orders"><quantity>2</quantity></t:order>"#,
            true,
        ),
        (
            r#"<t:order xmlns:t="urn:orders"><quantity>bad</quantity></t:order>"#,
            false,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
        assert_eq!(
            model
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
                .is_ok(),
            valid,
            "DOM: {xml}"
        );
    }
}

#[test]
fn streaming_rejects_unsupported_schema_features_before_reading() {
    struct Unreadable;
    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("instance was read"))
        }
    }
    for (declarations, expected) in [
        (
            r#"<xs:element name="root"><xs:simpleType>
              <xs:restriction base="xs:ID"/></xs:simpleType></xs:element>"#,
            "ID/IDREF/ENTITY",
        ),
        (
            r#"<xs:element name="root"><xs:simpleType>
              <xs:restriction base="xs:date"/></xs:simpleType></xs:element>"#,
            "simple type",
        ),
        (
            r#"<xs:element name="root"><xs:complexType><xs:attribute name="n">
              <xs:simpleType><xs:restriction base="xs:string">
                <xs:pattern value="[A-Z]+"/>
              </xs:restriction></xs:simpleType>
              </xs:attribute></xs:complexType></xs:element>"#,
            "",
        ),
        (
            r#"<xs:attribute name="global" type="xs:string"/>
              <xs:element name="root" type="xs:string"/>"#,
            "global attributes",
        ),
        (
            r#"<xs:element name="base" type="xs:string"/>
              <xs:element name="root" substitutionGroup="base" type="xs:string"/>"#,
            "substitution",
        ),
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{declarations}</xs:schema>"#
        );

        if expected.is_empty() {
            let prepared = crate::support::compile_streaming_str(&schema, |_| None)
                .expect("schema is streamable");
            let outcome = prepared.collect_reader(&mut IoEventReader::from_reader(Unreadable));
            assert!(
                outcome
                    .expect_err("valid schema reaches reader")
                    .to_string()
                    .contains("instance was read"),
                "{declarations}"
            );
        } else {
            let error = crate::support::compile_streaming_str(&schema, |_| None)
                .expect_err("unsupported schema rejected before input");
            assert_eq!(
                streaming_diagnostics(&error)[0].kind(),
                ValidationErrorKind::Schema
            );
            assert!(
                error.to_string().contains(expected),
                "{declarations}: {error}"
            );
        }
    }
}

#[test]
fn qualified_attribute_types_are_bound_and_facets_are_enforced() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:t="urn:types" targetNamespace="urn:types">
      <xs:simpleType name="Code"><xs:restriction base="xs:string">
        <xs:length value="2"/><xs:pattern value="[A-Z]{2}"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="root"><xs:complexType>
        <xs:attribute name="code" type="t:Code"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;

    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    let model = crate::support::compile_str(xsd, |_| None).unwrap();
    for (code, valid) in [("AB", true), ("ab", false), ("ABC", false)] {
        let xml = format!(r#"<t:root xmlns:t="urn:types" code="{code}"/>"#);
        assert_stream_agrees(&model, &prepared, &xml);
        let document = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        assert_eq!(
            model.validate(&document).unwrap().is_valid(),
            valid,
            "{xml}"
        );
        assert_eq!(
            prepared
                .collect_reader(&mut StringEventReader::from_str(&xml))
                .is_ok(),
            valid,
            "{xml}"
        );
        let mut bytes = prepared.byte_validator();
        bytes.push(xml.as_bytes()).unwrap();
        assert_eq!(bytes.finish().unwrap().is_valid(), valid, "{xml}");
    }
}

#[test]
fn unresolved_imported_type_fails_schema_preflight_without_input_io() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:other="urn:other">
      <xs:import namespace="urn:other"/>
      <xs:element name="root" type="other:Missing"/>
    </xs:schema>"#;

    let error = crate::support::compile_streaming_str(xsd, |_| None)
        .expect_err("unknown imported type is not streamable");
    assert_eq!(
        streaming_diagnostics(&error)[0].kind(),
        ValidationErrorKind::Schema
    );
    assert!(error.to_string().contains("unresolved type"), "{error}");

    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:other="urn:other">
      <xs:import namespace="urn:other"/>
      <xs:element name="root"><xs:complexType>
        <xs:attribute name="code" type="other:Missing"/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let error = crate::support::compile_streaming_str(xsd, |_| None)
        .expect_err("an unknown imported attribute type is not streamable");
    assert_eq!(
        streaming_diagnostics(&error)[0].kind(),
        ValidationErrorKind::Schema
    );
    assert!(
        error.to_string().contains("unresolved attribute type"),
        "{error}"
    );
}

#[test]
fn bare_simple_content_cannot_bypass_derived_type_preflight() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:simpleContent/>
      </xs:complexType></xs:element>
    </xs:schema>"#;
    let error =
        crate::support::compile_str(xsd, |_| None).expect_err("simpleContent needs a derivation");
    assert!(
        error
            .to_string()
            .contains("simpleContent must contain exactly one restriction or extension"),
        "{error}"
    );
}

#[test]
fn checked_schema_error_is_reported_before_instance_io() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      xmlns:other="urn:other">
      <xs:import namespace="urn:other"/>
      <xs:element name="member" substitutionGroup="other:Missing" type="xs:string"/>
    </xs:schema>"#;

    let error = crate::support::compile_streaming_str(xsd, |_| None)
        .expect_err("checker rejects missing imported head");
    assert!(
        streaming_diagnostics(&error)[0].kind() == ValidationErrorKind::Schema,
        "{error:?}"
    );
    assert!(error.to_string().contains("substitutionGroup"), "{error}");
}

#[test]
fn streaming_enumerations_compare_whitespace_normalized_members_by_value() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="r"><xs:complexType><xs:sequence>
        <xs:element name="t"><xs:simpleType><xs:restriction base="xs:token">
          <xs:enumeration value="a  b"/><xs:enumeration value="x"/><xs:enumeration value=" y "/>
        </xs:restriction></xs:simpleType></xs:element>
        <xs:element name="d"><xs:simpleType><xs:restriction base="xs:decimal">
          <xs:enumeration value="3.25"/><xs:enumeration value="-0"/><xs:enumeration value=" 7 "/>
        </xs:restriction></xs:simpleType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    for (t, d, valid) in [
        ("x", "3.250", true),
        ("a b", "+3.25", true),
        ("  a   b ", "0", true),
        ("y", "7.0", true),
        ("a  b", "3.25", true),
        ("z", "3.25", false),
        ("x", "3.2", false),
    ] {
        let xml = format!("<r><t>{t}</t><d>{d}</d></r>");
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
    }
}

#[test]
fn streaming_text_and_enumeration_edge_cases_match_dom() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root"><xs:complexType><xs:sequence>
        <xs:element name="text"><xs:simpleType><xs:restriction base="xs:string">
          <xs:enumeration value="hello"/></xs:restriction></xs:simpleType></xs:element>
        <xs:element name="empty"><xs:complexType/></xs:element>
        <xs:element name="none"><xs:complexType><xs:sequence/>
          </xs:complexType></xs:element>
      </xs:sequence></xs:complexType></xs:element>
    </xs:schema>"#;
    let model = crate::support::compile_str(xsd, |_| None).expect("schema compiles");
    let prepared = crate::support::compile_streaming_str(xsd, |_| None).unwrap();
    for (xml, valid) in [
        (" \n<root><text>hello</text><empty/><none/></root>\n ", true),
        ("<root><text>hello</text><empty/><none/></root>", true),
        ("<root><text>other</text><empty/><none/></root>", false),
        (
            "<root><text>hello</text><empty> </empty><none/></root>",
            false,
        ),
        (
            "<root><text>hello</text><empty/><none> </none></root>",
            false,
        ),
        (
            "<!DOCTYPE root><root><text>hello</text><empty/><none/></root>",
            false,
        ),
    ] {
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
        if !xml.starts_with("<!DOCTYPE") {
            assert_stream_agrees(&model, &prepared, xml);
            assert_eq!(
                model
                    .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                        xml
                    )))
                    .is_ok(),
                valid,
                "DOM: {xml}"
            );
        }
    }
}

fn compile(source: &str) -> SchemaForStreaming {
    crate::support::compile_streaming_str(source, |_| None).unwrap()
}

fn string_schema() -> SchemaForStreaming {
    compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r" type="xs:string"/></xs:schema>"#,
    )
}

#[test]
fn event_envelopes_are_strict_and_errors_remain_terminal() {
    let checked = string_schema();
    let start = || XmlEvent::new(EventKind::StartDocument { declaration: None });
    let open = || XmlEvent::start_element(XmlName::new("r"));
    let close = || XmlEvent::end_element(XmlName::new("r"));
    let mismatch = XmlEvent::end_element(XmlName::new("wrong"));
    for sequence in [
        vec![open()],
        vec![start(), start()],
        vec![start(), XmlEvent::new(EventKind::EndDocument)],
        vec![start(), open(), XmlEvent::new(EventKind::EndDocument)],
        vec![start(), open(), mismatch],
        vec![start(), open(), close(), open()],
        vec![
            start(),
            open(),
            close(),
            XmlEvent::new(EventKind::EndDocument),
            close(),
        ],
        vec![
            start(),
            open(),
            XmlEvent::new(EventKind::EntityReference("unresolved")),
        ],
    ] {
        let mut streaming: xsd::EventValidator<'_> = checked.validate_events();
        let failure = sequence
            .iter()
            .find_map(|event| streaming.push(event).err())
            .unwrap();
        let original = failure.to_string();
        assert_eq!(streaming.push(&start()).unwrap_err().to_string(), original);
        assert_eq!(streaming.finish().unwrap_err().to_string(), original);
    }
    for sequence in [
        vec![],
        vec![start(), open()],
        vec![start(), open(), close()],
    ] {
        let mut session = checked.validate_events();
        for event in &sequence {
            session.push(event).unwrap();
        }
        assert!(matches!(session.finish(), Err(AssessmentError::Parse(_))));
    }
}

#[test]
fn namespaced_events_from_independent_sources_are_supported() {
    let checked = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
      targetNamespace="urn:input"><xs:element name="r" type="xs:string"/></xs:schema>"#,
    );
    let mut a = StringEventReader::from_str("<p:r xmlns:p='urn:input'>a<![CDATA[é]]></p:r>");
    let mut b =
        StringEventReader::from_str("<?padding?><p:r xmlns:p='urn:input'>a<![CDATA[é]]></p:r>");
    let mut streaming = checked.validate_events();
    for _ in 0..2 {
        streaming.push(&a.next_event().unwrap().unwrap()).unwrap();
    }
    for _ in 0..3 {
        b.next_event().unwrap().unwrap();
    }
    streaming.push(&b.next_event().unwrap().unwrap()).unwrap();
    a.next_event().unwrap().unwrap();
    streaming.push(&a.next_event().unwrap().unwrap()).unwrap();
    b.next_event().unwrap().unwrap();
    streaming.push(&b.next_event().unwrap().unwrap()).unwrap();
    a.next_event().unwrap().unwrap();
    streaming.push(&a.next_event().unwrap().unwrap()).unwrap();
    assert!(streaming.finish().unwrap().is_valid());
}

#[test]
fn encoded_bytes_decode_split_boms_multibyte_and_legacy_characters() {
    let checked = string_schema();
    let mut inputs = vec![
        b"\xef\xbb\xbf<r>caf\xc3\xa9\xf0\x9f\x98\x80</r>".to_vec(),
        b"<?xml version='1.0' encoding='windows-1252'?><r>caf\xe9</r>".to_vec(),
        b"<?xml version='1.0' encoding='ISO-8859-1'?><r>caf\xe9</r>".to_vec(),
    ];
    for little_endian in [true, false] {
        let mut encoded = if little_endian {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in "<?xml version='1.0' encoding='UTF-16'?><r>café😀</r>".encode_utf16() {
            encoded.extend(if little_endian {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        inputs.push(encoded);
    }
    for input in inputs {
        for size in [1, 2, 7, input.len()] {
            let mut streaming: xsd::ByteValidator<'_> = checked.byte_validator();
            for chunk in input.chunks(size) {
                streaming.push(chunk).unwrap();
                streaming.push([]).unwrap();
            }
            assert!(streaming.finish().unwrap().is_valid());
        }
    }
}

#[test]
fn bytes_detect_truncation_limits_and_poison() {
    use exemel::stream::{DtdPolicy, ReaderOptions};
    let checked = string_schema();
    for bytes in [
        b"".as_slice(),
        b"<r>",
        b"<r>text</r",
        b"<r>\xc3",
        b"\xff\xfe<\0r\0>\0x",
        b"<r/><r/>",
        b"<r></wrong>",
    ] {
        let mut streaming = checked.byte_validator();
        let result = streaming.push(bytes).and_then(|()| streaming.finish());
        assert!(
            matches!(result, Err(AssessmentError::Parse(_))),
            "{bytes:?}: {result:?}"
        );
    }
    for (options, bytes) in [
        (
            ReaderOptions::default().with_max_document_size(8),
            b"<r>too long</r>".as_slice(),
        ),
        (
            ReaderOptions::default().with_max_depth(1),
            b"<r><r/></r>".as_slice(),
        ),
        (
            ReaderOptions::default().with_dtd(DtdPolicy::Prohibit),
            b"<!DOCTYPE r><r/>".as_slice(),
        ),
    ] {
        let mut session = checked
            .byte_validator_with_options(&options)
            .expect("compatible reader options");
        let failure = session.push(bytes).unwrap_err().to_string();
        assert_eq!(session.push(b"<r/>").unwrap_err().to_string(), failure);
        assert_eq!(session.finish().unwrap_err().to_string(), failure);
    }
}

#[test]
fn identity_fields_on_xsi_attributes_are_unsupported_for_streaming() {
    for item in [
        r#"<xs:element name="item" type="xs:string" maxOccurs="unbounded"/>"#,
        r#"<xs:element name="item" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="a" type="xs:string"/></xs:complexType></xs:element>"#,
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
              <xs:element name="root"><xs:complexType><xs:sequence>{item}
              </xs:sequence></xs:complexType>
              <xs:unique name="values"><xs:selector xpath="item"/>
                <xs:field xpath="@xsi:noNamespaceSchemaLocation"/>
              </xs:unique>
              </xs:element>
            </xs:schema>"#
        );
        let model = crate::support::compile_str(&schema, |_| None).unwrap();
        let xml = "<root xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance'>\
            <item xsi:noNamespaceSchemaLocation='a.xsd'/>\
            <item xsi:noNamespaceSchemaLocation='a.xsd'/></root>";
        let dom =
            outcome(model.validate_loaded_document(ReadOnlyDocument::parse(
                StringEventReader::from_str(xml),
            )));
        assert!(
            has_findings(&dom, &[("IdentityConstraint", Some("/root"))]),
            "{dom:?}"
        );

        let error = crate::support::compile_streaming_str(&schema, |_| None)
            .expect_err("xsi attribute fields cannot be streamed");
        assert_eq!(
            streaming_diagnostics(&error)[0].kind(),
            ValidationErrorKind::Schema
        );
        assert!(
            error
                .to_string()
                .contains("identity field on an xsi attribute in 'values'"),
            "{error}"
        );
    }
}

#[test]
fn identity_prefixes_bound_on_their_own_selector_and_field_stream() {
    let schema = crate::identity_constraints::OWN_PREFIX_IDENTITY;
    let model = crate::support::compile_str(schema, |_| None).unwrap();
    let prepared = crate::support::compile_streaming_str(schema, |_| None).unwrap();
    for (xml, valid) in [
        (
            r#"<root xmlns="urn:t" xmlns:t="urn:t"><item t:a="1"/><item t:a="1"/></root>"#,
            false,
        ),
        (
            r#"<root xmlns="urn:t" xmlns:t="urn:t"><item t:a="1"/><item t:a="2"/></root>"#,
            true,
        ),
    ] {
        assert_stream_agrees(&model, &prepared, xml);
        let actual = prepared.collect_reader(&mut IoEventReader::from_reader(xml.as_bytes()));
        assert_eq!(actual.is_ok(), valid, "{xml}: {actual:?}");
    }
}

#[test]
fn streaming_options_workspace_and_non_utf8_validate_bytes_work_end_to_end() {
    use exemel::xsd::ValidationWorkspace;

    let schema = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r" type="xs:string"/>
        </xs:schema>"#,
    )
    .with_max_identity_tuple_bytes(1234)
    .with_max_identity_tuple_entries(56);
    assert_eq!(schema.max_identity_tuple_bytes(), 1234);
    assert_eq!(schema.max_identity_tuple_entries(), 56);

    // Non-UTF-8 Latin-1 input validates cleanly through `validate_bytes`.
    let latin1 = b"<?xml version='1.0' encoding='ISO-8859-1'?><r>caf\xe9</r>";
    assert!(schema.validate_bytes(latin1).unwrap().is_valid());
    // Decoding and structural errors surface as Parse errors.
    assert!(matches!(
        schema.validate_bytes(b"\xff"),
        Err(AssessmentError::Parse(_))
    ));
    assert!(matches!(
        schema.validate_bytes(b"<r><unclosed>"),
        Err(AssessmentError::Parse(_))
    ));
    // Validation work exhaustion during `validate_bytes` surfaces as Processing error.
    let tight = schema.clone().with_max_validation_work(1);
    assert!(matches!(
        tight.validate_bytes(b"<r>abc</r>"),
        Err(AssessmentError::Processing(_))
    ));

    // Explicit `ValidationWorkspace::new()` works for both event and byte validators.
    let mut workspace = ValidationWorkspace::new();
    let mut events = schema.validate_events_with_workspace(&mut workspace);
    let mut reader = StringEventReader::from_str("<r>ok</r>");
    while let Some(event) = reader.next_event() {
        events.push(&event.unwrap()).unwrap();
    }
    assert!(events.finish().unwrap().is_valid());

    let mut bytes = schema.byte_validator_with_workspace(&mut workspace);
    bytes.push(b"<r>ok</r>").unwrap();
    assert!(bytes.finish().unwrap().is_valid());
}

#[test]
fn streaming_sequence_zero_max_occurs_and_trailing_required_particles_are_enforced() {
    use exemel::xsd::ValidationErrorCategory;

    let zero_max = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:string" minOccurs="0" maxOccurs="0"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
    );
    assert!(zero_max.validate_bytes(b"<r/>").unwrap().is_valid());
    let report = zero_max.validate_bytes(b"<r><a/></r>").unwrap();
    assert!(!report.is_valid());
    assert_eq!(
        report.findings()[0].category(),
        ValidationErrorCategory::ContentModel
    );

    let trailing_required = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType><xs:sequence>
            <xs:element name="a" type="xs:string" minOccurs="0"/>
            <xs:element name="b" type="xs:string" minOccurs="0"/>
            <xs:element name="c" type="xs:string" minOccurs="1"/>
          </xs:sequence></xs:complexType></xs:element>
        </xs:schema>"#,
    );
    let report = trailing_required.validate_bytes(b"<r/>").unwrap();
    assert!(!report.is_valid());
    assert!(
        report.findings()[0]
            .message()
            .contains("expected at least 1 occurrence(s) of particle 3"),
        "{:?}",
        report.findings()
    );
    let mut hit_finish_limit = false;
    for limit in 1..=12 {
        let limited = trailing_required.clone().with_max_validation_work(limit);
        if let Err(AssessmentError::Processing(errors)) = limited.validate_bytes(b"<r/>") {
            assert_eq!(
                errors.as_slice()[0].category(),
                ValidationErrorCategory::ResourceLimit
            );
            hit_finish_limit = true;
        }
    }
    assert!(hit_finish_limit);
}

#[test]
fn streaming_identity_budgets_and_wide_attribute_limits() {
    use exemel::xsd::ValidationErrorCategory;

    // 1. Entry limits during key registration (fields reserve), scope slots reserve, and selected_attrs reserve.
    let two_field_key = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
              <xs:attribute name="a" type="xs:string" use="required"/>
              <xs:attribute name="b" type="xs:string" use="required"/>
              <xs:attribute name="extra" type="xs:string"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType>
          <xs:key name="K">
            <xs:selector xpath="item"/>
            <xs:field xpath="@a"/>
            <xs:field xpath="@b"/>
          </xs:key>
          </xs:element>
        </xs:schema>"#,
    );
    let xml = br#"<root><item a="1" b="2" extra="ignored"/></root>"#;
    assert!(two_field_key.validate_bytes(xml).unwrap().is_valid());
    let mut entry_sweep_completed = false;
    for entries in 1..=25 {
        let limited = two_field_key
            .clone()
            .with_max_identity_tuple_entries(entries);
        match limited.validate_bytes(xml) {
            Ok(report) if report.is_valid() => {
                entry_sweep_completed = true;
                break;
            }
            Err(AssessmentError::Processing(errors)) => {
                assert_eq!(
                    errors.as_slice()[0].category(),
                    ValidationErrorCategory::ResourceLimit
                );
            }
            other => panic!("unexpected result for entries={entries}: {other:?}"),
        }
    }
    assert!(entry_sweep_completed);

    // 2. Wide attribute summary (>= 8 attributes) work exhaustion during absent required-attribute check.
    let wide_attrs = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType>
            <xs:attribute name="a0" type="xs:string"/>
            <xs:attribute name="a1" type="xs:string"/>
            <xs:attribute name="a2" type="xs:string"/>
            <xs:attribute name="a3" type="xs:string"/>
            <xs:attribute name="a4" type="xs:string"/>
            <xs:attribute name="a5" type="xs:string"/>
            <xs:attribute name="a6" type="xs:string" use="required"/>
            <xs:attribute name="a7" type="xs:string" use="required"/>
          </xs:complexType></xs:element>
        </xs:schema>"#,
    );
    let mut wide_hit = false;
    for limit in 1..=30 {
        let limited = wide_attrs.clone().with_max_validation_work(limit);
        match limited.validate_bytes(b"<r a6='1' a7='2'/>") {
            Ok(report) if report.is_valid() => break,
            Err(AssessmentError::Processing(errors))
                if errors.as_slice()[0].category() == ValidationErrorCategory::ResourceLimit =>
            {
                wide_hit = true;
            }
            other => panic!("unexpected result at limit={limit}: {other:?}"),
        }
    }
    assert!(wide_hit);
}

#[test]
fn streaming_multi_level_key_bubbling_and_work_checkpoints() {
    use exemel::xsd::ValidationErrorCategory;

    // Three-level identity bubbling:
    // - `MidK` bubbles from <leaf> to <mid> (needed by immediate parent),
    // - `RootK` bubbles from <leaf> through <mid> to <root> (needed by higher ancestor),
    // - `LocalOnly` is skipped during bubbling (needed by neither parent nor higher ancestors).
    let three_level = compile(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="root"><xs:complexType><xs:sequence>
            <xs:element name="mid"><xs:complexType><xs:sequence>
              <xs:element name="leaf"><xs:complexType><xs:sequence>
                <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
                  <xs:attribute name="id" type="xs:string" use="required"/>
                  <xs:attribute name="other" type="xs:string"/>
                </xs:complexType></xs:element>
              </xs:sequence></xs:complexType>
              <xs:key name="RootK"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
              <xs:key name="MidK"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
              <xs:key name="LocalOnly"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
              </xs:element>
              <xs:element name="mref"><xs:complexType>
                <xs:attribute name="to" type="xs:string" use="required"/>
              </xs:complexType></xs:element>
            </xs:sequence></xs:complexType>
            <xs:keyref name="midRef" refer="MidK">
              <xs:selector xpath="mref"/><xs:field xpath="@to"/>
            </xs:keyref>
            </xs:element>
            <xs:element name="ref"><xs:complexType>
              <xs:attribute name="to" type="xs:string" use="required"/>
            </xs:complexType></xs:element>
          </xs:sequence></xs:complexType>
          <xs:keyref name="rootRef" refer="RootK">
            <xs:selector xpath="ref"/><xs:field xpath="@to"/>
          </xs:keyref>
          </xs:element>
        </xs:schema>"#,
    );
    let good =
        br#"<root><mid><leaf><item id="k1" other="x"/></leaf><mref to="k1"/></mid><ref to="k1"/></root>"#;
    let bad =
        br#"<root><mid><leaf><item id="k1" other="x"/></leaf><mref to="k1"/></mid><ref to="missing"/></root>"#;
    assert!(three_level.validate_bytes(good).unwrap().is_valid());
    let bad_report = three_level.validate_bytes(bad).unwrap();
    assert!(!bad_report.is_valid());
    assert_eq!(
        bad_report.findings()[0].category(),
        ValidationErrorCategory::IdentityConstraint
    );

    // Sweeping `max_validation_work` up to completion exercises every identity work checkpoint
    // (`needs_attribute`, `state.record`, `identity::resolve`, and `bubble_to_parent`).
    let mut completed = false;
    for limit in 1..=2500 {
        let limited = three_level.clone().with_max_validation_work(limit);
        match limited.validate_bytes(good) {
            Ok(report) if report.is_valid() => {
                completed = true;
                break;
            }
            Err(AssessmentError::Processing(errors)) => {
                assert_eq!(
                    errors.as_slice()[0].category(),
                    ValidationErrorCategory::ResourceLimit
                );
            }
            other => panic!("unexpected result at limit={limit}: {other:?}"),
        }
    }
    assert!(
        completed,
        "three-level bubbling should complete within work sweep"
    );

    // Sweeping `max_identity_tuple_entries` on both valid and invalid inputs hits every
    // `identity_budget.reserve` checkpoint in `record`, `resolve`, and `bubble_to_parent`.
    for input in [good.as_slice(), bad.as_slice()] {
        let mut settled = false;
        for entries in 1..=80 {
            let limited = three_level.clone().with_max_identity_tuple_entries(entries);
            match limited.validate_bytes(input) {
                Ok(_) => {
                    settled = true;
                    break;
                }
                Err(AssessmentError::Processing(errors)) => {
                    assert_eq!(
                        errors.as_slice()[0].category(),
                        ValidationErrorCategory::ResourceLimit
                    );
                }
                other => panic!("unexpected result at entries={entries}: {other:?}"),
            }
        }
        assert!(settled);
    }
}
