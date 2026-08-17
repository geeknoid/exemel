#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::io_input::{Input, assert_io_source};
use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::{ReaderOptions, adapters::IoEventReader};
use exemel::xsd::AssessmentError;
use exemel::xsd::{CompilationError, Schema, SchemaForStreaming, SchemaOptions};

const SCHEMA: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="n" type="xs:int"/></xs:schema>"#;

macro_rules! both {
    ($schema:ident, $check:ident, $body:block) => {{
        {
            type $schema = Schema;
            let $check = |schema: &Schema, input: Input, options: &ReaderOptions| {
                schema.validate(&{
                    let load_options: &exemel::dom::DocumentLoadOptions =
                        &DocumentLoadOptions::from(exemel::dom::DocumentOptions::from(*options));
                    Document::parse_with_options(
                        IoEventReader::from_reader_with_options(
                            input,
                            load_options.document_options().reader_options(),
                        ),
                        load_options,
                        None,
                    )
                }?)
            };
            $body
        }
        {
            type $schema = SchemaForStreaming;
            let $check = |schema: &SchemaForStreaming, input: Input, options: &ReaderOptions| {
                schema.validate_reader(IoEventReader::from_reader_with_options(input, options))
            };
            $body
        }
    }};
}

#[test]
fn reader_compilation_and_validation_match_both_schema_types() {
    both!(S, check, {
        let schema = Document::parse(IoEventReader::from_reader(Input::new(SCHEMA)))
            .map_err(CompilationError::from)
            .and_then(S::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap();
        assert!(
            check(&schema, Input::new("<n>7</n>"), &ReaderOptions::default())
                .unwrap()
                .is_valid()
        );
        assert!(
            !check(&schema, Input::new("<n>bad</n>"), &ReaderOptions::default())
                .unwrap()
                .is_valid()
        );
        let schema = S::compile_with_options(
            Document::parse(IoEventReader::from_reader(Input::new(SCHEMA))).unwrap(),
            SchemaOptions::new(),
        )
        .unwrap()
        .into_result()
        .unwrap();
        assert!(
            check(&schema, Input::new("<n>7</n>"), &ReaderOptions::default())
                .unwrap()
                .is_valid()
        );
        for input in ["<n>", "<n>7</n><!--", "<n>7</n><extra/>"] {
            let error = check(&schema, Input::new(input), &ReaderOptions::default()).unwrap_err();
            assert!(matches!(error, AssessmentError::Parse(_)), "{error:?}");
        }
        assert_io_source(
            &check(
                &schema,
                Input::failing("<n>7</n>"),
                &ReaderOptions::default(),
            )
            .unwrap_err(),
        );
        assert_io_source(
            &Document::parse(IoEventReader::from_reader(Input::failing(SCHEMA)))
                .map_err(CompilationError::from)
                .and_then(S::compile)
                .and_then(CompilationStep::<_, CompilationError>::into_result)
                .unwrap_err(),
        );
        let error = check(
            &schema,
            Input::new("<n>7</n>"),
            &ReaderOptions::default().with_max_document_size(2),
        )
        .unwrap_err();
        let AssessmentError::Parse(error) = error else {
            panic!("expected reader limit, got {error:?}");
        };
        assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    });
}

#[test]
fn caller_loaded_reader_documents_leave_dependencies_to_the_caller() {
    let input = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xml:base="nested/">
        <xs:include schemaLocation="child.xsd"/></xs:schema>"#;
    both!(S, check, {
        let error = Document::parse(IoEventReader::from_reader(Input::new(input)))
            .map_err(CompilationError::from)
            .and_then(S::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err();
        assert!(
            matches!(error, CompilationError::Loading { .. }),
            "{error:?}"
        );
        let CompilationStep::Document(request) =
            S::compile(Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap())
                .unwrap()
        else {
            panic!("expected include");
        };
        assert_eq!(request.location(), "nested/child.xsd");
        assert_eq!(request.base_uri(), Some("nested/"));
        let schema = request
            .provide(Document::parse(IoEventReader::from_reader(Input::new(SCHEMA))).unwrap())
            .unwrap()
            .into_result()
            .unwrap();
        assert!(
            check(&schema, Input::new("<n>7</n>"), &ReaderOptions::default())
                .unwrap()
                .is_valid()
        );
    });
}
