//! Caller-loaded schema and instance documents: chunked, event, reader and file inputs,
//! encodings, schema hints, and complete-input validation.
#![expect(
    clippy::assertions_on_result_states,
    clippy::panic,
    clippy::unwrap_used,
    reason = "test code"
)]

#[cfg(feature = "std")]
use crate::support::parse_events;
use crate::support::{
    ValidateLoadedDocument as _, finish, invalid_messages, parse_chunks, request,
};
use core::fmt;
use core::iter;
use core::mem;
use exemel::compile::CompilationStep;
use exemel::dom::{
    DocumentLoadOptions, DocumentOptions, ParserItem, ReadOnlyByteParser as ByteParser,
    ReadOnlyDocument, ReadOnlyDocument as Document,
};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{self, ReaderOptions};
use exemel::xsd::{
    AssessmentError, CompilationError, CompilationResource, Schema, SchemaForStreaming, SchemaHint,
    SchemaOptions,
};
use exemel::{Error, ErrorCategory, Position};
use std::error::Error as _;

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="n" type="xs:int"/>
</xs:schema>"#;

const INCLUDE: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:include schemaLocation="child.xsd"/>
</xs:schema>"#;

#[test]
fn relative_schema_requests_preserve_empty_path_segments() {
    for (base, location, expected) in [
        ("a//main.xsd", "child.xsd", "a//child.xsd"),
        ("a/main.xsd", "b//child.xsd?q#f", "a/b//child.xsd?q#f"),
        ("../a//main.xsd", "./child.xsd", "../a//child.xsd"),
        ("a//main.xsd", "../child.xsd", "a/child.xsd"),
    ] {
        let source = INCLUDE.replace("child.xsd", location);
        let document = Document::parse_with_options(
            stream::adapters::StringEventReader::from_str(&source),
            &DocumentLoadOptions::new().with_base_uri(base),
            None,
        )
        .unwrap();
        let pending = request(Schema::compile(document).unwrap());
        assert_eq!(pending.location(), expected);
        let schema = pending
            .provide(Document::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(
            schema
                .validate(
                    &Document::parse(stream::adapters::StringEventReader::from_str("<n>42</n>"))
                        .unwrap()
                )
                .unwrap()
                .is_valid()
        );
    }
}

#[test]
fn schema_request_locations_have_one_spelling_per_resource() {
    for (base, location, expected) in [
        (None, "HTTP://Example.org/a", "http://example.org/a"),
        (None, "http://example.org/a", "http://example.org/a"),
        (
            Some("HTTP://User@Example.ORG:8080/x/main.xsd"),
            "%7Eb/%2e%2e/c%2fd%3f.xsd",
            "http://User@example.org:8080/x/c%2Fd%3F.xsd",
        ),
        (Some("dir/main.xsd"), "%61/%2E%2E/b.xsd", "dir/b.xsd"),
    ] {
        let source = INCLUDE.replace("child.xsd", location);
        let options = base.map_or_else(DocumentLoadOptions::new, |base| {
            DocumentLoadOptions::new().with_base_uri(base)
        });
        let document = Document::parse_with_options(
            stream::adapters::StringEventReader::from_str(&source),
            &options,
            None,
        )
        .unwrap();
        let pending = request(Schema::compile(document).unwrap());
        assert_eq!(pending.location(), expected, "{base:?} {location}");
    }
}

#[test]
fn schema_requests_reject_locations_with_control_or_format_characters() {
    for (base, location) in [
        (None, "child&#10;X-Injected: 1.xsd"),
        (Some("a/main.xsd"), "child&#10;X-Injected: 1.xsd"),
        (Some("a/main.xsd"), "child&#x202E;dsx.xsd"),
        (Some("a\u{85}/main.xsd"), "child.xsd"),
    ] {
        let source = INCLUDE.replace("child.xsd", location);
        let options = base.map_or_else(DocumentLoadOptions::new, |base| {
            DocumentLoadOptions::new().with_base_uri(base)
        });
        let document = Document::parse_with_options(
            stream::adapters::StringEventReader::from_str(&source),
            &options,
            None,
        )
        .unwrap();
        let error = Schema::compile(document).unwrap_err();
        assert!(matches!(error, CompilationError::Schema(_)), "{error:?}");
        assert!(error.to_string().contains("control characters"), "{error}");
    }
}

macro_rules! both {
    ($schema:ident, $check:ident, $body:block) => {{
        {
            type $schema = Schema;
            let $check = |schema: &Schema, input: &str| {
                schema.validate(&Document::parse(
                    exemel::stream::adapters::StringEventReader::from_str(&input),
                )?)
            };
            $body
        }
        {
            type $schema = SchemaForStreaming;
            let $check = |schema: &SchemaForStreaming, input: &str| {
                schema.validate_reader(stream::adapters::StringEventReader::from_str(input))
            };
            $body
        }
    }};
}

#[test]
fn documents_compile_and_validation_returns_complete_reports() {
    both!(S, check, {
        let schema = S::compile(Document::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(check(&schema, "<n>42</n>").unwrap().is_valid());
        assert!(!check(&schema, "<n>not-an-int</n>").unwrap().is_valid());
        for malformed in ["<n>", "<n>42</n><extra/>", "<n>42</n>trailing", ""] {
            assert!(
                matches!(check(&schema, malformed), Err(AssessmentError::Parse(_))),
                "{malformed}"
            );
        }
        let error =
            Document::parse(StringEventReader::from_str(&(format!("{XSD}<extra/>")))).unwrap_err();
        assert!(error.is_not_single_root(), "{error:?}");
        let error = Document::parse(StringEventReader::from_str("<xs:schema")).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
    });
}

#[test]
fn streaming_readers_accept_borrowed_trait_objects_and_document_events() {
    let schema = SchemaForStreaming::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    for (input, valid) in [("<n>&#55;</n>", true), ("<n>bad</n>", false)] {
        let mut reader = stream::adapters::StringEventReader::from_str(input);
        let borrowed: &mut dyn stream::adapters::EventReader<'_> = &mut reader;
        let report = schema.validate_reader(borrowed).unwrap();
        assert_eq!(report.is_valid(), valid);
        assert!(reader.next_event().is_none());
        let doc = Document::parse(stream::adapters::StringEventReader::from_str(input)).unwrap();
        assert_eq!(
            schema.validate_reader(doc.events()).unwrap().is_valid(),
            valid
        );
    }
}

#[test]
#[cfg(feature = "readonly-dom")]
fn readonly_documents_work_with_both_compilation_entry_points() {
    use exemel::dom::ReadOnlyDocument;

    both!(S, check, {
        let schema = S::compile(ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(check(&schema, "<n>7</n>").unwrap().is_valid());
        let schema = S::compile_with_options(
            ReadOnlyDocument::parse(StringEventReader::from_str(XSD)).unwrap(),
            SchemaOptions::new(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        assert!(!check(&schema, "<n>bad</n>").unwrap().is_valid());
    });
    let schema = Schema::compile(
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    for (input, valid) in [("<n>7</n>", true), ("<n>bad</n>", false)] {
        let doc =
            ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(input)).unwrap();
        assert_eq!(schema.validate(&doc).unwrap().is_valid(), valid);
    }
}

#[test]
fn references_are_explicit_requests_even_for_optional_imports() {
    both!(S, _check, {
        for xml in [
            INCLUDE,
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
                <xs:import namespace="urn:optional" schemaLocation="optional.xsd"/>
            </xs:schema>"#,
        ] {
            let step =
                S::compile(Document::parse(StringEventReader::from_str(xml)).unwrap()).unwrap();
            assert!(matches!(step, CompilationStep::Document(_)));
            let error = step.into_result().unwrap_err();
            assert!(
                matches!(
                    error,
                    CompilationError::Loading {
                        location: Some(_),
                        ..
                    }
                ),
                "{error:?}"
            );
        }
    });
}

#[test]
fn callers_supply_documents_and_preserve_loading_failures() {
    both!(S, check, {
        let CompilationStep::Document(request) = S::compile_with_options(
            Document::parse(StringEventReader::from_str(INCLUDE)).unwrap(),
            SchemaOptions::new(),
        )
        .unwrap() else {
            panic!("expected include request");
        };
        assert_eq!(request.location(), "child.xsd");
        assert_eq!(request.base_uri(), None);
        let schema = request
            .provide(Document::parse(StringEventReader::from_str(XSD)).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(check(&schema, "<n>7</n>").unwrap().is_valid());

        let expected = Error::invalid_encoding(Position::new(17, 3, 5)).with_context("loader");
        let CompilationStep::Document(request) =
            S::compile(Document::parse(StringEventReader::from_str(INCLUDE)).unwrap()).unwrap()
        else {
            panic!("expected include request");
        };
        let CompilationError::Loading { location, error } =
            request.fail(expected.clone()).unwrap_err()
        else {
            panic!("expected loading error");
        };
        assert_eq!(location.as_deref(), Some("child.xsd"));
        assert_eq!(error, expected);

        let optional = INCLUDE.replace("xs:include", r#"xs:import namespace="urn:optional""#);
        let CompilationStep::Document(request) =
            S::compile(Document::parse(StringEventReader::from_str(&optional)).unwrap()).unwrap()
        else {
            panic!("expected import request");
        };
        request.unavailable().unwrap().into_result().unwrap();
    });
}

#[test]
fn navigator_requests_resolve_bases_and_deduplicate_shared_dependencies() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xml:base="https://example.test/">
        <xs:include xml:base="nested/" schemaLocation="../left/common.xsd"/>
        <xs:include schemaLocation="right/common.xsd"/>
    </xs:schema>"#;
    let child = INCLUDE.replace("child.xsd", "../shared.xsd");
    both!(S, check, {
        let mut step =
            S::compile(Document::parse(StringEventReader::from_str(main)).unwrap()).unwrap();
        let mut seen = Vec::new();
        let schema = loop {
            step = match step {
                CompilationStep::Complete(schema) => break schema,
                CompilationStep::Document(request) => {
                    let xml = match request.location() {
                        "https://example.test/left/common.xsd" => {
                            assert_eq!(request.base_uri(), Some("https://example.test/nested/"));
                            child.as_str()
                        }
                        "https://example.test/right/common.xsd" => {
                            assert_eq!(request.base_uri(), Some("https://example.test/"));
                            child.as_str()
                        }
                        "https://example.test/shared.xsd" => {
                            assert_eq!(
                                request.base_uri(),
                                Some("https://example.test/left/common.xsd")
                            );
                            XSD
                        }
                        other => panic!("unexpected location {other}"),
                    };
                    seen.push(request.location().to_string());
                    request
                        .provide(Document::parse(StringEventReader::from_str(xml)).unwrap())
                        .unwrap()
                }
            };
        };
        assert_eq!(
            seen,
            [
                "https://example.test/left/common.xsd",
                "https://example.test/right/common.xsd",
                "https://example.test/shared.xsd",
            ]
        );
        assert!(check(&schema, "<n>42</n>").unwrap().is_valid());
        assert!(!check(&schema, "<n>bad</n>").unwrap().is_valid());
    });
}

#[test]
fn parsing_and_compilation_limits_are_independent() {
    let options = DocumentLoadOptions::from(DocumentOptions::from(
        ReaderOptions::default().with_max_document_size(XSD.len() - 1),
    ));
    assert_eq!(
        {
            let load_options: &DocumentLoadOptions = &options;
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    XSD,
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
    both!(S, _check, {
        S::compile(Document::parse(StringEventReader::from_str("<not-a-schema/>")).unwrap())
            .unwrap_err();
        for (settings, resource) in [
            (
                SchemaOptions::new().with_max_schema_documents(0),
                CompilationResource::SchemaDocuments,
            ),
            (
                SchemaOptions::new().with_max_schema_serialized_bytes(1),
                CompilationResource::SchemaSerializedBytes,
            ),
            (
                SchemaOptions::new().with_max_schema_requests(0),
                CompilationResource::SchemaRequests,
            ),
        ] {
            let error = S::compile_with_options(
                Document::parse(StringEventReader::from_str(INCLUDE)).unwrap(),
                settings,
            )
            .unwrap_err();
            assert!(
                matches!(error, CompilationError::ResourceLimit { resource: actual, .. } if actual == resource)
            );
        }
    });
    let reader = ReaderOptions::default().with_max_document_size(2);
    assert_eq!(
        {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(reader));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    "<n>7</n>",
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
    let streaming = SchemaForStreaming::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    assert_eq!(
        streaming
            .validate_reader(stream::adapters::StringEventReader::from_str_with_options(
                "<n>7</n>", &reader
            ))
            .unwrap_err()
            .category(),
        ErrorCategory::ResourceLimit,
    );
}

#[test]
fn streaming_compilation_rejects_unsupported_schemas_before_validation() {
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="n"><xs:complexType><xs:choice>
            <xs:element name="a" type="xs:string"/>
            <xs:element name="b" type="xs:string"/>
        </xs:choice></xs:complexType></xs:element>
    </xs:schema>"#;
    let schema = Schema::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(xsd)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    assert!(
        schema
            .validate(&Document::parse(StringEventReader::from_str("<n><a/></n>")).unwrap())
            .unwrap()
            .is_valid()
    );
    assert!(matches!(
        SchemaForStreaming::compile(Document::parse(StringEventReader::from_str(xsd)).unwrap()),
        Err(CompilationError::Streaming(_))
    ));
}

#[test]
fn supplied_documents_participate_in_redefinition() {
    let main = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:redefine xml:base="types/" schemaLocation="base.xsd">
            <xs:complexType name="value"><xs:complexContent><xs:extension base="value">
                <xs:sequence><xs:element name="b" type="xs:string"/></xs:sequence>
            </xs:extension></xs:complexContent></xs:complexType>
        </xs:redefine>
        <xs:element name="n" type="value"/>
    </xs:schema>"#;
    let base = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:complexType name="value"><xs:sequence>
            <xs:element name="a" type="xs:string"/>
        </xs:sequence></xs:complexType>
    </xs:schema>"#;
    let CompilationStep::Document(request) = Schema::compile(
        Document::parse(stream::adapters::StringEventReader::from_str(main)).unwrap(),
    )
    .unwrap() else {
        panic!("expected base schema");
    };
    assert_eq!(request.location(), "types/base.xsd");
    assert_eq!(request.base_uri(), Some("types/"));
    let schema = request
        .provide(Document::parse(stream::adapters::StringEventReader::from_str(base)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    assert!(
        schema
            .validate(&Document::parse(StringEventReader::from_str("<n><a/><b/></n>")).unwrap())
            .unwrap()
            .is_valid()
    );
    assert!(
        !schema
            .validate(&Document::parse(StringEventReader::from_str("<n><a/></n>")).unwrap())
            .unwrap()
            .is_valid()
    );
}

#[cfg(feature = "std")]
mod files {
    use super::*;
    use crate::scratch_dir::ScratchDir;
    use exemel::dom::Navigator;
    use exemel::stream::adapters::IoEventReader;
    use std::fs;
    use std::path::{Path, PathBuf};

    struct Fixture(ScratchDir);

    impl Fixture {
        fn new() -> Self {
            Self(ScratchDir::new())
        }

        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.path().join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    fn utf16(text: &str) -> Vec<u8> {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    fn load_document(path: &Path) -> Result<Document, Error> {
        stream::adapters::IoEventReader::from_file(path).and_then(Document::parse)
    }

    #[test]
    fn callers_load_encoded_schema_files_and_validation_checks_complete_input() {
        let fixture = Fixture::new();
        let schema_file = fixture.write("main.xsd", utf16(XSD));
        let good = fixture.write("good.xml", utf16("<n>42</n>"));
        let bad = fixture.write("bad.xml", utf16("<n>bad</n>"));
        let trailing = fixture.write("trailing.xml", utf16("<n>42</n><other/>"));
        let broken = fixture.write("broken.xml", "<n>");
        let missing = fixture.0.path().join("missing");
        let error = load_document(&missing).unwrap_err();
        assert_eq!(error.category(), ErrorCategory::Io);
        let error = load_document(&trailing).unwrap_err();
        assert!(error.is_not_single_root(), "{error:?}");
        let error = {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::from(ReaderOptions::default().with_max_document_size(2)),
            );
            IoEventReader::from_file_with_options(
                &schema_file,
                load_options.document_options().reader_options(),
            )
            .and_then(|reader| Document::parse_with_options(reader, load_options, None))
        }
        .unwrap_err();
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
        let schema = Schema::compile(load_document(&schema_file).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        let streaming = SchemaForStreaming::compile(load_document(&schema_file).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(
            schema
                .validate(&load_document(&good).unwrap())
                .unwrap()
                .is_valid()
        );
        assert!(
            !schema
                .validate(&load_document(&bad).unwrap())
                .unwrap()
                .is_valid()
        );
        assert!(
            streaming
                .validate_reader(stream::adapters::IoEventReader::from_file(&good).unwrap())
                .unwrap()
                .is_valid()
        );
        assert!(
            !streaming
                .validate_reader(stream::adapters::IoEventReader::from_file(&bad).unwrap())
                .unwrap()
                .is_valid()
        );
        for path in [&trailing, &broken, &missing] {
            let error = load_document(path).unwrap_err();
            let category = if path == &missing {
                ErrorCategory::Io
            } else {
                ErrorCategory::InvalidInput
            };
            assert_eq!(error.category(), category);
            let error = stream::adapters::IoEventReader::from_file(path)
                .map_err(AssessmentError::from)
                .and_then(|reader| streaming.validate_reader(reader))
                .unwrap_err();
            let AssessmentError::Parse(error) = error else {
                panic!("expected parse/loading failure, got {error:?}");
            };
            assert_eq!(error.category(), category);
        }
        let error = streaming
            .validate_reader(
                stream::adapters::IoEventReader::from_file_with_options(
                    &good,
                    &ReaderOptions::default().with_max_document_size(2),
                )
                .unwrap(),
            )
            .unwrap_err();
        let AssessmentError::Parse(error) = error else {
            panic!("expected reader limit, got {error:?}");
        };
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    }

    #[test]
    fn caller_loaded_files_leave_schema_dependencies_to_the_caller() {
        let fixture = Fixture::new();
        let main = fixture.write("main #%.xsd", INCLUDE);
        let child = fixture.write("child.xsd", XSD);
        both!(S, check, {
            let document = IoEventReader::from_file(&main)
                .and_then(Document::parse)
                .unwrap();
            let base_uri = Navigator::base_uri(&document).unwrap().to_owned();
            let directory = base_uri.rsplit_once('/').unwrap().0;
            let CompilationStep::Document(request) = S::compile(document).unwrap() else {
                panic!("expected dependency request");
            };
            assert_eq!(request.location(), format!("{directory}/child.xsd"));
            assert_eq!(request.base_uri(), Some(base_uri.as_str()));
            let schema = request
                .provide(
                    IoEventReader::from_file(&child)
                        .and_then(Document::parse)
                        .unwrap(),
                )
                .unwrap()
                .into_result()
                .unwrap();
            assert!(check(&schema, "<n>42</n>").unwrap().is_valid());
        });
    }
}

const CAFE_XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
<xs:element name="café" type="xs:int"/>
</xs:schema>"#;

#[test]
fn schema_resolver_accepts_a_complete_schema() {
    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(CAFE_XSD)).unwrap(),
        SchemaOptions::default(),
    )
    .unwrap();
    compiler
        .into_result()
        .unwrap()
        .validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str("<café>42</café>"),
        ))
        .unwrap();
}

#[test]
fn complete_and_chunked_instances_have_identical_full_schema_results() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    for xml in ["<café>42</café>", "<café>invalid</café>", "<café>"] {
        let expected = schema.validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str(xml),
        ));
        let doc = parse_chunks(
            ByteParser::new().unwrap(),
            xml.chars().map(|ch| ch.to_string()),
        );
        let actual = schema.validate_loaded_document(doc);
        assert_eq!(actual.is_ok(), expected.is_ok(), "{xml}");
        if let (Err(actual), Err(expected)) = (actual, expected) {
            assert_eq!(
                mem::discriminant(&actual),
                mem::discriminant(&expected),
                "{xml}"
            );
            match (actual, expected) {
                (AssessmentError::Processing(actual), AssessmentError::Processing(expected)) => {
                    assert_eq!(
                        actual.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        expected.iter().map(ToString::to_string).collect::<Vec<_>>(),
                        "{xml}"
                    );
                }
                (actual, expected) => assert_eq!(actual.to_string(), expected.to_string(), "{xml}"),
            }
        }
    }
}

#[test]
fn finishing_without_any_input_reports_a_parse_error() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    let error = schema
        .validate_loaded_document(finish(ByteParser::new().unwrap()))
        .unwrap_err();
    assert!(matches!(error, AssessmentError::Parse(_)), "{error:?}");
}

#[test]
fn validation_errors_expose_findings_and_sources() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    let AssessmentError::Processing(errors) = schema
        .validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str("<café>not-a-number</café>"),
        ))
        .unwrap_err()
    else {
        panic!("invalid number must produce validation findings");
    };
    assert!(!errors.is_empty());
    assert_eq!(errors.len(), errors.as_slice().len());
    assert_eq!(errors.clone().into_iter().count(), errors.len());
    assert!(AssessmentError::Processing(errors).source().is_none());
    let error = AssessmentError::Parse(Error::well_formedness(Position::START));
    assert!(error.source().is_none());
    let error =
        AssessmentError::Parse(Error::well_formedness(Position::START).with_source(fmt::Error));
    assert!(error.source().unwrap().is::<fmt::Error>());
}

#[test]
fn caller_supplied_schema_hint_requests_its_location() {
    let hint = SchemaHint::new(None, "main.xsd");
    assert_eq!(hint.namespace(), None);
    assert_eq!(hint.location(), "main.xsd");
    let namespaced = SchemaHint::new(Some("urn:other"), String::from("other.xsd"));
    assert_eq!(namespaced.namespace(), Some("urn:other"));
    assert_eq!(namespaced.location(), "other.xsd");
    let compiler = Schema::compile_with_options(
        ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                targetNamespace="urn:other"/>"#,
        ))
        .unwrap(),
        SchemaOptions::default().with_hints([hint]),
    )
    .unwrap();
    let pending = request(compiler);
    assert_eq!(pending.location(), "main.xsd");
    let compiler = pending
        .provide(
            ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(CAFE_XSD))
                .unwrap(),
        )
        .unwrap();
    let schema = compiler.into_result().unwrap();
    schema
        .validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str("<café>42</café>"),
        ))
        .unwrap();
}

