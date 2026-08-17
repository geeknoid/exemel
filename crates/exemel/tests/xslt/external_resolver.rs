//! Caller-driven DTD and entity requests for XSLT inputs and secondary documents.

#![expect(clippy::unwrap_used, reason = "test")]

use crate::xslt_collected::CollectTransform as _;

use exemel::Error;
use exemel::Position;
use exemel::compile::CompilationStep;
use exemel::dom::{Document, DocumentLoadOptions, LoadRequest};
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::CompilationError;
use exemel::xslt::Stylesheet;
use exemel::xslt::{StylesheetOptions, TransformationOptions};

fn parse_with_resource(input: &str, system_id: &str, text: &str) -> exemel::Result<Document> {
    let mut handler = |request: LoadRequest<'_>| {
        match request {
            LoadRequest::Resource(request) => {
                assert_eq!(request.public_id(), None);
                assert_eq!(request.system_id(), system_id);
                request.provide(text);
            }
            _ => {
                return Err(Error::invalid_state(Position::START)
                    .with_context("unexpected document load request"));
            }
        }
        Ok(())
    };
    {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                input,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut handler),
        )
    }
}

fn unavailable(request: LoadRequest<'_>) -> exemel::Result<()> {
    match request {
        LoadRequest::Resource(request) => request.unavailable(),
        _ => {
            return Err(Error::invalid_state(Position::START)
                .with_context("unexpected document load request"));
        }
    }
    Ok(())
}

fn run(sheet: &str, source: &str, resource: Option<(&str, &str)>) -> String {
    let source = if let Some((system_id, text)) = resource {
        parse_with_resource(source, system_id, text)
    } else {
        // With no handler, `parse` treats the external DTD as unavailable.
        Document::parse(StringEventReader::from_str(source))
    }
    .unwrap();
    super::support::compile(sheet)
        .unwrap()
        .collect_transform(&source)
        .unwrap()
        .into_output()
}

const ID_SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="text"/>
<xsl:template match="/">[<xsl:value-of select="id('c')/@id"/>]</xsl:template>
</xsl:stylesheet>"#;

const ENTITY_SHEET: &str = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="text"/>
<xsl:template match="/">[<xsl:value-of select="/doc"/>]</xsl:template>
</xsl:stylesheet>"#;

const ID_SOURCE: &str = "<!DOCTYPE t SYSTEM \"t.dtd\"><t><a id=\"a\"/><a id=\"c\"/></t>";
const ID_DTD: &str = "<!ELEMENT t (a*)><!ELEMENT a EMPTY><!ATTLIST a id ID #REQUIRED>";
const ENTITY_SOURCE: &str = "<!DOCTYPE doc SYSTEM \"e.dtd\"><doc>x&ae;y</doc>";
const ENTITY_DTD: &str = "<!ENTITY ae \"AE\">";

/// External DTD ID declarations apply only when the caller provides the DTD.
#[test]
fn external_dtd_id_typing_requires_resource_handler() {
    assert_eq!(run(ID_SHEET, ID_SOURCE, Some(("t.dtd", ID_DTD))), "[c]");
    // No handler, so the DTD is unavailable and `id('c')` is empty.
    assert_eq!(run(ID_SHEET, ID_SOURCE, None), "[]");
}

/// An external general entity declared in the external subset expands only with a resolver.
#[test]
fn external_general_entity_requires_resource_handler() {
    assert_eq!(
        run(ENTITY_SHEET, ENTITY_SOURCE, Some(("e.dtd", ENTITY_DTD))),
        "[xAEy]"
    );
    // No handler, so the DTD is unavailable and the external entity is not expanded.
    assert_eq!(run(ENTITY_SHEET, ENTITY_SOURCE, None), "[xy]");
}

/// The caller can parse a requested secondary with its own entity resolver.
#[test]
fn document_secondary_honours_resolver() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="text"/>
<xsl:template match="/">[<xsl:value-of select="document('sec.xml')/doc"/>]</xsl:template>
</xsl:stylesheet>"#;
    let resolver: &dyn Fn(&str) -> Option<String> =
        &|uri: &str| (uri == "sec.xml").then(|| ENTITY_SOURCE.to_owned());
    let compiled = super::support::compile(sheet).unwrap();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let step = compiled.transform(&doc, crate::xslt_collected::memory());
    let out = super::support::finish_parsed_documents(step, &|location| {
        resolver(location)
            .map(|xml| parse_with_resource(&xml, "e.dtd", ENTITY_DTD))
            .transpose()
    })
    .unwrap()
    .into_output();
    assert_eq!(out, "[xAEy]");
}

/// A stylesheet-declared external entity (external DTD referenced by the stylesheet's own DOCTYPE)
/// expands when the stylesheet is loaded with a resolver, independently of source loading
/// (OASIS `copy_copy20`).
#[test]
fn stylesheet_declared_external_entity_expands() {
    let sheet = "<!DOCTYPE s SYSTEM \"e.dtd\">\
<xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">\
<xsl:output method=\"text\"/>\
<xsl:template match=\"/\">[<xsl:value-of select=\"'ab&ae;cd'\"/>]</xsl:template>\
</xsl:stylesheet>";
    let stylesheet_document = parse_with_resource(sheet, "e.dtd", ENTITY_DTD).unwrap();
    let stylesheet_opts = StylesheetOptions::new();
    assert_eq!(
        Stylesheet::compile_with_options(stylesheet_document, stylesheet_opts.clone())
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .map_err(super::support::compilation_error)
            .and_then(|sheet| {
                sheet.collect_transform(
                    &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                )
            })
            .unwrap()
            .into_output(),
        "[abAEcd]"
    );
    let stylesheet_document = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                sheet,
                load_options.document_options().reader_options(),
            ),
            load_options,
            Some(&mut unavailable),
        )
    }
    .unwrap();
    assert_eq!(
        Stylesheet::compile_with_options(stylesheet_document, stylesheet_opts)
            .and_then(CompilationStep::<_, CompilationError>::into_result)
            .unwrap()
            .collect_transform_with_options(
                &Document::parse(StringEventReader::from_str("<r/>")).unwrap(),
                &TransformationOptions::new()
            )
            .unwrap()
            .into_output(),
        "[abcd]"
    );
}

/// `id()` is scoped to the document containing the context node: evaluated inside a `document()`
/// secondary it resolves against that secondary, not the primary source (`XPath` 1.0 §4.1;
/// OASIS `XSLTFunctions_Bug76054`). Uses an internal-subset ID so it isolates scoping from
/// external resolution.
#[test]
fn id_is_scoped_to_the_context_document() {
    let sheet = r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
<xsl:output method="text"/>
<xsl:variable name="cfg" select="document('cfg.xml')"/>
<xsl:template match="/"><xsl:for-each select="$cfg">[<xsl:value-of select="id('K')/@id"/>]</xsl:for-each></xsl:template>
</xsl:stylesheet>"#;
    let cfg = "<!DOCTYPE c [<!ATTLIST item id ID #REQUIRED>]><c><item id=\"K\"/></c>";
    let resolver: &dyn Fn(&str) -> Option<String> =
        &|uri: &str| (uri == "cfg.xml").then(|| cfg.to_owned());
    let opts = TransformationOptions::new();
    // The primary source has no such id; only the secondary does — proves context-document scoping.
    assert_eq!(
        super::support::transform_str_with_documents(
            sheet,
            "<primary/>",
            &StylesheetOptions::new(),
            &opts,
            &resolver
        )
        .unwrap()
        .into_output(),
        "[K]"
    );
}
