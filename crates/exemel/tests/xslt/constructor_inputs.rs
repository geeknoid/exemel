#![expect(clippy::unwrap_used, reason = "integration test assertions")]

use crate::xslt_collected::CollectTransform as _;
use exemel::compile::CompilationStep;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{Document, DocumentFilter, DocumentLoadOptions, DocumentOptions};
#[cfg(feature = "std")]
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::CompilationError;
use exemel::xslt::{Stylesheet, StylesheetOptions, TransformationOptions};

const SHEET: &str = include_str!("data/constructor_stylesheet.xsl");

fn output(sheet: &Stylesheet) -> String {
    sheet
        .collect_transform(&Document::parse(StringEventReader::from_str("<input/>")).unwrap())
        .unwrap()
        .into_output()
}

#[test]
fn default_transform_returns_output_and_ordered_messages() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output omit-xml-declaration="yes"/>
          <xsl:template match="/">
            <out><xsl:for-each select="/items/item">
              <xsl:message><xsl:value-of select="."/></xsl:message>
              <value><xsl:value-of select="."/></value>
            </xsl:for-each></out>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(
        "<items><item>first</item><item>second</item></items>",
    ))
    .unwrap();
    let result = sheet.collect_transform(&source).unwrap();
    assert_eq!(
        result.output(),
        "<out><value>first</value><value>second</value></out>"
    );
    assert_eq!(result.messages(), ["first", "second"]);
    assert_eq!(
        result,
        sheet
            .collect_transform_with_options(&source, &TransformationOptions::new())
            .unwrap()
    );
}

#[test]
fn default_transform_without_messages_returns_an_empty_message_list() {
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let result = sheet
        .collect_transform(&Document::parse(StringEventReader::from_str("<input/>")).unwrap())
        .unwrap();
    assert_eq!(result.output(), "<?xml version=\"1.0\"?><out>file</out>");
    assert_eq!(result.messages().len(), 0);
}

#[test]
fn default_transform_preserves_terminating_message_errors() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:template match="/">
            <xsl:message terminate="yes">stop now</xsl:message>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<input/>")).unwrap();
    let error = sheet.collect_transform(&source).unwrap_err();
    assert!(error.to_string().contains("stop now"));
    assert_eq!(
        error,
        sheet
            .collect_transform_with_options(&source, &TransformationOptions::new())
            .unwrap_err()
    );
}

#[test]
fn owned_document_compilation_preserves_explicit_options() {
    let expected = output(
        &Stylesheet::compile(
            {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                    DocumentOptions::default().with_filter(DocumentFilter::XSLT),
                );
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        SHEET,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    None,
                )
            }
            .unwrap(),
        )
        .and_then(CompilationStep::<_, CompilationError>::into_result)
        .unwrap(),
    );
    assert_eq!(
        output(
            &Stylesheet::compile_with_options(
                Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
                StylesheetOptions::new(),
            )
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap()
        ),
        expected
    );
}

#[test]
fn source_reader_limits_apply_before_transforming_loaded_navigators() {
    use exemel::stream::ReaderOptions;

    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="text"/>
          <xsl:template match="/"><xsl:value-of select="/input"/></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let xml = "<input>loaded</input>";
    let restricted = ReaderOptions::default().with_max_document_size(1);
    {
        let load_options: &DocumentLoadOptions =
            &DocumentLoadOptions::from(DocumentOptions::from(restricted));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                xml,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap_err();
    let source = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(
        sheet
            .collect_transform_with_options(&source, &TransformationOptions::new())
            .unwrap()
            .into_output(),
        "loaded"
    );
}

#[cfg(feature = "readonly-dom")]
#[test]
fn owned_read_only_stylesheets_are_supported() {
    let mutable = Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let compact = Stylesheet::compile(
        {
            let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
                DocumentOptions::default().with_filter(DocumentFilter::XSLT),
            );
            ReadOnlyDocument::parse_with_options(
                StringEventReader::from_str_with_options(
                    SHEET,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap(),
    )
    .and_then(CompilationStep::<_, CompilationError>::into_result)
    .unwrap();
    assert_eq!(output(&mutable), output(&compact));
}

#[cfg(feature = "std")]
#[test]
fn encoded_io_and_file_loading_belong_to_document_loaders() {
    use exemel::stream::ReaderOptions;
    use std::path::Path;
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xslt/data/constructor_stylesheet.xsl");
    assert_eq!(
        output(
            &Stylesheet::compile(
                IoEventReader::from_file(&path)
                    .and_then(Document::parse)
                    .unwrap()
            )
            .unwrap()
            .into_result()
            .unwrap()
        ),
        "<?xml version=\"1.0\"?><out>file</out>"
    );
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
            DocumentOptions::default()
                .with_reader_options(ReaderOptions::default().with_max_document_size(1)),
        );
        IoEventReader::from_file_with_options(
            &path,
            load_options.document_options().reader_options(),
        )
        .and_then(|reader| Document::parse_with_options(reader, load_options, None))
    }
    .unwrap_err();
    IoEventReader::from_file(path.with_extension("missing"))
        .and_then(Document::parse)
        .unwrap_err();
    let include = path.with_file_name("constructor_included_stylesheet.xsl");
    let resolver = |uri: &str| {
        (uri == "part.xsl").then(|| Document::parse(StringEventReader::from_str(SHEET)).unwrap())
    };
    let options = StylesheetOptions::new();
    assert_eq!(
        output(
            &Stylesheet::compile_with_options(
                IoEventReader::from_file(include)
                    .and_then(Document::parse)
                    .unwrap(),
                options
            )
            .and_then(|step| super::support::finish_compilation(step, &resolver))
            .unwrap()
        ),
        "<?xml version=\"1.0\"?><out>file</out>"
    );
}