#[test]
fn schema_hint_iterators_preserve_request_order_and_accept_empty_inputs() {
    let hints = [
        SchemaHint::new(Some("urn:a"), "a.xsd"),
        SchemaHint::new(Some("urn:b"), "b.xsd"),
    ];
    let source = Document::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap();
    let mut compiler = Schema::compile_with_options(
        source,
        SchemaOptions::default().with_hints(hints.iter().rev().cloned()),
    )
    .unwrap();
    for (namespace, location) in [("urn:b", "b.xsd"), ("urn:a", "a.xsd")] {
        let pending = request(compiler);
        assert_eq!(pending.location(), location);
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="{namespace}">
                <xs:element name="item" type="xs:int"/></xs:schema>"#
        );
        compiler = pending
            .provide(
                Document::parse(stream::adapters::StringEventReader::from_str(&schema)).unwrap(),
            )
            .unwrap();
    }
    let schema = compiler.into_result().unwrap();
    for namespace in ["urn:a", "urn:b"] {
        schema
            .validate_loaded_document(Document::parse(
                stream::adapters::StringEventReader::from_str(&format!(
                    r#"<item xmlns="{namespace}">42</item>"#
                )),
            ))
            .unwrap();
    }
    let source = Document::parse(stream::adapters::StringEventReader::from_str(XSD)).unwrap();
    let schema =
        Schema::compile_with_options(source, SchemaOptions::default().with_hints(iter::empty()))
            .unwrap()
            .into_result()
            .unwrap();
    schema
        .validate_loaded_document(Document::parse(
            stream::adapters::StringEventReader::from_str("<n>42</n>"),
        ))
        .unwrap();
}

