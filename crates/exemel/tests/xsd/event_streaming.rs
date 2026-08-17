#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use core::cell::Cell;
#[cfg(feature = "std")]
use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
#[cfg(feature = "std")]
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::ValidationErrorCategory;
#[cfg(feature = "std")]
use exemel::xsd::ValidationWorkspace;
use exemel::xsd::{AssessmentError, CompilationError, SchemaForStreaming};

#[test]
fn complete_input_validation_matches_reader_reports_and_encoding_detection() {
    use exemel::dom::ReadOnlyDocument;
    use exemel::xsd::Schema;

    let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'>\
        <xs:element name='r' type='xs:int'/></xs:schema>";
    let schema = Schema::compile(ReadOnlyDocument::parse_str(source).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let streaming = SchemaForStreaming::compile(ReadOnlyDocument::parse_str(source).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    for (xml, valid) in [("<r>42</r>", true), ("<r>wrong</r>", false)] {
        let expected = streaming
            .validate_reader(StringEventReader::from_str(xml))
            .unwrap();
        assert_eq!(expected.is_valid(), valid);
        let streaming_input = xml.to_owned();
        let full_input = xml.to_owned();
        let encoded = format!("<?xml version='1.0' encoding='UTF-16'?>{xml}");
        let mut utf16 = vec![0xff, 0xfe];
        utf16.extend(encoded.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            streaming.validate_str(streaming_input).unwrap().findings(),
            expected.findings()
        );
        for bytes in [xml.as_bytes(), utf16.as_slice()] {
            assert_eq!(
                streaming.validate_bytes(bytes).unwrap().findings(),
                expected.findings()
            );
            assert_eq!(schema.validate_bytes(bytes).unwrap().is_valid(), valid);
        }
        assert_eq!(schema.validate_str(full_input).unwrap().is_valid(), valid);
    }
    for xml in ["<r>42</r><other/>", "<r>42", "<r>42</r>\u{1}"] {
        assert!(schema.validate_str(xml).is_err(), "{xml:?}");
        assert!(schema.validate_bytes(xml.as_bytes()).is_err(), "{xml:?}");
        assert!(streaming.validate_str(xml).is_err(), "{xml:?}");
        assert!(streaming.validate_bytes(xml.as_bytes()).is_err(), "{xml:?}");
    }
    let forbidden = b"<?xml version='1.0' encoding='UTF-8'?><r>\xff</r>";
    schema.validate_bytes(forbidden).unwrap_err();
    streaming.validate_bytes(forbidden).unwrap_err();
}

fn validate(schema: &SchemaForStreaming, input: &str) -> Result<(), AssessmentError> {
    let mut events = schema.validate_events();
    let mut reader = StringEventReader::from_str(input);
    while let Some(event) = reader.next_event() {
        if let Err(error) = events.push(&event.unwrap()) {
            assert_eq!(
                events
                    .push(&XmlEvent::new(EventKind::EndDocument))
                    .unwrap_err()
                    .to_string(),
                error.to_string()
            );
            assert_eq!(events.finish().unwrap_err().to_string(), error.to_string());
            return Err(error);
        }
    }
    events
        .finish()?
        .into_result()
        .map_err(AssessmentError::Processing)
}

#[test]
fn dec10_late_empty_sequence_reports_its_finish_diagnostic_after_whitespace() {
    let schema = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence/></xs:complexType></xs:element></xs:schema>",
        )).unwrap(),
    ).unwrap().into_result().unwrap();
    let AssessmentError::Processing(errors) = validate(&schema, "<r> </r>").unwrap_err() else {
        panic!("validation finding");
    };
    assert_eq!(errors.len(), 1);
    assert_eq!(
        errors.iter().next().unwrap().message(),
        "element declared empty but has character content"
    );
}

#[test]
fn streamed_digit_facets_check_the_value_space_at_the_boundary() {
    for (base, facets, valid, invalid, diagnostic) in [
        (
            "decimal",
            "<xs:totalDigits value='3'/>",
            "001.20",
            "12.34",
            "totalDigits",
        ),
        (
            "integer",
            "<xs:totalDigits value='3'/>",
            "-0999",
            "1000",
            "totalDigits",
        ),
        (
            "decimal",
            "<xs:fractionDigits value='2'/>",
            "1.2300",
            "1.234",
            "fractionDigits",
        ),
    ] {
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:simpleType><xs:restriction base='xs:{base}'>{facets}</xs:restriction></xs:simpleType></xs:element></xs:schema>"
        );
        let schema = crate::support::compile_streaming_str(&source, |_| None).unwrap();
        validate(&schema, &format!("<r>{valid}</r>")).unwrap();
        let error = validate(&schema, &format!("<r>{invalid}</r>")).unwrap_err();
        let AssessmentError::Processing(findings) = error else {
            panic!("expected digit-facet findings, got {error:?}");
        };
        assert_eq!(findings.len(), 1);
        let finding = findings.iter().next().unwrap();
        assert_eq!(finding.category(), ValidationErrorCategory::Value);
        assert!(finding.message().contains(diagnostic), "{finding:?}");
    }
}

