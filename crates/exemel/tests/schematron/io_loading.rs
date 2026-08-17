#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::io_input::{Input, assert_io_source};
use crate::schematron_collected::collect_report;
use exemel::compile::CompilationStep;
use exemel::dom::DocumentOptions;
use exemel::dom::{DocumentLoadOptions, ReadOnlyDocument as Document};
use exemel::schematron::{
    CompilationError, Schematron, SchematronForStreaming, ValidationItem, ValidationOptions,
    ValidationReport,
};
use exemel::stream::{
    ReaderOptions,
    adapters::{IoEventReader, StringEventReader},
};
const SCHEMA: &str = "<schema><pattern><rule context='item'><assert test='@id'>missing id</assert></rule></pattern></schema>";

#[test]
fn both_reader_variants_validate_and_discard_partial_reports_on_errors() {
    let schema = Document::parse(IoEventReader::from_reader(Input::new(SCHEMA)))
        .map_err(CompilationError::from)
        .and_then(Schematron::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    let streaming = Document::parse(IoEventReader::from_reader(Input::new(SCHEMA)))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap();
    assert!(
        !collect_report(schema.validate(
            &Document::parse(IoEventReader::from_reader(Input::new("<item/>"))).unwrap()
        ))
        .unwrap()
        .is_valid()
    );
    assert!(
        !streaming
            .validate_reader(IoEventReader::from_reader(Input::new("<item/>")))
            .unwrap()
            .is_valid()
    );
    assert!(
        collect_report(schema.validate_with_options(
            &Document::parse(IoEventReader::from_reader(Input::new("<item id='1'/>"))).unwrap(),
            ValidationOptions::default(),
        ))
        .unwrap()
        .is_valid()
    );
    assert!(
        streaming
            .validate_reader(IoEventReader::from_reader_with_options(
                Input::new("<item id='1'/>"),
                &ReaderOptions::default()
            ))
            .unwrap()
            .is_valid()
    );
    for input in ["<item>", "<item/><!--", "<item/><extra/>"] {
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap_err();
        streaming
            .validate_reader(IoEventReader::from_reader(Input::new(input)))
            .unwrap_err();
    }
    assert_io_source(
        &Document::parse(IoEventReader::from_reader(Input::failing("<item/>"))).unwrap_err(),
    );
    assert_io_source(
        &streaming
            .validate_reader(IoEventReader::from_reader(Input::failing("<item/>")))
            .unwrap_err(),
    );
    assert_io_source(
        &Document::parse(IoEventReader::from_reader(Input::failing(SCHEMA)))
            .map_err(CompilationError::from)
            .and_then(Schematron::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err(),
    );
    assert_io_source(
        &Document::parse(IoEventReader::from_reader(Input::failing(SCHEMA)))
            .map_err(CompilationError::from)
            .and_then(SchematronForStreaming::compile)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap_err(),
    );
    let limited = ReaderOptions::default().with_max_document_size(2);
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(limited));
        Document::parse_with_options(
            IoEventReader::from_reader_with_options(
                Input::new("<item/>"),
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap_err();
    streaming
        .validate_reader(IoEventReader::from_reader_with_options(
            Input::new("<item/>"),
            &limited,
        ))
        .unwrap_err();
}

#[test]
fn caller_loaded_schematron_documents_preserve_xml_base_on_requests() {
    let input = "<schema xml:base='nested/'><include href='rules.sch'/></schema>";
    let rules =
        "<pattern><rule context='item'><assert test='@id'>missing id</assert></rule></pattern>";
    Document::parse(IoEventReader::from_reader(Input::new(input)))
        .map_err(CompilationError::from)
        .and_then(Schematron::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap_err();
    Document::parse(IoEventReader::from_reader(Input::new(input)))
        .map_err(CompilationError::from)
        .and_then(SchematronForStreaming::compile)
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap_err();
    let CompilationStep::Document(request) = Schematron::compile(
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    assert_eq!(request.location(), "nested/rules.sch");
    assert_eq!(request.base_uri(), Some("nested/"));
    request
        .provide(Document::parse(IoEventReader::from_reader(Input::new(rules))).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let CompilationStep::Document(request) = SchematronForStreaming::compile(
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap(),
    )
    .unwrap() else {
        panic!("expected include");
    };
    assert_eq!(request.location(), "nested/rules.sch");
    assert_eq!(request.base_uri(), Some("nested/"));
    request
        .provide(Document::parse(IoEventReader::from_reader(Input::new(rules))).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
}

#[test]
fn reader_loaded_documents_support_auxiliary_requests() {
    let schema = Document::parse(StringEventReader::from_str("<schema><pattern><rule context='item'><assert test=\"document('aux.xml')/stock/@ok\">missing stock</assert></rule></pattern></schema>")).map_err(CompilationError::from).and_then(Schematron::compile).and_then(CompilationStep::<_, CompilationError>::into_result).unwrap();
    let mut calls = 0;
    let doc = Document::parse(IoEventReader::from_reader(Input::new("<item/>"))).unwrap();
    let mut messages = Vec::new();
    for item in schema.validate(&doc) {
        match item.unwrap() {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => {
                assert_eq!(request.location(), "aux.xml");
                calls += 1;
                request
                    .provide(
                        Document::parse(StringEventReader::from_str("<stock ok='yes'/>")).unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    let report: ValidationReport = messages.into_iter().collect();
    assert_eq!(calls, 1);
    assert!(report.is_valid());
}