#[test]
fn caller_resolves_chunked_resources_before_validation() {
    fn parse_with_answer<'a>(
        chunks: impl IntoIterator<Item = &'a str>,
        answer: &str,
    ) -> exemel::Result<Document> {
        let mut parser = ByteParser::with_resource_requests(&(ReaderOptions::default()).into())?;
        let mut requested = false;
        for chunk in chunks {
            let mut operation = parser.push(chunk)?;
            while let Some(item) = operation.next_item() {
                let ParserItem::Resource(request) = item? else {
                    panic!("push must not complete the document");
                };
                assert_eq!(request.system_id(), "external.dtd");
                assert!(!requested);
                requested = true;
                request.provide(answer);
            }
        }
        assert!(requested);
        finish(parser)
    }

    let schema = crate::support::compile_str(CAFE_XSD.replace("café", "cafe"), |_| None).unwrap();
    let xml = "<!DOCTYPE cafe SYSTEM 'external.dtd'><cafe>&number;</cafe>";
    let answer = "<!ENTITY number '42'>";
    let expected = schema
        .validate(&parse_with_answer([xml], answer).unwrap())
        .expect("assessment completed")
        .into_result();
    assert!(expected.is_ok());

    let chunked = parse_with_answer(xml.split_inclusive([' ', '>', ';']), answer);
    assert_eq!(
        schema.validate_loaded_document(chunked).is_ok(),
        expected.is_ok()
    );

    let error = parse_with_answer([xml], "<!ENTITY").unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);

    let expected = schema
        .validate(&parse_with_answer([xml], "<!ENTITY number 'wrong'>").unwrap())
        .expect("assessment completed")
        .into_result()
        .unwrap_err();
    let actual = schema
        .validate(
            &ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(
                "<cafe>wrong</cafe>",
            ))
            .unwrap(),
        )
        .expect("assessment completed")
        .into_result()
        .unwrap_err();
    assert_eq!(actual.to_string(), expected.to_string());

    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
            .is_err()
    );
}

