//! Capability comparisons with consuming and prepared inputs.

#![expect(clippy::panic, clippy::unwrap_used, reason = "benchmark code")]

use criterion::{BenchmarkId, Criterion};
use exemel::dom::Document;
use exemel::xpath::XPath;
use exemel::xsd::{self, Schema};
use exemel::xslt::{self, Stylesheet};
use fastxml::XmlDocument;
use fastxml::schema::Schema as FastSchema;
use fastxml::xpath::Expr as FastXPath;
use std::hint::black_box;
use std::sync::Arc;
use sxd_document::Package;
use sxd_xpath::Factory as SxdFactory;
use sxd_xpath::XPath as SxdXPath;
use xrust::transform::Transform as XrustTransform;
use xrust::transform::context::Context as XrustContext;
use xrust::trees::smite::RNode;

#[path = "support/contenders.rs"]
mod capabilities;
#[path = "../support/mod.rs"]
mod support;
#[path = "support/comparison.rs"]
mod work;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use exemel::compile::CompilationStep;
use exemel::stream::adapters::StringEventReader;

// Keep generated native adapters in the module that calls metabench::main!.
include!("capabilities/consuming.rs");
include!("capabilities/prepared.rs");

fn register(criterion: &mut Criterion) {
    register_consuming(criterion);
    register_prepared(criterion);
}

metabench::main!(
    criterion = register,
    benchmarks = [
        CONSUMING_BENCH_COMPILE_XSD_EXEMEL,
        CONSUMING_BENCH_COMPILE_XSD_FASTXML,
        CONSUMING_BENCH_VALIDATE_XSD_EXEMEL,
        CONSUMING_BENCH_VALIDATE_XSD_FASTXML,
        CONSUMING_BENCH_COMPILE_XSLT_EXEMEL,
        CONSUMING_BENCH_COMPILE_XSLT_XRUST,
        CONSUMING_BENCH_TRANSFORM_XSLT_EXEMEL,
        CONSUMING_BENCH_TRANSFORM_XSLT_XRUST,
        CONSUMING_BENCH_VALIDATE_DTD_EXEMEL,
        CONSUMING_BENCH_VALIDATE_DTD_OXIXML,
        CONSUMING_BENCH_COMPILE_XPATH_EXEMEL,
        CONSUMING_BENCH_COMPILE_XPATH_FASTXML,
        CONSUMING_BENCH_COMPILE_XPATH_XRUST,
        CONSUMING_BENCH_COMPILE_XPATH_SXD,
        CONSUMING_BENCH_EVALUATE_XPATH_EXEMEL,
        CONSUMING_BENCH_EVALUATE_XPATH_FASTXML,
        CONSUMING_BENCH_EVALUATE_XPATH_XRUST,
        CONSUMING_BENCH_EVALUATE_XPATH_SXD,
        PREPARED_BENCH_XSD_EXEMEL,
        PREPARED_BENCH_XSD_FASTXML,
        PREPARED_BENCH_XSLT_EXEMEL,
        PREPARED_BENCH_XSLT_XRUST,
        PREPARED_BENCH_DTD_EXEMEL,
        PREPARED_BENCH_DTD_OXIXML_DTD,
        PREPARED_BENCH_XPATH_EXEMEL,
        PREPARED_BENCH_XPATH_FASTXML,
        PREPARED_BENCH_XPATH_XRUST,
        PREPARED_BENCH_XPATH_SXD_XPATH,
    ]
);
