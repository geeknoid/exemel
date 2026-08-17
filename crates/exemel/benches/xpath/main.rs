//! Metabench benchmarks for XPath compile + evaluate.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    clippy::doc_markdown,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test, example, and benchmark code"
)]

use std::hint::black_box;

use exemel::dom::{Document, ElementRef};

use exemel::xpath::{Value, XPath};

use metabench::__private::gungraun::{Dhat, DhatMetric, LibraryBenchmarkConfig};

// A four-level document for the nested-predicate depth ladder: `root > a > b > c > d`, with
// `FAN` children at each of the first three levels. Fixed size, so the ladder below varies
// *only* predicate nesting depth and the exponent is not confounded with document growth.
const FAN: usize = 10;

#[path = "../support/translation.rs"]
mod translation;

use translation::translation_fixture;

const XPATH_GROUP: &str = "xpath_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};
use criterion::Criterion;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::Context;

#[path = "support/predicated_inputs.rs"]
mod predicated_inputs;

mod string_inputs;
use string_inputs::{TRANSLATE_TO, distinct_fixture, translation_alphabet, translation_expr};

// Keep generated native adapters in the module that calls metabench::main!.
include!("evaluation.rs");
include!("axes.rs");
include!("predicates.rs");
include!("compilation.rs");
include!("strings.rs");
include!("conversion.rs");
include!("contexts.rs");
include!("representative.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        COMPILE_SHAPES,
        PREDICATED_DESCENDANT_MUTABLE,
        PREDICATED_DESCENDANT_READONLY,
        COMPILE_DESCENDANT_CHAIN,
        AXIS_EVAL,
        PREDICATE_EVAL,
        NODESET_FUNCTION_EVAL,
        REORDERED_UNION_FIRST,
        REORDERED_UNION_REPEATED,
        FUNCTION_NUMBER_EVAL,
        FUNCTION_STRING_EVAL,
        TRANSLATE_MAPPING_EVAL,
        TRANSLATE_COMPILE,
        TRANSLATE_RECORDS,
        DISTINCT_VALUES,
        STRING_SEARCH_EVAL,
        STRING_SLICE_EVAL,
        FUNCTION_BOOLEAN_EVAL,
        NODESET_EQ_NODESET,
        NODESET_TO_STRING,
        NODESET_TO_NUMBER,
        NODESET_TO_BOOLEAN,
        COMPILE_AND_EVALUATE,
        NODESET_CARDINALITY_SCALE,
        PREDICATE_SELECTIVITY_SCALE,
        NESTED_PREDICATE_DEPTH_SCALE,
        DATA_SIZE_SCALE,
        STRING_JOIN_SIZE_SCALE,
        DATA_ALLOCATIONS,
        STRING_JOIN_ALLOCATIONS,
        PER_CONTEXT_EVAL,
        PER_CONTEXT_STEP_CYCLE,
    ]
);