#[test]
fn utf8_text_chunks_preserve_validation_results() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    for xml in ["<café>42</café>", "<café>invalid</café>", "<café>"] {
        let expected = schema.validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str(xml),
        ));
        let (before, rest) = xml.split_at(xml.find('é').unwrap());
        let (accent, after) = rest.split_at('é'.len_utf8());
        let doc = parse_chunks(ByteParser::new().unwrap(), [before, accent, after]);
        let actual = schema.validate_loaded_document(doc);
        assert_eq!(actual.is_ok(), expected.is_ok(), "{xml}");
        if let (Err(actual), Err(expected)) = (actual, expected) {
            assert_eq!(
                mem::discriminant(&actual),
                mem::discriminant(&expected),
                "{xml}"
            );
            assert_eq!(actual.to_string(), expected.to_string(), "{xml}");
        }
    }
}

#[test]
fn utf8_text_chunks_enforce_byte_size_limit() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    let xml = "<café>42</café>";
    let chunks = ["<caf", "é", ">42</café>"];
    let limited = ByteParser::with_options(
        &(ReaderOptions::default().with_max_document_size(xml.len() - 1)).into(),
    )
    .unwrap();
    let failure = parse_chunks(limited, chunks).unwrap_err();
    assert!(failure.to_string().contains("document size limit exceeded"));

    let exact = ByteParser::with_options(
        &(ReaderOptions::default().with_max_document_size(xml.len())).into(),
    )
    .unwrap();
    let doc = parse_chunks(exact, chunks).unwrap();
    schema
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap();
}

