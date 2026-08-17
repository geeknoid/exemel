//! Gungraun end-to-end benchmark for the facade.

#![expect(
    clippy::unwrap_used,
    clippy::needless_pass_by_value,
    clippy::format_push_string,
    reason = "test, example, and benchmark code"
)]

#[path = "../../tests/dsig/support/crypto.rs"]
mod dsig_crypto;
#[cfg(feature = "xslt")]
#[path = "../../tests/xslt/support/collected.rs"]
mod xslt_collected;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::hint::black_box;
#[cfg(feature = "xslt")]
use xslt_collected::CollectTransform as _;

use crate::dsig_crypto::{CryptoProvider, sign, verify_first};
use criterion::BatchSize;
use criterion::BenchmarkId;
use criterion::Criterion;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
use exemel::xslt::CompilationError;
use exemel::xslt::Stylesheet;

fn document() -> String {
    let mut s = String::from("<root>");
    for i in 0..300 {
        s.push_str(&format!("<item>{i}</item>"));
    }
    s.push_str("</root>");
    s
}

#[metabench::benchmark(PARSE_THEN_QUERY, EXEMEL_GROUP, "parse_then_query")]
#[bench::pipeline(document())]
fn parse_then_query(xml: String) -> usize {
    let doc = Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap();
    XPath::compile("//item")
        .unwrap()
        .select_nodes(doc.root().as_node())
        .unwrap()
        .len()
}

const ONE_MIB: usize = 1024 * 1024;

fn one_mib_pipeline_input() -> (String, XPath) {
    let mut xml = String::with_capacity(ONE_MIB + 256);
    xml.push_str("<catalog>");
    let mut record = 0;
    while xml.len() + "</catalog>".len() < ONE_MIB {
        let selected = if record % 8 == 0 { "yes" } else { "no" };
        write!(
            xml,
            r#"<record selected="{selected}" priority="{}" id="{record}">Customer account {record}: quarterly report, region east, status active.</record>"#,
            record % 5,
        )
        .unwrap();
        record += 1;
    }
    xml.push_str("</catalog>");

    // This setup keeps expression parsing and optimization out of the measured pipeline.
    let query = XPath::compile(
        "//record[@selected='yes'] | //record[@selected='yes']/@* | //record[@selected='yes']/text()",
    )
    .unwrap();
    (xml, query)
}

#[metabench::benchmark(
    PARSE_QUERY_AND_CANONICALIZE,
    EXEMEL_GROUP,
    "parse_query_and_canonicalize"
)]
#[bench::pipeline(one_mib_pipeline_input())]
fn parse_query_and_canonicalize(input: (String, XPath)) {
    let (xml, query) = input;
    let document = Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap();
    let selected = query
        .select_nodes(document.root().as_node())
        .unwrap()
        .into_iter()
        .collect::<BTreeSet<_>>();
    let canonical = CanonicalizationEngine::builder()
        .build()
        .collect_subset(&document, &selected);
    black_box(canonical);
}

const PIPELINE_STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><report Id="report"><xsl:for-each select="/orders/order"><entry id="{@id}" total="{format-number(@total, '#,##0.00')}"><xsl:value-of select="customer"/></entry></xsl:for-each></report></xsl:template>
</xsl:stylesheet>"#;

const FIXED_SIGNING_KEY: &[u8] = b"exemel-b38-fixed-benchmark-key";
const BENCH_DIGEST_METHOD: &str = "urn:exemel:bench:digest";
const BENCH_SIGNATURE_METHOD: &str = "urn:exemel:bench:signature";

fn fixed_hash(domain: &[u8], data: &[u8]) -> Vec<u8> {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for &byte in FIXED_SIGNING_KEY.iter().chain(domain).chain(data) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.to_be_bytes().to_vec()
}

struct FixedCrypto;

