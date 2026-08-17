//! Metabench benchmarks for the SIMD scanning primitives.

use std::hint::black_box;

// SIMD-vs-scalar differential benchmarks.
//
// Each pair uses identical early, late, and missing inputs below, near, and above a SIMD block.
// Only the SIMD arm has a Callgrind gate; scalar results are comparative because ratios vary by
// machine.

/// A size shorter than one SIMD block (memchr's smallest vector width is 16 bytes).
const LT: usize = 12;

/// A size around one SIMD block.
const EQ: usize = 32;

/// A size much longer than any SIMD block, so the loop body dominates.
const GT: usize = 65_536;

const SIMD_GROUP: &str = "simd_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use core::str;
use criterion::Criterion;
use exemel::bench_simd;
use exemel::bench_simd::scalar;

// Keep generated native adapters in the module that calls metabench::main!.
include!("search.rs");
include!("escaping.rs");
include!("utf8.rs");
include!("names.rs");
include!("literals.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        FIRST_TEXT_ESCAPE,
        FIRST_ATTR_ESCAPE,
        FIND_BYTE,
        FIND_BYTE2,
        FIND_BYTE3,
        FIND_BYTE_SIMD,
        FIND_BYTE_SCALAR,
        FIND_BYTE2_SIMD,
        FIND_BYTE2_SCALAR,
        FIND_BYTE3_SIMD,
        FIND_BYTE3_SCALAR,
        FIRST_ATTR_ESCAPE_SIMD,
        FIRST_ATTR_ESCAPE_SCALAR,
        VALIDATE_UTF8,
        CLASSIFY_NAME_RUN,
        PLAIN_LITERAL_RUN,
    ]
);