#[cfg(feature = "readonly-dom")]
#[test]
fn caller_can_validate_a_chunked_read_only_document() {
    use exemel::dom::ReadOnlyByteParser;

    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    for value in ["42", "invalid"] {
        let mut parser = ReadOnlyByteParser::new().unwrap();
        let end = format!("{value}</café>");
        for chunk in ["<café>", end.as_str()] {
            assert!(parser.push(chunk).unwrap().next_item().is_none());
        }
        let mut completion = parser.finish().unwrap();
        let ParserItem::Complete(doc) = completion.next_item().unwrap().unwrap() else {
            panic!("unexpected resource request");
        };
        let actual = schema
            .validate(&doc)
            .expect("assessment completed")
            .into_result()
            .err()
            .map(|error| error.to_string());
        let expected = schema
            .validate(
                &ReadOnlyDocument::parse(stream::adapters::StringEventReader::from_str(
                    &(format!("<café>{value}</café>")),
                ))
                .unwrap(),
            )
            .expect("assessment completed")
            .into_result()
            .err()
            .map(|error| error.to_string());
        assert_eq!(actual, expected, "{value}");
    }
}

#[test]
fn chunked_validation_parses_dtd_and_reports_errors_before_finish() {
    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    let xml = "<!DOCTYPE café [<!ENTITY number '42'>]><café>&number;</café>";
    let doc = parse_chunks(
        ByteParser::new().unwrap(),
        [
            "<!DOCTYPE caf",
            "é",
            " [<!ENTITY number '42'>]>",
            "<caf",
            "é",
            ">&number;</café>",
        ],
    );
    assert_eq!(
        schema.validate_loaded_document(doc).is_ok(),
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
            .is_ok()
    );

    let mut malformed = ByteParser::new().unwrap();
    let error = malformed
        .push("<café><other></café>")
        .unwrap()
        .next_item()
        .unwrap()
        .unwrap_err();
    assert!(error.is_mismatched_end_tag(), "{error}");
}

