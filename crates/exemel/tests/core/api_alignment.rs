//! Shared input, option, result, and completion contracts across XML modules.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration test assertions"
)]

use crate::schematron_collected;
#[cfg(feature = "std")]
use crate::xsd_reader;
#[cfg(feature = "std")]
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
#[cfg(feature = "dsig")]
use exemel::dsig::KeyInfo;
#[cfg(feature = "dsig")]
use exemel::dsig::KeyInfoItem;
#[cfg(feature = "dsig")]
use exemel::dsig::SignatureForStreaming;
use exemel::{compile, schematron, stream::adapters::StringEventReader, xsd, xslt};
#[cfg(feature = "std")]
use schematron_collected::CollectStreamingValidation as _;
use schematron_collected::CollectValidation as _;
#[cfg(feature = "std")]
use xsd_reader::ValidateReader as _;

const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="r" type="xs:string"/></xs:schema>"#;
const SCHEMATRON: &str = r#"<schema><phase id="checks"><active pattern="p"/></phase>
    <pattern id="p"><rule context="r"><assert test="@id">missing id</assert></rule></pattern></schema>"#;
const STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
    <xsl:output method="xml" omit-xml-declaration="yes"/>
    <xsl:template match="/"><out><xsl:apply-templates select="root/row"/></out></xsl:template>
    <xsl:template match="row"><value><xsl:value-of select="@id"/></value></xsl:template>
    </xsl:stylesheet>"#;

#[test]
fn value_options_are_map_keys() {
    use core::hash::Hash;
    use exemel::serialization::{Limits, ReadOptions, WriteOptions, projection::LoadOptions};
    use exemel::stream::ReaderOptions;
    use exemel::xslt::{OutputFormat, StreamingTransformationOptions};
    use std::collections::HashMap;

    fn assert_keys<T: Default + Eq + Hash>(equal: T, different: &T) {
        let map = HashMap::from([(equal, 42)]);
        assert_eq!(map.get(&T::default()), Some(&42));
        assert_eq!(map.get(different), None);
    }

    assert_keys(
        ReadOptions::new(),
        &ReadOptions::new().with_limits(Limits::default().with_scalar_bytes(7)),
    );
    assert_keys(
        WriteOptions::new(),
        &WriteOptions::new().with_limits(Limits::default().with_scalar_bytes(7)),
    );
    assert_keys(
        LoadOptions::new(),
        &LoadOptions::new().with_reader_options(ReaderOptions::hardened()),
    );
    assert_keys(
        StreamingTransformationOptions::new(),
        &StreamingTransformationOptions::new().with_output_format(OutputFormat::Text),
    );
}

#[test]
fn retained_string_arguments_accept_owned_buffers_without_copying() {
    let uri = String::from("https://example.test/owned/document.xml");
    let pointer = uri.as_ptr();
    let options = DocumentLoadOptions::new().with_base_uri(uri);
    assert_eq!(options.base_uri().unwrap().as_ptr(), pointer);
    assert_eq!(
        DocumentLoadOptions::new()
            .with_base_uri("borrowed")
            .base_uri(),
        Some("borrowed")
    );
    #[cfg(feature = "dsig")]
    {
        let name = String::from("an owned key name");
        let pointer = name.as_ptr();
        let mut info = KeyInfo::new();
        info.push_key_name(name);
        info.push_key_name("borrowed");
        assert!(matches!(&info.items()[0], KeyInfoItem::KeyName(name) if name.as_ptr() == pointer));
        assert!(matches!(&info.items()[1], KeyInfoItem::KeyName(name) if name == "borrowed"));
    }
}