#[test]
fn unsupported_atomic_types_are_rejected_at_streaming_preflight_not_reinterpreted() {
    for (name, value) in [("normalizedString", "a&#x9;b"), ("hexBinary", "aB01")] {
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r' type='xs:{name}'/></xs:schema>"
        );
        crate::support::compile_and_validate(&source, format!("<r>{value}</r>"), |_| None).unwrap();
        let error = crate::support::compile_streaming_str(&source, |_| None).unwrap_err();
        let CompilationError::Streaming(findings) = error else {
            panic!("expected an unsupported streaming type, got {error:?}");
        };
        assert!(
            findings.iter().any(|finding| finding.category()
                == ValidationErrorCategory::UnsupportedFeature
                && finding.message().contains(name)),
            "{findings:?}"
        );
    }
}

#[test]
fn dec10_late_streaming_identity_rejects_ncname_continuations_as_initial_characters() {
    let selector = "\u{345}row";
    let source = format!(
        "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' minOccurs='0'/></xs:sequence></xs:complexType><xs:unique name='u'><xs:selector xpath='{selector}'/><xs:field xpath='.'/></xs:unique></xs:element></xs:schema>"
    );
    let result = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(&source)).unwrap(),
    );
    assert!(
        matches!(result, Err(CompilationError::Streaming(_))),
        "{selector:?}: {result:?}"
    );
}

#[test]
fn dec10_push_many_returns_the_first_structure_failure_and_poisoned_state() {
    use exemel::model::{EventKind, XmlEvent, XmlName};
    let schema = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r" type="xs:string"/></xs:schema>"#,
        )).unwrap(),
    ).unwrap().into_result().unwrap();
    let mut valid = schema.validate_events();
    valid
        .push_many([
            XmlEvent::new(EventKind::StartDocument { declaration: None }),
            XmlEvent::start_element(XmlName::new("r")),
            XmlEvent::end_element(XmlName::new("r")),
            XmlEvent::new(EventKind::EndDocument),
        ])
        .unwrap();
    assert!(valid.finish().unwrap().is_valid());
    let mut validator = schema.validate_events();
    let visited = Cell::new(0);
    let error = validator
        .push_many(
            [
                XmlEvent::new(EventKind::StartDocument { declaration: None }),
                XmlEvent::start_element(XmlName::new("r")),
                XmlEvent::end_element(XmlName::new("wrong")),
                XmlEvent::new(EventKind::EndDocument),
            ]
            .into_iter()
            .inspect(|_| visited.set(visited.get() + 1)),
        )
        .expect_err("malformed batch");
    assert_eq!(
        visited.get(),
        3,
        "the event after the failure must not be read"
    );
    assert!(matches!(error, AssessmentError::Parse(_)));
    assert_eq!(
        validator
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap_err()
            .to_string(),
        error.to_string()
    );
    assert_eq!(
        validator.finish().unwrap_err().to_string(),
        error.to_string()
    );
    #[cfg(feature = "std")]
    {
        let mut workspace = ValidationWorkspace::default();
        for options in [
            ReaderOptions::default().with_namespaces(false),
            ReaderOptions::default().with_recover(true),
            ReaderOptions::default().with_entity_references_as_events(true),
        ] {
            let error = schema
                .byte_validator_with_options_and_workspace(&options, &mut workspace)
                .expect_err("reader options must produce normalized events");
            assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
        }
    }
}

#[test]
fn dec10_streaming_keeps_wide_required_attributes_and_element_only_diagnostics() {
    use core::fmt::Write as _;
    for count in [32, 129] {
        let mut declarations = String::new();
        let mut attributes = String::new();
        for index in 0..count {
            write!(
                declarations,
                "<xs:attribute name='a{index}' type='xs:int' use='required'/>"
            )
            .unwrap();
            write!(attributes, " a{index}='1'").unwrap();
        }
        let schema = SchemaForStreaming::compile(ReadOnlyDocument::parse(
            StringEventReader::from_str(&format!("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='n' type='xs:string' minOccurs='0'/></xs:sequence>{declarations}</xs:complexType></xs:element></xs:schema>"))
        ).unwrap()).unwrap().into_result().unwrap();
        validate(&schema, &format!("<r{attributes}/>")).unwrap();
        let error = validate(&schema, &format!("<r{attributes}>text</r>")).unwrap_err();
        let AssessmentError::Processing(errors) = error else {
            panic!("findings")
        };
        assert!(
            errors.iter().any(|finding| finding.message()
                == "element-only content must not have non-whitespace text")
        );
    }
}

