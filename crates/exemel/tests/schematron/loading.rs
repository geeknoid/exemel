#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::schematron_collected;
use exemel::compile::CompilationStep;
use exemel::dom::{DocumentLoadOptions, DocumentOptions, ReadOnlyDocument as Document};
use exemel::schematron::{
    CompilationError, CompilationResource, Schematron, SchematronForStreaming,
    SchematronForStreamingOptions, SchematronOptions, ValidationItem, ValidationOptions,
    ValidationReport,
};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{self, ReaderOptions};
use exemel::{Error, ErrorCategory, Position};
use schematron_collected::collect_report;

const SCHEMA: &str = r#"<schema><pattern><rule context="item">
    <assert test="@id">missing id</assert>
    <report test="@id">has id</report>
</rule></pattern></schema>"#;
const INCLUDED: &str = r#"<schema><include href="rules.sch"/></schema>"#;
const RULES: &str = r#"<pattern><rule context="item">
    <assert test="@id">missing id</assert>
</rule></pattern>"#;

#[test]
fn standalone_strings_return_complete_reports() {
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(Schematron::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    let streaming = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    for (input, valid, text) in [
        ("<item/>", false, "missing id"),
        ("<item id='1'/>", true, "has id"),
    ] {
        let doc = Document::parse(stream::adapters::StringEventReader::from_str(input)).unwrap();
        let report = collect_report(schema.validate(&doc)).unwrap();
        assert_eq!(report.is_valid(), valid);
        assert_eq!(report.messages().len(), 1);
        assert_eq!(report.messages().next().unwrap().text(), text);
        assert_eq!(
            streaming
                .validate_reader(stream::adapters::StringEventReader::from_str(input))
                .unwrap(),
            report
        );
    }
    let doc = Document::parse(stream::adapters::StringEventReader::from_str(
        "<root><item/><item/></root>",
    ))
    .unwrap();
    let report = collect_report(schema.validate(&doc)).unwrap();
    assert_eq!(report.messages().len(), 2);
    assert_eq!(
        streaming
            .validate_reader(stream::adapters::StringEventReader::from_str(
                "<root><item/><item/></root>"
            ))
            .unwrap(),
        report
    );
}

#[test]
fn malformed_and_trailing_strings_never_return_partial_reports() {
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(Schematron::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    let streaming = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    for input in [
        "",
        "<item>",
        "<item/></other>",
        "<item/>trailing",
        "<item/><item/>",
    ] {
        assert!(
            Document::parse(StringEventReader::from_str(input))
                .and_then(|doc| collect_report(schema.validate(&doc)))
                .is_err(),
            "{input}"
        );
        assert!(
            streaming
                .validate_reader(stream::adapters::StringEventReader::from_str(input))
                .is_err(),
            "{input}"
        );
    }
    Document::parse(stream::adapters::StringEventReader::from_str(
        "<schema/>trailing",
    ))
    .map_err(CompilationError::from)
    .and_then(Schematron::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap_err();
    Document::parse(stream::adapters::StringEventReader::from_str(
        "<schema/>trailing",
    ))
    .map_err(CompilationError::from)
    .and_then(SchematronForStreaming::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap_err();
}

#[test]
fn streaming_readers_accept_borrowed_trait_objects_and_document_events() {
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    for (input, valid) in [("<item/>", false), ("<item id='1'/>", true)] {
        let mut reader = stream::adapters::StringEventReader::from_str(input);
        let borrowed: &mut dyn stream::adapters::EventReader<'_> = &mut reader;
        let report = schema.validate_reader(borrowed).unwrap();
        assert_eq!(report.is_valid(), valid);
        assert!(reader.next_event().is_none());
        let doc = Document::parse(stream::adapters::StringEventReader::from_str(input)).unwrap();
        assert_eq!(schema.validate_reader(doc.events()).unwrap(), report);
    }
}

#[test]
fn callers_answer_compilation_requests_with_owned_documents() {
    let CompilationStep::Document(request) = Schematron::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    assert_eq!(request.location(), "rules.sch");
    assert_eq!(request.base_uri(), None);
    let schema = request
        .provide(Document::parse(stream::adapters::StringEventReader::from_str(RULES)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
    assert!(!collect_report(schema.validate(&doc)).unwrap().is_valid());
    let CompilationStep::Document(request) = SchematronForStreaming::compile_with_options(
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
        SchematronForStreamingOptions::new(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    assert_eq!(request.location(), "rules.sch");
    let streaming = request
        .provide(Document::parse(stream::adapters::StringEventReader::from_str(RULES)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    assert!(
        !streaming
            .validate_reader(stream::adapters::StringEventReader::from_str("<item/>"))
            .unwrap()
            .is_valid()
    );
}

#[test]
#[cfg(feature = "readonly-dom")]
fn readonly_schema_documents_work_for_both_compilers() {
    use exemel::dom::ReadOnlyDocument;

    let schema = Schematron::compile_with_options(
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(SCHEMA)).unwrap(),
        &SchematronOptions::new(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let doc =
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
    assert!(!collect_report(schema.validate(&doc)).unwrap().is_valid());
    let CompilationStep::Document(request) = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    let streaming = request
        .provide(
            ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(RULES)).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap();
    assert!(
        !streaming
            .validate_reader(stream::adapters::StringEventReader::from_str("<item/>"))
            .unwrap()
            .is_valid()
    );
}

#[test]
fn compilation_errors_preserve_locations_and_original_sources() {
    use std::error::Error as _;

    for error in [
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED))
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err(),
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED))
            .map_err(CompilationError::from)
            .and_then(SchematronForStreaming::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err(),
    ] {
        assert!(error.source().is_some());
        let CompilationError::Loading { location, .. } = error else {
            panic!("unanswered request must fail, not mark the document unavailable");
        };
        assert_eq!(location.as_deref(), Some("rules.sch"));
    }
    let CompilationStep::Document(request) = Schematron::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    let error = request
        .fail(Error::cancelled(Position::START).with_context("caller stopped loading"))
        .unwrap_err();
    assert!(
        error
            .source()
            .unwrap()
            .to_string()
            .contains("caller stopped loading")
    );
    let CompilationError::Loading { location, error } = error else {
        panic!("expected loading error");
    };
    assert_eq!(location.as_deref(), Some("rules.sch"));
    assert_eq!(error.category(), ErrorCategory::Cancelled);
    let CompilationStep::Document(request) = SchematronForStreaming::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    let unavailable = request.unavailable().unwrap_err();
    assert!(matches!(unavailable, CompilationError::Schema(_)));
}

#[test]
fn primary_document_compilation_keeps_unbased_documents_uris_unchanged() {
    let source = Document::parse(stream::adapters::StringEventReader::from_str(
        r#"<schema><pattern documents="'../same.xml'">
            <rule context="stock"><assert test="@ok">missing ok</assert></rule>
        </pattern></schema>"#,
    ))
    .unwrap();
    let schema = Schematron::compile(source).unwrap().into_result().unwrap();
    let mut locations = Vec::new();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str("<input/>")).unwrap();
    let mut messages = Vec::new();
    for item in schema.validate(&doc) {
        match item.unwrap() {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => {
                locations.push(request.location().to_string());
                request
                    .provide(
                        Document::parse(stream::adapters::StringEventReader::from_str(
                            "<stock ok='yes'/>",
                        ))
                        .unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    let report: ValidationReport = messages.into_iter().collect();
    assert_eq!(locations, ["../same.xml"]);
    assert!(report.is_valid());
}

#[test]
fn requests_reject_locations_with_control_characters() {
    let included = INCLUDED.replace("rules.sch", "rules&#10;X-Injected: 1.sch");
    let error = Schematron::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(&included)).unwrap(),
    )
    .unwrap_err();
    assert!(matches!(error, CompilationError::Schema(_)), "{error:?}");
    assert!(error.to_string().contains("control characters"), "{error}");

    let schema = Document::parse(stream::adapters::StringEventReader::from_str(
        r#"<schema><pattern documents="'inventory&#10;X-Injected: 1.xml'">
        <rule context="stock"><assert test="@count">missing count</assert></rule>
    </pattern></schema>"#,
    ))
    .map_err(CompilationError::from)
    .and_then(Schematron::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
    let mut validator = schema.validate(&doc);
    let error = match validator.next().unwrap() {
        Err(error) => error,
        Ok(item) => panic!("expected an error, got {item:?}"),
    };
    assert!(error.to_string().contains("control characters"), "{error}");
}

#[test]
fn callers_answer_auxiliary_requests_and_errors_stay_errors() {
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(
        r#"<schema><pattern documents="'inventory.xml'">
        <rule context="stock"><assert test="@count">missing count</assert></rule>
    </pattern></schema>"#,
    ))
    .map_err(CompilationError::from)
    .and_then(Schematron::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
    collect_report(schema.validate(&doc)).unwrap_err();
    let mut requests = 0;
    let mut messages = Vec::new();
    for item in schema.validate(&doc) {
        match item.unwrap() {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => {
                requests += 1;
                assert_eq!(request.location(), "inventory.xml");
                request
                    .provide(
                        Document::parse(stream::adapters::StringEventReader::from_str("<stock/>"))
                            .unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    let report: ValidationReport = messages.into_iter().collect();
    assert_eq!(requests, 1);
    assert_eq!(report.messages().len(), 1);
    assert_eq!(report.messages().next().unwrap().text(), "missing count");
    assert!(!report.is_valid());
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("expected auxiliary document");
    };
    let error = request
        .fail(Error::cancelled(Position::START).with_context("auxiliary unavailable"))
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Cancelled);
    assert!(error.to_string().contains("auxiliary unavailable"));
    assert_eq!(
        validator.next().unwrap().unwrap_err().category(),
        ErrorCategory::Cancelled
    );
    assert!(validator.next().is_none());
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("expected auxiliary document");
    };
    request.unavailable().unwrap_err();
    validator.next().unwrap().unwrap_err();
    assert!(validator.next().is_none());
    let mut validator = schema.validate(&doc);
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("expected auxiliary document");
    };
    drop(request);
    validator.next().unwrap().unwrap_err();
    assert!(validator.next().is_none());
}

#[test]
fn late_operational_errors_follow_provisional_findings() {
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(
        r#"<schema>
            <pattern><rule context="item"><assert test="@id">first finding</assert></rule></pattern>
            <pattern documents="'late.xml'"><rule context="other">
                <assert test="@id">auxiliary finding</assert>
            </rule></pattern>
        </schema>"#,
    ))
    .map_err(CompilationError::from)
    .and_then(Schematron::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
    collect_report(schema.validate(&doc)).unwrap_err();
    let mut validator = schema.validate(&doc);
    let ValidationItem::Message(message) = validator.next().unwrap().unwrap() else {
        panic!("expected provisional finding");
    };
    assert_eq!(message.text(), "first finding");
    let ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("expected late document request");
    };
    assert_eq!(request.location(), "late.xml");
    request
        .fail(Error::cancelled(Position::START).with_context("late failure"))
        .unwrap_err();
    let error = validator.next().unwrap().unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Cancelled);
    assert!(error.to_string().contains("late failure"));
    assert!(validator.next().is_none());
}

#[test]
fn phase_selection_and_streaming_preflight_are_not_ignored() {
    let text = r#"<schema defaultPhase="one">
        <phase id="one"><active pattern="p1"/></phase>
        <phase id="two"><active pattern="p2"/></phase>
        <pattern id="p1"><rule context="item"><assert test="@a">a</assert></rule></pattern>
        <pattern id="p2"><rule context="item"><assert test="@b">b</assert></rule></pattern>
    </schema>"#;
    let schema = Document::parse(stream::adapters::StringEventReader::from_str(text))
        .map_err(CompilationError::from)
        .and_then(Schematron::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    let doc = Document::parse(stream::adapters::StringEventReader::from_str(
        "<item a='1'/>",
    ))
    .unwrap();
    assert!(collect_report(schema.validate(&doc)).unwrap().is_valid());
    assert!(
        !collect_report(
            schema.validate_with_options(&doc, ValidationOptions::new().with_phase("two"),)
        )
        .unwrap()
        .is_valid()
    );
    collect_report(
        schema.validate_with_options(&doc, ValidationOptions::new().with_phase("missing")),
    )
    .unwrap_err();
    let streaming = SchematronForStreaming::compile_with_options(
        Document::parse(stream::adapters::StringEventReader::from_str(text)).unwrap(),
        SchematronForStreamingOptions::new().with_phase("two"),
    )
    .unwrap()
    .into_result()
    .unwrap();
    assert!(
        !streaming
            .validate_reader(stream::adapters::StringEventReader::from_str(
                "<item a='1'/>"
            ))
            .unwrap()
            .is_valid()
    );
    assert!(
        streaming
            .validate_reader(stream::adapters::StringEventReader::from_str(
                "<item b='1'/>"
            ))
            .unwrap()
            .is_valid()
    );
    assert!(matches!(
        SchematronForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(text)).unwrap(),
            SchematronForStreamingOptions::new().with_phase("missing"),
        ),
        Err(CompilationError::Streaming(_))
    ));
    for unsupported in [
        r#"<schema><pattern><rule context="item"><assert test="child">child</assert></rule></pattern></schema>"#,
        r#"<schema><pattern documents="'other.xml'"><rule context="item"/></pattern></schema>"#,
        r#"<schema defaultPhase="empty"><phase id="empty"/><pattern><rule context="item[1]"/></pattern></schema>"#,
    ] {
        assert!(matches!(
            Document::parse(StringEventReader::from_str(unsupported))
                .map_err(CompilationError::from)
                .and_then(SchematronForStreaming::compile)
                .and_then(CompilationStep::<_, CompilationError>::into_result),
            Err(CompilationError::Streaming(_))
        ));
    }
    let CompilationStep::Document(request) = SchematronForStreaming::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    assert!(matches!(
        request.provide(Document::parse(StringEventReader::from_str(r#"<pattern><rule context="item"><assert test="child">child</assert></rule></pattern>"#)).unwrap()),
        Err(CompilationError::Streaming(_))
    ));
}

#[test]
fn parsing_and_compilation_limits_are_enforced() {
    let reader = ReaderOptions::default().with_max_document_size(8);
    assert_eq!(
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(reader));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    SCHEMA,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap_err()
        .category(),
        ErrorCategory::ResourceLimit,
    );
    for options in [
        SchematronOptions::new().with_max_main_document_serialized_bytes(1),
        SchematronOptions::new().with_max_referenced_documents(0),
        SchematronOptions::new().with_max_referenced_serialized_bytes(0),
    ] {
        let error = Schematron::compile_with_options(
            Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
            &options,
        )
        .and_then(|step| match step {
            CompilationStep::Document(request) => request.provide(
                Document::parse(stream::adapters::StringEventReader::from_str(RULES)).unwrap(),
            ),
            CompilationStep::Complete(_) => panic!("expected include"),
        })
        .unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit { .. }));
        let error = SchematronForStreaming::compile_with_options(
            Document::parse(stream::adapters::StringEventReader::from_str(INCLUDED)).unwrap(),
            SchematronForStreamingOptions::new().with_compilation_options(options),
        )
        .and_then(|step| match step {
            CompilationStep::Document(request) => request.provide(
                Document::parse(stream::adapters::StringEventReader::from_str(RULES)).unwrap(),
            ),
            CompilationStep::Complete(_) => panic!("expected include"),
        })
        .unwrap_err();
        assert!(matches!(error, CompilationError::ResourceLimit { .. }));
    }
    let streaming = Document::parse(stream::adapters::StringEventReader::from_str(SCHEMA))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(reader));
        Document::parse_with_options(
            stream::adapters::StringEventReader::from_str_with_options(
                "<item id='large'/>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap_err();
    streaming
        .validate_reader(stream::adapters::StringEventReader::from_str_with_options(
            "<item id='large'/>",
            &reader,
        ))
        .unwrap_err();
    let error = Schematron::compile_with_options(
        Document::parse(stream::adapters::StringEventReader::from_str("<schema/>")).unwrap(),
        &SchematronOptions::new().with_max_main_document_serialized_bytes(0),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        CompilationError::ResourceLimit {
            resource: CompilationResource::MainDocumentSerializedBytes,
            location: None,
            ..
        }
    ));
}

#[test]
fn auxiliary_validation_limits_are_enforced() {
    let auxiliary = Document::parse(stream::adapters::StringEventReader::from_str(
        r#"<schema><pattern documents="'inventory.xml'">
        <rule context="stock"><assert test="@count">count</assert></rule>
    </pattern></schema>"#,
    ))
    .map_err(CompilationError::from)
    .and_then(Schematron::compile)
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    for (options, limit) in [
        (
            ValidationOptions::new().with_max_referenced_documents(0),
            "count",
        ),
        (
            ValidationOptions::new().with_max_referenced_serialized_bytes(0),
            "byte",
        ),
    ] {
        let doc =
            Document::parse(stream::adapters::StringEventReader::from_str("<item/>")).unwrap();
        let mut validator = auxiliary.validate_with_options(&doc, options);
        let error = loop {
            match validator.next().expect("expected resource limit") {
                Err(error) => break error,
                Ok(ValidationItem::Document(request)) => {
                    request
                        .provide(
                            Document::parse(stream::adapters::StringEventReader::from_str(
                                "<stock/>",
                            ))
                            .unwrap(),
                        )
                        .unwrap();
                }
                Ok(ValidationItem::Message(_)) => panic!("budget must fail before validation"),
            }
        };
        assert!(
            error
                .to_string()
                .contains(&format!("auxiliary-document {limit} limit exceeded"))
        );
        assert!(validator.next().is_none());
    }
}

#[cfg(feature = "std")]
mod files {
    use super::*;
    use exemel::stream::adapters::IoEventReader;
    use std::fs;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    struct Fixture {
        path: PathBuf,
        _directory: crate::scratch_dir::ScratchDir,
    }

    impl Fixture {
        fn new(bytes: &[u8]) -> Self {
            let directory = crate::scratch_dir::ScratchDir::new();
            let path = directory.path().join("input space.xml");
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            file.write_all(bytes).unwrap();
            Self {
                path,
                _directory: directory,
            }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    fn utf16(text: &str) -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    #[test]
    fn encoded_files_compile_and_validate_without_a_utf8_assumption() {
        let schema_text = format!(
            "<?xml version='1.0' encoding='UTF-16'?>{}",
            SCHEMA.replace("missing id", "identifiant manquant é"),
        );
        let schema_file = Fixture::new(&utf16(&schema_text));
        let instance = Fixture::new(&utf16("<?xml version='1.0' encoding='UTF-16'?><item/>"));
        let schema = IoEventReader::from_file(schema_file.path())
            .and_then(Document::parse)
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        let streaming = IoEventReader::from_file(schema_file.path())
            .and_then(Document::parse)
            .map_err(CompilationError::from)
            .and_then(SchematronForStreaming::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        let doc = IoEventReader::from_file(instance.path())
            .and_then(Document::parse)
            .unwrap();
        let report = collect_report(schema.validate(&doc)).unwrap();
        assert_eq!(
            report.messages().next().unwrap().text(),
            "identifiant manquant é"
        );
        assert_eq!(
            streaming
                .validate_reader(
                    stream::adapters::IoEventReader::from_file(instance.path()).unwrap()
                )
                .unwrap(),
            report
        );
        let valid = Fixture::new(b"<item id='ok'/>");
        let doc = IoEventReader::from_file(valid.path())
            .and_then(Document::parse)
            .unwrap();
        assert!(collect_report(schema.validate(&doc)).unwrap().is_valid());
        assert!(
            streaming
                .validate_reader(stream::adapters::IoEventReader::from_file(valid.path()).unwrap())
                .unwrap()
                .is_valid()
        );
        let reader = ReaderOptions::default().with_max_document_size(8);
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(reader));
            IoEventReader::from_file_with_options(
                instance.path(),
                load_options.document_options().reader_options(),
            )
            .and_then(|reader| Document::parse_with_options(reader, load_options, None))
        }
        .unwrap_err();
        streaming
            .validate_reader(
                stream::adapters::IoEventReader::from_file_with_options(instance.path(), &reader)
                    .unwrap(),
            )
            .unwrap_err();
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(reader));
            IoEventReader::from_file_with_options(
                schema_file.path(),
                load_options.document_options().reader_options(),
            )
            .and_then(|reader| Document::parse_with_options(reader, load_options, None))
        }
        .unwrap_err();
    }

    #[test]
    fn file_event_validation_drains_all_input_and_finalization() {
        let schema = Document::parse(StringEventReader::from_str(SCHEMA))
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        let streaming = Document::parse(StringEventReader::from_str(SCHEMA))
            .map_err(CompilationError::from)
            .and_then(SchematronForStreaming::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        let text = format!("<root>{}</root>", "<item/>".repeat(3000));
        let complete = Fixture::new(text.as_bytes());
        let report = streaming
            .validate_reader(stream::adapters::IoEventReader::from_file(complete.path()).unwrap())
            .unwrap();
        assert_eq!(report.messages().len(), 3000);
        let doc = IoEventReader::from_file(complete.path())
            .and_then(Document::parse)
            .unwrap();
        assert_eq!(report, collect_report(schema.validate(&doc)).unwrap());
        for text in ["<item>", "<item/>trailing", "<item/><other/>", ""] {
            let file = Fixture::new(text.as_bytes());
            assert!(
                streaming
                    .validate_reader(
                        stream::adapters::IoEventReader::from_file(file.path()).unwrap()
                    )
                    .is_err(),
                "{text}"
            );
            assert!(
                IoEventReader::from_file(file.path())
                    .and_then(Document::parse)
                    .is_err(),
                "{text}"
            );
        }
        let mut partial_code_unit = utf16("<item/>");
        partial_code_unit.push(0);
        let file = Fixture::new(&partial_code_unit);
        streaming
            .validate_reader(stream::adapters::IoEventReader::from_file(file.path()).unwrap())
            .unwrap_err();
        IoEventReader::from_file(file.path())
            .and_then(Document::parse)
            .unwrap_err();
    }

    #[test]
    fn file_auxiliary_requests_and_io_failures_are_preserved() {
        use std::error::Error as _;

        let source = Fixture::new(
            br#"<schema><pattern documents="'other.xml'">
            <rule context="stock"><assert test="@id">id</assert></rule>
        </pattern></schema>"#,
        );
        let instance = Fixture::new(b"<item/>");
        let schema = IoEventReader::from_file(source.path())
            .and_then(Document::parse)
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        let mut calls = 0;
        let doc = IoEventReader::from_file(instance.path())
            .and_then(Document::parse)
            .unwrap();
        let mut messages = Vec::new();
        for item in schema.validate(&doc) {
            match item.unwrap() {
                ValidationItem::Message(message) => messages.push(message),
                ValidationItem::Document(request) => {
                    calls += 1;
                    request
                        .provide(Document::parse(StringEventReader::from_str("<stock/>")).unwrap())
                        .unwrap();
                }
            }
        }
        let report: ValidationReport = messages.into_iter().collect();
        assert_eq!(calls, 1);
        assert!(!report.is_valid());
        let missing = instance.path().with_extension("does-not-exist");
        let error = IoEventReader::from_file(&missing)
            .and_then(Document::parse)
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err();
        assert!(error.source().is_some());
        assert!(matches!(
            error,
            CompilationError::Loading { location: None, .. }
        ));
        assert!(
            IoEventReader::from_file(&missing)
                .and_then(Document::parse)
                .unwrap_err()
                .source()
                .is_some()
        );
        assert!(
            stream::adapters::IoEventReader::from_file(&missing)
                .unwrap_err()
                .source()
                .is_some()
        );
    }
}

#[test]
fn reader_adapter_returns_queued_name_admission_errors_instead_of_panicking() {
    use core::fmt::Write as _;

    let schema = SchematronForStreaming::compile(
        Document::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'><assert test='true()'>valid</assert></rule></pattern></schema>",
        ))
        .expect("schema xml"),
    )
    .expect("schema step")
    .into_result()
    .expect("streamable");
    let mut xml = String::from("<r>");
    for index in 0..4097 {
        write!(xml, "<n{index}/>").expect("string write");
    }
    xml.push_str("</r>");
    let error = schema
        .validate_reader(StringEventReader::from_str(&xml))
        .expect_err("valid XML can still exceed streaming name admission");
    assert_eq!(
        error.context(),
        Some("streaming input exceeds 4096 distinct interned names")
    );
}

#[test]
fn validate_bytes_collects_messages_on_utf16_input() {
    let schema = SchematronForStreaming::compile(
        Document::parse(StringEventReader::from_str(
            r#"<schema><pattern><rule context="r"><assert test="false()">root failed</assert></rule></pattern></schema>"#,
        ))
        .expect("schema xml"),
    )
    .expect("schema step")
    .into_result()
    .expect("streamable");

    let mut utf16_bytes = vec![0xff, 0xfe];
    utf16_bytes.extend(
        "<?xml version='1.0' encoding='UTF-16'?><r/>"
            .encode_utf16()
            .flat_map(u16::to_le_bytes),
    );
    let report = schema.validate_bytes(&utf16_bytes).expect("utf16 validate");
    assert!(!report.is_valid());
    assert_eq!(report.messages().len(), 1);
    assert_eq!(
        report.messages().next().expect("root message").text(),
        "root failed"
    );
}
