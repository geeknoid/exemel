use core::fmt::Write as _;

use exemel::compile::CompilationStep;
use exemel::dom::{Document, ReadOnlyDocument};
use exemel::schematron::CompilationError;
use exemel::schematron::MessageKind;
use exemel::schematron::Schematron;
use exemel::schematron::ValidationItem;
use exemel::stream::adapters::StringEventReader;

fn schematron_catalog(n: usize) -> String {
    let mut xml = String::from("<catalog>");
    for i in 0..n {
        let _ = write!(xml, "<item price=\"{i}\"><title>Item {i}</title></item>");
    }
    xml.push_str("</catalog>");
    xml
}

fn schematron_document(n: usize) -> Document {
    Document::parse(StringEventReader::from_str(&schematron_catalog(n))).unwrap()
}

/// A schema whose item pattern checks every record, plus `patterns` single-rule patterns whose
/// contexts match no element, over a `records`-item catalog parsed as a `ReadOnlyDocument`.
pub(in super::super) fn schematron_read_only_inputs(
    patterns: usize,
    records: usize,
) -> (Schematron, ReadOnlyDocument) {
    let mut xml = String::from(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern><rule context="item">
        <assert test="@price">item must have a price</assert>
        <report test="@price &lt; 0">negative price</report>
        <assert test="title">item must have a title</assert>
        </rule></pattern>"#,
    );
    for i in 0..patterns {
        let _ = write!(
            xml,
            r#"<pattern><rule context="item{i}"><assert test="@a">missing a</assert></rule></pattern>"#
        );
    }
    xml.push_str("</schema>");
    let schema =
        compile_schematron(Document::parse(StringEventReader::from_str(&xml)).unwrap()).unwrap();
    let source =
        ReadOnlyDocument::parse(StringEventReader::from_str(&schematron_catalog(records))).unwrap();
    (schema, source)
}

/// Validate a prepared read-only Schematron source.
pub(in super::super) fn schematron_validate_read_only(
    schema: &Schematron,
    source: &ReadOnlyDocument,
) -> bool {
    schema.collect_validation(source).unwrap().is_valid()
}

fn schematron_fragment_schema(n: usize) -> Schematron {
    let mut xml = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..n {
        let _ = write!(xml, r#"<let name="f{i}"><value xmlns="">{i}</value></let>"#);
    }
    xml.push_str(
        r#"<pattern><rule context="item"><assert test="$f0/value = 0 and @price">invalid fragment</assert></rule></pattern></schema>"#,
    );
    compile_schematron(Document::parse(StringEventReader::from_str(&xml)).unwrap()).unwrap()
}

/// `fragments` preparsed element-content fragments against a fixed source.
pub(in super::super) fn schematron_fragment_count_inputs(
    fragments: usize,
) -> (Schematron, Document) {
    (
        schematron_fragment_schema(fragments),
        schematron_document(300),
    )
}

fn schematron_namespace_schema(n: usize) -> Schematron {
    let mut xml = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..n {
        let _ = write!(xml, r#"<ns prefix="n{i}" uri="urn:n{i}"/>"#);
    }
    xml.push_str(
        r#"<let name="fragment"><value xmlns="">ok</value></let>
        <pattern><rule context="n0:item"><assert test="$fragment/value = 'ok'">invalid namespace context</assert></rule></pattern>
        </schema>"#,
    );
    compile_schematron(Document::parse(StringEventReader::from_str(&xml)).unwrap()).unwrap()
}

fn schematron_namespaced_document(n: usize) -> Document {
    let mut xml = String::from(r#"<n0:catalog xmlns:n0="urn:n0">"#);
    for _ in 0..n {
        xml.push_str("<n0:item/>");
    }
    xml.push_str("</n0:catalog>");
    Document::parse(StringEventReader::from_str(&xml)).unwrap()
}

/// A fixed source with `namespaces` shared Schematron namespace bindings.
pub(in super::super) fn schematron_namespace_inputs(namespaces: usize) -> (Schematron, Document) {
    (
        schematron_namespace_schema(namespaces),
        schematron_namespaced_document(300),
    )
}

/// A resolver-backed Schematron `document()` validation.
pub(in super::super) fn schematron_document_reference_inputs() -> (Schematron, Document) {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="external" value="count(document('aux.xml')/aux/item)"/>
      <pattern><rule context="item"><assert test="$external = 2">invalid external document</assert></rule></pattern>
    </schema>"#;
    (
        compile_schematron(Document::parse(StringEventReader::from_str(schema)).unwrap()).unwrap(),
        schematron_document(300),
    )
}

/// Validate a Schematron source.
pub(in super::super) fn schematron_validate_document(
    schema: &Schematron,
    source: Document,
) -> bool {
    let valid = schema.collect_validation(&source).unwrap().is_valid();
    drop(source);
    valid
}

/// Validate a Schematron source with caller-supplied external documents.
pub(in super::super) fn schematron_validate_document_reference(
    schema: &Schematron,
    source: &Document,
) -> bool {
    let mut valid = true;
    for item in schema.validate(source) {
        match item.unwrap() {
            ValidationItem::Message(message) => {
                valid &= message.kind() != MessageKind::Assert;
            }
            ValidationItem::Document(request) => {
                assert_eq!(request.location(), "aux.xml");
                request
                    .provide(
                        Document::parse(StringEventReader::from_str("<aux><item/><item/></aux>"))
                            .unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    valid
}

fn compile_schematron(doc: Document) -> Result<Schematron, CompilationError> {
    match Schematron::compile(doc)? {
        CompilationStep::Complete(schema) => Ok(schema),
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}

#[path = "../../../../tests/schematron/support/collected.rs"]
pub(crate) mod schematron_collected;
use schematron_collected::CollectValidation;