#[cfg(feature = "std")]
#[test]
fn encoded_processor_limits_count_source_bytes_not_decoded_utf8() {
    use bytesbuf::mem::GlobalPool;
    use exemel::c14n::{CanonicalizationEngine, CanonicalizerError};
    use exemel::stream::ReaderOptions;
    let text = "é".repeat(32);
    let mut latin = b"<?xml version='1.0' encoding='ISO-8859-1'?><r>".to_vec();
    latin.extend([0xe9; 32]);
    latin.extend_from_slice(b"</r>");
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend("<r>value</r>".encode_utf16().flat_map(u16::to_le_bytes));
    let schema = schematron::SchematronForStreaming::compile(
        Document::parse(StringEventReader::from_str(
            "<schema><pattern><rule context='r'><assert test='false()'>missing</assert></rule></pattern></schema>",
        )).unwrap(),
    ).unwrap().into_result().unwrap();
    let memory = GlobalPool::new();
    for (bytes, expected) in [
        (latin, format!("<r>{text}</r>")),
        (utf16, "<r>value</r>".into()),
    ] {
        for chunk_size in [1, bytes.len()] {
            for limit in [bytes.len(), bytes.len() - 1] {
                let options = ReaderOptions::default().with_max_document_size(limit);
                let canonical = (|| -> Result<Vec<u8>, CanonicalizerError> {
                    let mut session = CanonicalizationEngine::builder()
                        .build()
                        .canonicalize_bytes_with_options(&options, &memory)?;
                    let mut output = Vec::new();
                    for chunk in bytes.chunks(chunk_size) {
                        for item in session.push(chunk)? {
                            item?.consume_all_slices(|slice| output.extend_from_slice(slice));
                        }
                    }
                    for item in session.finish()? {
                        item?.consume_all_slices(|slice| output.extend_from_slice(slice));
                    }
                    Ok(output)
                })();
                let validation = (|| -> exemel::Result<usize> {
                    let mut session = schema.byte_validator_with_options(&options)?;
                    let mut count = 0;
                    for chunk in bytes.chunks(chunk_size) {
                        for item in session.push(chunk)? {
                            assert_eq!(item?.text(), "missing");
                            count += 1;
                        }
                    }
                    for item in session.finish()? {
                        assert_eq!(item?.text(), "missing");
                        count += 1;
                    }
                    Ok(count)
                })();
                if limit == bytes.len() {
                    assert_eq!(canonical.unwrap(), expected.as_bytes());
                    assert_eq!(validation.unwrap(), 1);
                } else {
                    assert_eq!(
                        canonical.unwrap_err().category(),
                        ErrorCategory::ResourceLimit
                    );
                    assert_eq!(
                        validation.unwrap_err().category(),
                        ErrorCategory::ResourceLimit
                    );
                }
            }
        }
    }
}

