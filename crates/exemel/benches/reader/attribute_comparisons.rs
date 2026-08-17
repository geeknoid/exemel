//! Attribute-value and duplicate-checked attribute comparisons.

#![expect(clippy::panic, clippy::unwrap_used, reason = "benchmark code")]

use crate::support::corpus::{Shape, default_document};
use exemel::bench_reader;
use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;
use std::fmt::Write;
use std::hint::black_box;

#[path = "../support/mod.rs"]
mod support;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use criterion::Criterion;

// Keep generated native adapters in the module that calls metabench::main!.
include!("attribute_comparisons/values.rs");
include!("attribute_comparisons/checked.rs");

fn register(criterion: &mut Criterion) {
    register_values(criterion);
    register_checked(criterion);
}

metabench::main!(
    criterion = register,
    benchmarks = [
        VALUES_BENCH_ATTRIBUTES_EXEMEL,
        VALUES_BENCH_ATTRIBUTES_EXEMEL_COOKED,
        VALUES_BENCH_ATTRIBUTES_QUICK_XML,
        CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL,
        CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL_COOKED,
        CHECKED_BENCH_CHECKED_ATTRIBUTES_QUICK_XML,
    ]
);
