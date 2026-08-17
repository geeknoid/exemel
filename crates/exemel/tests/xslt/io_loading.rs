#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::io_input::{Input, assert_io_source};
use crate::xslt_collected::{CollectTransform, collect};
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::stream::{
    ReaderOptions,
    adapters::{IoEventReader, StringEventReader},
};
use exemel::xslt::CompilationError;
use exemel::xslt::{
    OutputFormat, StreamingTransformationOptions, Stylesheet, StylesheetForStreaming,
    TransformationItem, TransformationOptions,
};
use std::num::NonZero;

const SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
    <xsl:output method="xml" omit-xml-declaration="yes"/>
    <xsl:template match="/"><xsl:message>start</xsl:message><out><xsl:apply-templates select="items/item"/></out></xsl:template>
    <xsl:template match="item"><value><xsl:value-of select="@id"/></value></xsl:template>
</xsl:stylesheet>"#;
const INPUT: &str = "<items><item id='7'/></items>";

#[test]
fn explicit_readers_preserve_encoding_interrupts_output_and_messages() {
    let memory = FixedBlockMemory::new(NonZero::new(16).unwrap());
    let sheet = Stylesheet::compile(
        Document::parse(IoEventReader::from_reader(Input::new(SHEET))).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let streaming = StylesheetForStreaming::compile(
        Document::parse(IoEventReader::from_reader(Input::new(SHEET))).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let input = Document::parse(IoEventReader::from_reader(Input::new(INPUT))).unwrap();
    let result = sheet.collect_transform(&input).unwrap();
    assert_eq!(result.output(), "<out><value>7</value></out>");
    assert_eq!(result.messages(), ["start"]);
    let result = streaming
        .transform_reader(IoEventReader::from_reader(Input::new(INPUT)), &memory)
        .unwrap();
    assert_eq!(result.output().to_vec(), b"<out><value>7</value></out>");
    assert_eq!(result.messages(), ["start"]);
    for input in ["<items>", "<items/><!--", "<items/><extra/>"] {
        streaming
            .transform_reader(IoEventReader::from_reader(Input::new(input)), &memory)
            .unwrap_err();
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap_err();
    }
    assert_io_source(
        &streaming
            .transform_reader(IoEventReader::from_reader(Input::failing(INPUT)), &memory)
            .unwrap_err(),
    );
    assert_io_source(
        &Document::parse(IoEventReader::from_reader(Input::failing(SHEET))).unwrap_err(),
    );
    assert_eq!(
        collect(
            sheet.transform_with_options(
                &input,
                TransformationOptions::new().with_output_format(OutputFormat::Text),
                &memory,
            ),
            &|_| Ok(None)
        )
        .unwrap()
        .output(),
        "7"
    );
    assert_eq!(
        streaming
            .transform_reader_with_options(
                IoEventReader::from_reader(Input::new(INPUT)),
                &StreamingTransformationOptions::new().with_output_format(OutputFormat::Text),
                &memory
            )
            .unwrap()
            .output()
            .to_vec(),
        b"7"
    );
    let error = streaming
        .transform_reader(IoEventReader::from_reader(Input::failing(INPUT)), &memory)
        .unwrap_err();
    assert_eq!(error.messages(), ["start"]);
    let options = ReaderOptions::default().with_max_document_size(8);
    assert_eq!(
        streaming
            .transform_reader(
                IoEventReader::from_reader_with_options(Input::new(INPUT), &options),
                &memory
            )
            .unwrap_err()
            .category(),
        ErrorCategory::ResourceLimit,
    );
    assert_eq!(
        streaming
            .transform_reader(IoEventReader::from_reader(Input::new(INPUT)), &memory)
            .unwrap()
            .output()
            .to_vec(),
        b"<out><value>7</value></out>",
    );
}

#[test]
fn reader_compilation_resolves_xml_base_for_module_requests() {
    let input = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0" xml:base="https://example.test/nested/">
        <xsl:include href="sheet.xsl"/></xsl:stylesheet>"#;
    let CompilationStep::Document(request) = Stylesheet::compile(
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap(),
    )
    .unwrap() else {
        panic!("missing request")
    };
    assert_eq!(request.location(), "https://example.test/nested/sheet.xsl");
    request
        .provide(Document::parse(IoEventReader::from_reader(Input::new(SHEET))).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let CompilationStep::Document(request) = StylesheetForStreaming::compile(
        Document::parse(IoEventReader::from_reader(Input::new(input))).unwrap(),
    )
    .unwrap() else {
        panic!("missing request")
    };
    assert_eq!(request.location(), "https://example.test/nested/sheet.xsl");
    let error = request
        .provide(Document::parse(IoEventReader::from_reader(Input::new(SHEET))).unwrap())
        .unwrap_err();
    assert!(matches!(error, CompilationError::Streaming(_)));
}

#[test]
fn reader_transformations_answer_auxiliary_requests_and_honor_xml_base() {
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
            <xsl:output method="text"/>
            <xsl:template match="/"><xsl:value-of select="document(/r/@href, /r)/data"/></xsl:template>
        </xsl:stylesheet>"#)).unwrap()).unwrap().into_result().unwrap();
    let memory = FixedBlockMemory::new(NonZero::new(16).unwrap());
    let mut calls = 0;
    let input = Document::parse(IoEventReader::from_reader(Input::new(
        "<r xml:base='https://example.test/input/main.xml' href='aux.xml'/>",
    )))
    .unwrap();
    let mut output = Vec::new();
    for item in sheet.transform(&input, &memory) {
        match item.unwrap() {
            TransformationItem::Document(request) => {
                assert_eq!(request.location(), "https://example.test/input/aux.xml");
                calls += 1;
                request
                    .provide(
                        Document::parse(StringEventReader::from_str("<data>loaded</data>"))
                            .unwrap(),
                    )
                    .unwrap();
            }
            TransformationItem::Output(bytes) => output.extend(bytes.to_vec()),
            TransformationItem::Message(_) => panic!("unexpected message"),
        }
    }
    assert_eq!(output, b"loaded");
    assert_eq!(calls, 1);
}
