//! One instruction-count capture per `DocTransformer` pull.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "instruction-only fixtures and exact output oracles"
)]

use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::env;
use std::fmt::Write as _;
use std::hint;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};

#[inline(never)]
fn runtime_pull<T>(operation: impl FnOnce() -> T) -> T {
    hint::black_box(operation())
}

fn inputs(kind: &str) -> (String, &'static str, String) {
    match kind {
        "text" => {
            let value = "x&amp;&lt;".repeat(131_072);
            (
                format!("<r>{value}</r>"),
                "<xsl:value-of select='r'/>",
                "x&amp;&lt;".repeat(131_072),
            )
        }
        "copy" => {
            let mut rows = String::new();
            for index in 0..10_000 {
                write!(rows, "<n a=\"{index}\">{index}</n>").unwrap();
            }
            (
                format!("<r>{rows}</r>"),
                "<xsl:copy-of select='r'/>",
                format!("<r>{rows}</r>"),
            )
        }
        "small" => {
            let mut input = String::from("<r>");
            let mut output = String::new();
            for index in 0..10_000 {
                write!(input, "<n>{index}</n>").unwrap();
                write!(output, "<v>{index}</v>").unwrap();
            }
            input.push_str("</r>");
            (
                input,
                "<xsl:for-each select='r/n'><v><xsl:value-of select='.'/></v></xsl:for-each>",
                output,
            )
        }
        "documents" => {
            let mut input = String::from("<r>");
            let mut output = String::new();
            for index in 0..8 {
                write!(input, "<n href='doc{index}.xml'/>").unwrap();
                write!(output, "<v>{index}</v>").unwrap();
            }
            input.push_str("</r>");
            (
                input,
                "<xsl:for-each select='r/n'><v><xsl:value-of select='document(@href)/d'/></v></xsl:for-each>",
                output,
            )
        }
        _ => panic!("unknown pull fixture"),
    }
}

fn main() {
    let args: Vec<_> = env::args().skip(1).filter(|arg| arg != "--bench").collect();
    if args.is_empty() {
        println!("usage: xslt_pull_profile text|copy|small|documents");
        return;
    }
    let [kind] = args.as_slice() else {
        panic!("expected exactly one pull fixture");
    };
    let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
    let (source, body, expected) = inputs(kind);
    let stylesheet = format!(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
         <xsl:output method='xml' omit-xml-declaration='yes'/>\
         <xsl:template match='/'><out>{body}</out></xsl:template></xsl:stylesheet>"
    );
    let expected = format!("<out>{expected}</out>").into_bytes();
    let source = parse(&source);
    let stylesheet = Stylesheet::compile(parse(&stylesheet))
        .unwrap()
        .into_result()
        .unwrap();
    let mut documents = (0..if kind == "documents" { 8 } else { 0 })
        .map(|index| parse(&format!("<d>{index}</d>")))
        .enumerate();
    let memory = GlobalPool::new();
    let work = AtomicU64::new(0);
    let meter = |units| {
        let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
        assert!(total <= 512_000_000);
        work.store(total, Ordering::Relaxed);
        Ok(())
    };
    let chunk_size = if kind == "small" { 128 } else { 4096 };
    let options = TransformationOptions::new()
        .with_output_chunk_size(NonZeroUsize::new(chunk_size).unwrap())
        .with_work_meter(&meter);
    let mut session = stylesheet.transform_with_options(&source, options, &memory);
    let mut output = Vec::new();
    let mut requests = 0;
    for index in 0.. {
        let item = runtime_pull(|| session.next());
        let (effect, bytes) = match item {
            Some(Ok(TransformationItem::Output(mut chunk))) => {
                let start = output.len();
                chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                let bytes = output.len() - start;
                assert!(bytes <= chunk_size);
                ("output", bytes)
            }
            Some(Ok(TransformationItem::Document(request))) => {
                let (index, document) = documents.next().unwrap();
                assert_eq!(request.location(), format!("doc{index}.xml"));
                request.provide(document).unwrap();
                requests += 1;
                ("document", 0)
            }
            Some(Ok(TransformationItem::Message(_))) => panic!("unexpected pull message"),
            Some(Err(error)) => panic!("pull fixture failed: {error}"),
            None => {
                println!(
                    "{{\"kind\":\"pull\",\"index\":{index},\"effect\":\"complete\",\"bytes\":0}}"
                );
                break;
            }
        };
        println!(
            "{{\"kind\":\"pull\",\"index\":{index},\"effect\":\"{effect}\",\"bytes\":{bytes}}}"
        );
    }
    assert_eq!(output, expected);
    assert_eq!(requests, if kind == "documents" { 8 } else { 0 });
    assert_eq!(documents.len(), 0);
    println!(
        "{{\"oracle\":\"pass\",\"case\":\"xslt-pulls\",\"detail\":\"{kind}\",\
         \"output_bytes\":{},\"work_units\":{},\"study_protocol\":\"EXEMEL_INSTRUCTION_ONLY_STUDY_V1\"}}",
        output.len(),
        work.load(Ordering::Relaxed),
    );
}