#[test]
fn dec10_streaming_rejects_wildcard_identity_paths_and_inline_list_attributes() {
    for (selector, field) in [("*", "@id"), ("row|p:row", "@id")] {
        let source = format!(
            "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema' xmlns:p='urn:p'><xs:element name='r'><xs:complexType><xs:sequence><xs:element name='row' minOccurs='0' maxOccurs='unbounded'><xs:complexType><xs:attribute name='id' type='xs:int'/></xs:complexType></xs:element></xs:sequence></xs:complexType><xs:unique name='u'><xs:selector xpath='{selector}'/><xs:field xpath='{field}'/></xs:unique></xs:element></xs:schema>"
        );
        let result = SchemaForStreaming::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(&source)).unwrap(),
        );
        assert!(
            matches!(result, Err(CompilationError::Streaming(_))),
            "{selector} {field}"
        );
    }
    let source = "<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r'><xs:complexType><xs:attribute name='a'><xs:simpleType><xs:list itemType='xs:int'/></xs:simpleType></xs:attribute></xs:complexType></xs:element></xs:schema>";
    assert!(matches!(
        SchemaForStreaming::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap()
        ),
        Err(CompilationError::Streaming(_))
    ));
}

#[test]
fn referenced_compilation_and_event_facets_work_without_byte_adapters() {
    let CompilationStep::Document(request) = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:include schemaLocation="types.xsd"/>
            </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap() else {
        panic!("include request")
    };
    let schema = request
        .provide(
            ReadOnlyDocument::parse(StringEventReader::from_str(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                  <xs:element name="n"><xs:simpleType><xs:restriction base="xs:int">
                    <xs:minInclusive value="1"/>
                  </xs:restriction></xs:simpleType></xs:element>
                </xs:schema>"#,
            ))
            .unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    validate(&schema, "<n>42</n>").unwrap();
    for xml in ["<n>0</n>", "<n>bad</n>"] {
        crate::support::rejected_with(validate(&schema, xml), ValidationErrorCategory::Value, "/n");
    }

    let error = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="n" type="xs:date"/>
            </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error, CompilationError::Streaming(_)));
}

#[test]
fn event_identity_constraints_keep_typed_equality() {
    let schema = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="r"><xs:complexType><xs:sequence>
                <xs:element name="item" maxOccurs="unbounded"><xs:complexType>
                  <xs:attribute name="id" type="xs:decimal"/>
                </xs:complexType></xs:element>
              </xs:sequence></xs:complexType>
              <xs:key name="ids"><xs:selector xpath="item"/><xs:field xpath="@id"/></xs:key>
              </xs:element>
            </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    validate(&schema, "<r><item id='1.0'/><item id='2.00'/></r>").unwrap();
    for xml in ["<r><item id='1.0'/><item id='1.00'/></r>", "<r><item/></r>"] {
        crate::support::rejected_with(
            validate(&schema, xml),
            ValidationErrorCategory::IdentityConstraint,
            "/r",
        );
    }
}

#[test]
fn event_streaming_distinguishes_xsi_hints_controls_and_unknown_attributes() {
    let schema = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="n" type="xs:int"/>
            </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let xsi = "http://www.w3.org/2001/XMLSchema-instance";
    for hint in [
        "schemaLocation='urn:test test.xsd'",
        "noNamespaceSchemaLocation='test.xsd'",
    ] {
        validate(&schema, &format!("<n xmlns:xsi='{xsi}' xsi:{hint}>42</n>")).unwrap();
    }

    for control in ["type='xs:int'", "nil='false'", "nil='true'", "nil='bad'"] {
        let xml = format!(
            "<n xmlns:xsi='{xsi}' xmlns:xs='http://www.w3.org/2001/XMLSchema' xsi:{control}>42</n>"
        );
        let error = validate(&schema, &xml).unwrap_err();
        let AssessmentError::Processing(errors) = error else {
            panic!("processing error")
        };
        assert!(
            errors
                .iter()
                .any(|error| { error.category() == ValidationErrorCategory::UnsupportedFeature })
        );
    }
    let error = validate(
        &schema,
        &format!("<n xmlns:xsi='{xsi}' xsi:other='hint'>42</n>"),
    )
    .unwrap_err();
    let AssessmentError::Processing(errors) = error else {
        panic!("processing error")
    };
    assert!(
        errors
            .iter()
            .all(|error| { error.category() == ValidationErrorCategory::Attribute })
    );
}

#[test]
fn event_streaming_keeps_declared_required_xsi_hint_presence() {
    let schema = SchemaForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                  xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
                  <xs:import namespace="http://www.w3.org/2001/XMLSchema-instance"/>
                  <xs:element name="r"><xs:complexType>
                    <xs:attribute ref="xsi:schemaLocation" use="required"/>
                  </xs:complexType></xs:element>
                </xs:schema>"#,
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    validate(
            &schema,
            "<r xmlns:xsi='http://www.w3.org/2001/XMLSchema-instance' xsi:schemaLocation='urn:test test.xsd'/>",
        ).unwrap();
    crate::support::rejected_with(
        validate(&schema, "<r/>"),
        ValidationErrorCategory::Attribute,
        "/r",
    );
}