#[cfg(feature = "std")]
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "paired byte-parser API contract assertions"
)]
fn byte_inputs_own_as_ref_values_and_reject_incompatible_parsers() {
    use exemel::c14n::CanonicalizationEngine;
    use exemel::stream::ReaderOptions;
    struct Input(Vec<u8>);
    impl AsRef<[u8]> for Input {
        fn as_ref(&self) -> &[u8] {
            &self.0
        }
    }
    let memory = bytesbuf::mem::GlobalPool::new();
    let engine = CanonicalizationEngine::builder().build();
    let schema = xsd::SchemaForStreaming::compile(
        Document::parse(StringEventReader::from_str(XSD)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let rules = schematron::SchematronForStreaming::compile(
        Document::parse(StringEventReader::from_str(SCHEMATRON)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let sheet = xslt::StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(STYLESHEET)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    for options in [
        ReaderOptions::default().with_namespaces(false),
        ReaderOptions::default().with_entity_references_as_events(true),
        ReaderOptions::default().with_recover(true),
    ] {
        assert_eq!(
            engine
                .canonicalize_bytes_with_options(&options, &memory)
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature
        );
        assert_eq!(
            schema
                .byte_validator_with_options(&options)
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature
        );
        assert_eq!(
            rules
                .byte_validator_with_options(&options)
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature
        );
        assert_eq!(
            sheet
                .transform_bytes_with_reader_options(
                    &xslt::StreamingTransformationOptions::new(),
                    &options,
                    &memory,
                )
                .unwrap_err()
                .category(),
            ErrorCategory::UnsupportedFeature
        );
    }
    let mut canonicalizer = engine.canonicalize_bytes(&memory);
    canonicalizer
        .push(Input(b"<r/>".to_vec()))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    canonicalizer
        .finish()
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut validator = schema.byte_validator();
    validator.push(Input(b"<r/>".to_vec())).unwrap();
    assert!(validator.finish().unwrap().is_valid());
    let mut validator = rules.byte_validator();
    validator
        .push(Input(b"<r/>".to_vec()))
        .unwrap()
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    validator
        .finish()
        .unwrap()
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    let mut transformer = sheet.transform_bytes(&memory).unwrap();
    transformer
        .push(Input(b"<root/>".to_vec()))
        .unwrap()
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
    transformer
        .finish()
        .unwrap()
        .collect::<exemel::Result<Vec<_>>>()
        .unwrap();
}

#[test]
fn compilation_errors_share_diagnostics_and_categories() {
    use exemel::{ErrorCategory, compile::CompilationDiagnostic};
    fn unsupported(diagnostics: Vec<CompilationDiagnostic>) {
        assert_ne!(diagnostics, [] as [compile::CompilationDiagnostic; 0]);
        for diagnostic in diagnostics {
            assert_eq!(diagnostic.category(), ErrorCategory::UnsupportedFeature);
            assert_ne!(diagnostic.message(), "");
        }
    }
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="r"><xs:complexType><xs:choice><xs:element name="a"/><xs:element name="b"/></xs:choice></xs:complexType></xs:element></xs:schema>"#;
    let error = xsd::SchemaForStreaming::compile(
        Document::parse(StringEventReader::from_str(source)).unwrap(),
    )
    .and_then(compile::CompilationStep::<_, xsd::CompilationError>::into_result)
    .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    unsupported(error.diagnostics());
    let error = schematron::SchematronForStreaming::compile(Document::parse(StringEventReader::from_str(r#"<schema><pattern><rule context="r"><assert test="count(*) = 2">two</assert></rule></pattern></schema>"#)).unwrap()).and_then(compile::CompilationStep::<_, schematron::CompilationError>::into_result).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    unsupported(error.diagnostics());
    let source = STYLESHEET.replace(
        "<value><xsl:value-of select=\"@id\"/></value>",
        "<xsl:for-each select='row'><value/></xsl:for-each>",
    );
    let error = xslt::StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(&source)).unwrap(),
    )
    .and_then(compile::CompilationStep::<_, xslt::CompilationError>::into_result)
    .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    unsupported(error.diagnostics());
    #[cfg(feature = "dsig")]
    {
        let error = SignatureForStreaming::compile(
            Document::parse(StringEventReader::from_str("<wrong/>")).unwrap(),
        )
        .unwrap_err();
        let diagnostics: Vec<CompilationDiagnostic> = error.diagnostics();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].category(), error.category());
    }
}

#[cfg(feature = "std")]
fn assert_owned_step<T: Send + Sync + 'static>(_: &T) {}

#[test]
fn compilation_uses_one_protocol_with_distinct_loading_errors() {
    let xsd_source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="child.xsd"/></xs:schema>"#;
    let schematron_source = r#"<schema><include href="child.sch"/></schema>"#;
    let xslt_source = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="child.xsl"/></xsl:stylesheet>"#;

    macro_rules! assert_loading {
        ($step:expr, $module:ident, $location:literal, $message:literal) => {
            let step = $step;
            #[cfg(feature = "std")]
            assert_owned_step(&step);
            let $module::CompilationError::Loading { location, error } =
                step.into_result().unwrap_err()
            else {
                panic!("expected unanswered-reference loading error");
            };
            assert_eq!(location.as_deref(), Some($location));
            assert_eq!(
                error,
                exemel::Error::well_formedness(exemel::Position::START).with_context($message)
            );
        };
    }

    assert_loading!(
        xsd::Schema::compile(Document::parse(StringEventReader::from_str(xsd_source)).unwrap())
            .unwrap(),
        xsd,
        "child.xsd",
        "XSD schema document needs an answer"
    );
    assert_loading!(
        schematron::Schematron::compile(
            Document::parse(StringEventReader::from_str(schematron_source)).unwrap()
        )
        .unwrap(),
        schematron,
        "child.sch",
        "Schematron schema document needs an answer"
    );
    assert_loading!(
        xslt::Stylesheet::compile(
            Document::parse(StringEventReader::from_str(xslt_source)).unwrap()
        )
        .unwrap(),
        xslt,
        "child.xsl",
        "XSLT stylesheet module needs an answer"
    );

    #[cfg(feature = "std")]
    {
        assert_loading!(
            xsd::SchemaForStreaming::compile(
                Document::parse(StringEventReader::from_str(xsd_source)).unwrap()
            )
            .unwrap(),
            xsd,
            "child.xsd",
            "XSD schema document needs an answer"
        );
        assert_loading!(
            schematron::SchematronForStreaming::compile(
                Document::parse(StringEventReader::from_str(schematron_source)).unwrap()
            )
            .unwrap(),
            schematron,
            "child.sch",
            "Schematron schema document needs an answer"
        );
        assert_loading!(
            xslt::StylesheetForStreaming::compile(
                Document::parse(StringEventReader::from_str(xslt_source)).unwrap()
            )
            .unwrap(),
            xslt,
            "child.xsl",
            "XSLT stylesheet module needs an answer"
        );
    }
}

#[test]
fn options_are_inspectable_and_not_borrowed_by_compilation() {
    assert_eq!(xsd::SchemaOptions::new(), xsd::SchemaOptions::default());
    let schema_step = {
        let options = xsd::SchemaOptions::new().with_max_schema_documents(1);
        xsd::Schema::compile_with_options(
            Document::parse(StringEventReader::from_str(XSD)).unwrap(),
            options,
        )
        .unwrap()
    };
    let schema = schema_step.into_result().unwrap();
    assert!(
        schema
            .validate(&Document::parse(StringEventReader::from_str("<r/>")).unwrap())
            .unwrap()
            .is_valid()
    );

    let schematron_step = {
        let options = schematron::SchematronOptions::new().with_max_referenced_documents(0);
        schematron::Schematron::compile_with_options(
            Document::parse(StringEventReader::from_str(SCHEMATRON)).unwrap(),
            &options,
        )
        .unwrap()
    };
    let schema = schematron_step.into_result().unwrap();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let options = schematron::ValidationOptions::new().with_phase("checks");
    assert!(
        !schema
            .collect_validation_with_options(&doc, &options)
            .unwrap()
            .is_valid()
    );
    assert_eq!(options.phase(), "checks");
    let error = schema
        .collect_validation_with_options(&doc, &options.with_phase("unknown"))
        .unwrap_err();
    assert!(error.to_string().contains("unknown validation phase"));

    let stylesheet_step = {
        let options = xslt::StylesheetOptions::new()
            .with_max_stylesheet_requests(0)
            .with_max_stylesheet_tree_bytes(4096);
        assert_eq!(options.max_stylesheet_requests(), 0);
        assert_eq!(options.max_stylesheet_tree_bytes(), 4096);
        xslt::Stylesheet::compile_with_options(
            Document::parse(StringEventReader::from_str(STYLESHEET)).unwrap(),
            options,
        )
        .unwrap()
    };
    stylesheet_step.into_result().unwrap();
}

#[cfg(feature = "std")]
#[test]
fn streaming_compilation_owns_state_and_selected_phase() {
    use exemel::stream::adapters::StringEventReader;

    fn assert_owned<T: Send + Sync + 'static>(_: &T) {}

    let schema = {
        let options = xsd::SchemaOptions::new().with_max_schema_documents(1);
        xsd::SchemaForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(XSD)).unwrap(),
            options,
        )
        .unwrap()
        .into_result()
        .unwrap()
    };
    assert_owned(&schema);
    for _ in 0..2 {
        schema
            .collect_reader(&mut StringEventReader::from_str("<r/>"))
            .unwrap();
    }

    let schematron = {
        let options = schematron::SchematronForStreamingOptions::new()
            .with_phase("checks")
            .with_compilation_options(
                schematron::SchematronOptions::new().with_max_referenced_documents(0),
            );
        assert_eq!(options.phase(), "checks");
        assert_eq!(options.compilation_options().max_referenced_documents(), 0);
        schematron::SchematronForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(SCHEMATRON)).unwrap(),
            options,
        )
        .unwrap()
        .into_result()
        .unwrap()
    };
    assert_owned(&schematron);
    for _ in 0..2 {
        assert!(
            !schematron
                .collect_reader(&mut StringEventReader::from_str("<r/>"))
                .unwrap()
                .is_valid()
        );
    }
    assert_eq!(
        schematron::SchematronForStreamingOptions::new(),
        schematron::SchematronForStreamingOptions::default(),
    );
    assert_eq!(
        schematron::SchematronForStreamingOptions::new().phase(),
        "#DEFAULT"
    );

    let stylesheet = {
        let options = xslt::StylesheetOptions::new().with_max_stylesheet_requests(0);
        xslt::StylesheetForStreaming::compile_with_options(
            Document::parse(StringEventReader::from_str(STYLESHEET)).unwrap(),
            options,
        )
        .unwrap()
        .into_result()
        .unwrap()
    };
    assert_owned(&stylesheet);
}

