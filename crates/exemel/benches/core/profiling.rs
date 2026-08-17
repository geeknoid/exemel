//! Symbol-separated processing with the system allocator, not the benchmark tracking allocator.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "profiling fixtures and exact-result oracles"
)]

use bytesbuf::mem::GlobalPool;
use std::env;
use std::fs;
use std::time::Instant;

use exemel::dom::{Document, Navigator, ReadOnlyDocument};
use exemel::model::EventKind;
use exemel::schematron::{Schematron, ValidationItem};
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};

#[inline(never)]
fn profile_parse_mutable(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

#[inline(never)]
fn profile_parse_read_only(xml: &str) -> ReadOnlyDocument {
    ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()
}

#[inline(never)]
fn profile_convert(document: &Document) -> ReadOnlyDocument {
    ReadOnlyDocument::from_document(document).unwrap()
}

#[inline(never)]
fn profile_schematron<N: Navigator>(schema: &Schematron, document: &N, expected: &str) {
    let mut count = 0;
    for item in schema.validate(document) {
        match item.unwrap() {
            ValidationItem::Message(message) => {
                assert_eq!(message.text(), expected);
                count += 1;
            }
            ValidationItem::Document(_) => panic!("unexpected reference"),
        }
    }
    assert_eq!(count, 1);
}

#[inline(never)]
fn profile_xslt<N: Navigator + ?Sized>(stylesheet: &Stylesheet, document: &N, expected: &str) {
    let memory = GlobalPool::new();
    let mut output = Vec::new();
    for item in stylesheet.transform(document, &memory) {
        match item.unwrap() {
            TransformationItem::Output(mut chunk) => {
                chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
            }
            _ => panic!("unexpected transformation effect"),
        }
    }
    assert_eq!(output, expected.as_bytes());
}

fn consume<N: Navigator>(
    document: &N,
    schema: &Schematron,
    stylesheet: &Stylesheet,
    module: &str,
    expected: &str,
) {
    match module {
        "schematron" => profile_schematron(schema, document, expected),
        "xslt" => profile_xslt(stylesheet, document, expected),
        _ => panic!("unknown processor"),
    }
}

#[inline(never)]
fn profile_workload(
    xml: &str,
    schema: &Schematron,
    stylesheet: &Stylesheet,
    module: &str,
    representation: &str,
    expected: &str,
    documents: usize,
) {
    for _ in 0..documents {
        match representation {
            "mutable" => {
                let document = profile_parse_mutable(xml);
                consume(&document, schema, stylesheet, module, expected);
            }
            "read_only" => {
                let document = profile_parse_read_only(xml);
                consume(&document, schema, stylesheet, module, expected);
            }
            "converted" => {
                let document = profile_parse_mutable(xml);
                let view = profile_convert(&document);
                consume(&view, schema, stylesheet, module, expected);
            }
            _ => panic!("unknown representation"),
        }
    }
}

fn main() {
    let args: Vec<String> = env::args()
        .filter(|argument| argument != "--bench")
        .collect();
    if args.len() == 1 {
        eprintln!("Profiling requires FILE PROCESSOR REPRESENTATION DOCUMENTS.");
        return;
    }
    assert_eq!(args.len(), 5);
    let xml = fs::read_to_string(&args[1]).unwrap();
    let documents: usize = args[4].parse().unwrap();
    assert!([1, 10].contains(&documents));
    let mut reader = StringEventReader::from_str(&xml);
    let mut elements = 0;
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), EventKind::StartElement { .. }) {
            elements += 1;
        }
    }
    let expected = format!("descendants={}", elements - 1);
    let schema = Schematron::compile(
        Document::parse(StringEventReader::from_str(r#"<schema><pattern><rule context="/*"><report test="true()">descendants=<value-of select="count(descendant::*)"/></report></rule></pattern></schema>"#))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let stylesheet = Stylesheet::compile(
        Document::parse(StringEventReader::from_str(r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:text>descendants=</xsl:text><xsl:value-of select="count(/*/descendant::*)"/></xsl:template></xsl:stylesheet>"#))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let start = Instant::now();
    profile_workload(
        &xml,
        &schema,
        &stylesheet,
        &args[2],
        &args[3],
        &expected,
        documents,
    );
    let elapsed_ns = start.elapsed().as_nanos();
    println!(
        "profile_oracle=pass input_bytes={} documents={documents} elapsed_ns={elapsed_ns}",
        xml.len()
    );
}