#[cfg(feature = "std")]
#[test]
fn io_instances_detect_encoding_and_retain_full_schema_semantics() {
    use std::io::Cursor;

    let schema = crate::support::compile_str(CAFE_XSD, |_| None).unwrap();
    let text = "<?xml version=\"1.0\" encoding=\"UTF-16\"?><café>42</café>";
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    let document = parse_events(&mut stream::adapters::IoEventReader::from_reader(
        Cursor::new(bytes),
    ))
    .unwrap();
    schema
        .validate(&document)
        .expect("assessment completed")
        .into_result()
        .unwrap();

    let invalid = "<café>wrong</café>";
    let document = parse_events(&mut stream::adapters::IoEventReader::from_reader(
        invalid.as_bytes(),
    ))
    .unwrap();
    assert_eq!(
        schema
            .validate(&document)
            .expect("assessment completed")
            .into_result()
            .unwrap_err()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        crate::support::invalid_messages(
            schema
                .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                    invalid
                )))
                .unwrap_err()
        )
    );
    let error = parse_events(&mut stream::adapters::IoEventReader::from_reader(
        "<café>".as_bytes(),
    ))
    .unwrap_err();
    assert!(error.is_unexpected_eof(), "{error:?}");
}

#[cfg(feature = "std")]
#[test]
fn io_instance_failure_is_reported_while_parsing() {
    use std::io::{self, Read};

    struct Failing;
    impl Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("read failed"))
        }
    }
    let error =
        parse_events(&mut stream::adapters::IoEventReader::from_reader(Failing)).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::Io);
    let error = parse_events(&mut stream::adapters::IoEventReader::from_reader(
        b"\xff".as_slice(),
    ))
    .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
}