#[test]
fn result_conversions_identify_unanswered_documents() {
    let source = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:include schemaLocation="part.xsd"/></xs:schema>"#;
    let error = xsd::Schema::compile(Document::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap_err();
    assert!(
        matches!(error, xsd::CompilationError::Loading { location: Some(ref location), .. }
        if location == "part.xsd")
    );

    let error = schematron::Schematron::compile(
        Document::parse(StringEventReader::from_str(
            "<schema><include href='part.sch'/></schema>",
        ))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap_err();
    assert!(
        matches!(error, schematron::CompilationError::Loading { location: Some(ref location), .. }
        if location == "part.sch")
    );

    let schema = schematron::Schematron::compile(Document::parse(StringEventReader::from_str("<schema><pattern documents=\"'aux.xml'\"><rule context='r'><assert test='true()'>ok</assert></rule></pattern></schema>")).unwrap()).unwrap().into_result().unwrap();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert!(
        schema
            .collect_validation(&doc)
            .unwrap_err()
            .to_string()
            .contains("aux.xml")
    );
    let mut validator = schema.validate(&doc);
    let schematron::ValidationItem::Document(request) = validator.next().unwrap().unwrap() else {
        panic!("auxiliary document");
    };
    request
        .provide(Document::parse(StringEventReader::from_str("<r/>")).unwrap())
        .unwrap();
    assert!(
        schematron_collected::collect_report(validator)
            .unwrap()
            .is_valid()
    );
}
