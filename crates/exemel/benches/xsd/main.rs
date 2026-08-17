//! Metabench benchmarks for schema code generation.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::needless_pass_by_value,
    clippy::format_push_string,
    clippy::doc_markdown,
    reason = "test, example, and benchmark code"
)]

use std::collections::HashMap;

use std::hint::black_box;

use std::io::{self, Read};

#[path = "support/preparation.rs"]
mod preparation_support;

#[path = "support/prepared_feature.rs"]
mod prepared_feature;

#[path = "support/validation_scope_inputs.rs"]
mod validation_scope_inputs;

#[path = "support/plan_lookup_inputs.rs"]
mod plan_lookup_inputs;

#[path = "support/model_compile_inputs.rs"]
mod model_compile_inputs;

#[path = "../support/xsd_generic_inputs.rs"]
mod xsd_generic_inputs;

#[path = "../support/inference_inputs.rs"]
mod inference_inputs;

#[path = "../support/xsd_parity_inputs.rs"]
mod xsd_parity_inputs;

#[path = "support/streaming_identity_inputs.rs"]
mod streaming_identity_inputs;

#[path = "support/pattern_inputs.rs"]
#[expect(dead_code, reason = "the study-only constructor is unused here")]
mod pattern_inputs;

#[path = "support/pattern_document_inputs.rs"]
mod pattern_document_inputs;
use pattern_document_inputs::PatternDocumentInputs;

#[path = "support/streaming_enumeration_inputs.rs"]
mod streaming_enumeration_inputs;
use streaming_enumeration_inputs::StreamingEnumerationInputs;

const READER_CHUNK_SIZE: usize = 4 * 1024;

const XSD_GROUP: &str = "xsd_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};
use criterion::Criterion;
use exemel::compile::CompilationStep;
use exemel::dom::ByteParser;
use exemel::dom::Document;
use exemel::dom::ParserItem;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xsd::CompilationError;
use exemel::xsd::GeneratedCode;
use exemel::xsd::Schema;
use exemel::xsd::SchemaForStreaming;

// Keep generated native adapters in the module that calls metabench::main!.
include!("compilation.rs");
include!("validation.rs");
include!("datatypes.rs");
include!("enumeration.rs");
include!("assertions.rs");
include!("derivation.rs");
include!("compositors.rs");
include!("identity.rs");
include!("prepared_features.rs");
include!("scoped_validation.rs");
include!("plan_lookup.rs");
include!("model_compilation.rs");
include!("preparation.rs");
include!("parity.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        PREPARATION_COMPILE,
        PREPARATION_CHECKED_COMPILE,
        PREPARATION_FIRST,
        PREPARATION_WARM,
        PREPARATION_STREAMING,
        VALIDATE_PREPARED_FEATURES,
        VALIDATE_REPEATED_SCOPES,
        VALIDATE_REPEATED_PSVI,
        VALIDATE_PLAN_LOOKUP,
        COMPILE_MODEL_STORAGE,
        PREPARATION_PSVI,
        PREPARATION_GENERATE,
        PREPARATION_INFER,
        PREPARATION_INFER_SCALE,
        VALIDATION_PARITY_DOM,
        VALIDATION_PARITY_STR,
        VALIDATION_PARITY_EVENTS,
        VALIDATION_PARITY_BYTES,
        ATTRIBUTE_WIDTH_GENERAL,
        ATTRIBUTE_WIDTH_EVENTS,
        ATTRIBUTE_WIDTH_BYTES,
        GENERATE,
        VALIDATE,
        VALIDATE_PATTERN,
        VALIDATE_PREPARED_PATTERN,
        VALIDATE_PREPARED_PATTERN_DOCUMENTS,
        VALIDATE_ENUM_KEY,
        VALIDATE_BOUNDED_INTS,
        VALIDATE_READER_WITH_RESOLVER,
        VALIDATE_ASSERTIONS,
        VALIDATE_ASSERTION_SCALE,
        COMPILE_SCHEMA,
        COMPILE_SCALE,
        VALIDATE_PRECOMPILED,
        VALIDATE_PRECOMPILED_SCALE,
        VALIDATE_PRECOMPILED_ELEMENT_SCALE,
        COMPILE_IMPORT,
        COMPILE_INCLUDE,
        COMPILE_SCHEMA_CHAIN_SCALE,
        COMPILE_SHARED_SCHEMA_FAN_IN_SCALE,
        VALIDATE_LIST_TYPE,
        VALIDATE_UNION_TYPE,
        VALIDATE_LENGTH_FACET,
        VALIDATE_BOUNDS_FACET,
        VALIDATE_WHITESPACE_FACET,
        VALIDATE_TOTAL_DIGITS_FACET,
        VALIDATE_EXTENSION_CHAIN,
        VALIDATE_EXTENSION_DEPTH_SCALE,
        VALIDATE_RESTRICTION_CHAIN,
        VALIDATE_ALL_COMPOSITOR,
        COMPILE_WIDE_ALL,
        VALIDATE_WIDE_ALL,
        VALIDATE_ALL_OVERLAP_CONTROL,
        VALIDATE_WILDCARD,
        VALIDATE_SUBSTITUTION_GROUP,
        VALIDATE_GENERIC_CONTENT_MODEL,
        VALIDATE_KEYREF,
        VALIDATE_UNIQUE,
        VALIDATE_KEY_FIELDS_SCALE,
        VALIDATE_BUILTIN_ELEMENT_CACHE_SCALE,
        VALIDATE_BUILTIN_ATTRIBUTE_CACHE_SCALE,
        VALIDATE_NAMED_TYPE_LOOKUP_SCALE,
        VALIDATE_PSVI_SCALE,
        VALIDATE_IDENTITY_FIELD_MATERIALIZATION,
        VALIDATE_STREAMING_IDENTITY,
        VALIDATE_STREAMING_ENUMERATION,
        VALIDATE_ID_REFERENCES,
        VALIDATE_XSI_TYPE,
        VALIDATE_DATATYPES,
        VALIDATE_SCALE,
        VALIDATE_ENUMERATION_LADDER,
        VALIDATE_OPEN_CONTENT_LADDER,
        VALIDATE_NESTED_UNION_MEMO,
        VALIDATE_SIMPLE_ASSERTION_LADDER,
    ]
);