impl CryptoProvider for FixedCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == BENCH_DIGEST_METHOD).then(|| fixed_hash(algorithm.as_bytes(), data))
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == BENCH_SIGNATURE_METHOD).then(|| fixed_hash(algorithm.as_bytes(), data))
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        if algorithm != BENCH_SIGNATURE_METHOD {
            return false;
        }
        let expected = fixed_hash(algorithm.as_bytes(), data);
        signature.len() == expected.len()
            && signature
                .iter()
                .zip(expected)
                .fold(0_u8, |difference, (&actual, expected)| {
                    difference | (actual ^ expected)
                })
                == 0
    }
}

fn transform_sign_input() -> (String, Stylesheet) {
    let mut xml = String::from("<orders>");
    for i in 0..200 {
        write!(
            xml,
            r#"<order id="{i}" total="{}.25"><customer>customer-{i}</customer></order>"#,
            i * 1_000
        )
        .unwrap();
    }
    xml.push_str("</orders>");
    (
        xml,
        Document::parse(StringEventReader::from_str(PIPELINE_STYLESHEET))
            .map_err(CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
    )
}

#[metabench::benchmark(
    PARSE_TRANSFORM_SIGN_AND_VERIFY,
    EXEMEL_GROUP,
    "parse_transform_sign_and_verify"
)]
#[bench::pipeline(transform_sign_input())]
fn parse_transform_sign_and_verify(input: (String, Stylesheet)) -> usize {
    let (xml, stylesheet) = input;
    let source = Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap();
    let transformed_xml = stylesheet.collect_transform(&source).unwrap().into_output();
    let transformed = Document::parse(StringEventReader::from_str(&transformed_xml)).unwrap();
    let report = transformed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let options = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(BENCH_SIGNATURE_METHOD))
        .with_references(vec![
            SignReference::new("#report", DigestMethod::from_uri(BENCH_DIGEST_METHOD))
                .with_enveloped(true),
        ])
        .with_signature_parent(report);
    let signature = sign(&transformed, &options, &FixedCrypto).unwrap();
    let close = transformed_xml.rfind("</report>").unwrap();
    let mut signed_xml = String::with_capacity(transformed_xml.len() + signature.len());
    signed_xml.push_str(&transformed_xml[..close]);
    signed_xml.push_str(&signature);
    signed_xml.push_str(&transformed_xml[close..]);
    let signed = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
    let verification = verify_first(&signed, &FixedCrypto).unwrap();
    let signed_report = signed
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert!(verification.is_valid() && verification.covers(signed_report));
    black_box(signed_xml.len() + verification.references().len())
}

const EXEMEL_GROUP: &str = "exemel_group";

fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(EXEMEL_GROUP);
    group.bench_with_input(
        BenchmarkId::new(PARSE_THEN_QUERY.benchmark_name(), "pipeline"),
        &(),
        |b, ()| {
            b.iter_batched(document, parse_then_query, BatchSize::LargeInput);
        },
    );
    group.bench_with_input(
        BenchmarkId::new(PARSE_QUERY_AND_CANONICALIZE.benchmark_name(), "pipeline"),
        &(),
        |b, ()| {
            b.iter_batched(
                one_mib_pipeline_input,
                parse_query_and_canonicalize,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(PARSE_TRANSFORM_SIGN_AND_VERIFY.benchmark_name(), "pipeline"),
        &(),
        |b, ()| {
            b.iter_batched(
                transform_sign_input,
                parse_transform_sign_and_verify,
                BatchSize::LargeInput,
            );
        },
    );
    group.finish();
}

metabench::main!(
    criterion = register,
    benchmarks = [
        PARSE_THEN_QUERY,
        PARSE_QUERY_AND_CANONICALIZE,
        PARSE_TRANSFORM_SIGN_AND_VERIFY,
    ]
);

#[path = "../../tests/c14n/support/collected.rs"]
mod c14n_collected;
use c14n_collected::CollectCanonicalization as _;