#[test]
fn event_reader_document_validation_matches_string_validation() {
    use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root">
        <xs:complexType><xs:sequence>
          <xs:element name="n" type="xs:int" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;

    // Valid instance: event-reader document and string validation agree (both Ok).
    let ok = "<root><n>1</n><n>2</n></root>";
    let schema = crate::support::compile_str(xsd, |_| None).unwrap();
    let mut r = StringEventReader::from_str_with_options(ok, &ReaderOptions::default());
    let doc = crate::support::parse_events(&mut r).unwrap();
    assert!(
        schema
            .validate(&doc)
            .expect("assessment completed")
            .into_result()
            .is_ok()
    );
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(ok)))
            .is_ok()
    );

    // Invalid instance: a non-integer child is also reported from the event-reader document.
    let bad = "<root><n>x</n></root>";
    let mut r = StringEventReader::from_str_with_options(bad, &ReaderOptions::default());
    let doc = crate::support::parse_events(&mut r).unwrap();
    let stream_err = schema
        .validate(&doc)
        .expect("assessment completed")
        .into_result()
        .unwrap_err();
    let string_err = schema
        .validate_loaded_document(ReadOnlyDocument::parse(
            stream::adapters::StringEventReader::from_str(bad),
        ))
        .unwrap_err();
    assert!(!stream_err.is_empty());
    assert_eq!(
        stream_err
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        invalid_messages(string_err)
    );
}

#[test]
fn version_excluded_main_schema_resolves_relative_hints_against_document_base_uri() {
    use exemel::xsd::SchemaVersion;

    let main = Document::parse_with_options(
        StringEventReader::from_str(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                xmlns:vc="http://www.w3.org/2007/XMLSchema-versioning"
                vc:minVersion="1.1"/>"#,
        ),
        &DocumentLoadOptions::new().with_base_uri("https://example.com/dir/main.xsd"),
        None,
    )
    .unwrap();
    let step = Schema::compile_with_options(
        main,
        SchemaOptions::default()
            .with_version(SchemaVersion::Xsd10)
            .with_hints([SchemaHint::new(Some("urn:hint"), "hint.xsd")]),
    )
    .unwrap();
    let pending = request(step);
    assert_eq!(pending.location(), "https://example.com/dir/hint.xsd");
    let hinted = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:hint">
        <xs:element name="n" type="xs:int"/>
    </xs:schema>"#;
    let schema = pending
        .provide(Document::parse(StringEventReader::from_str(hinted)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    assert!(
        schema
            .validate(
                &Document::parse(StringEventReader::from_str(r#"<n xmlns="urn:hint">42</n>"#))
                    .unwrap()
            )
            .unwrap()
            .is_valid()
    );
}
