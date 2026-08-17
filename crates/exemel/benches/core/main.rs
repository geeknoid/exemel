//! Metabench benchmarks for the interner hot paths.

#![expect(clippy::unwrap_used, reason = "test, example, and benchmark code")]

use std::hint::black_box;

use exemel::bench_core::{
    self, AtomResolutionCorpus, EscapeConfig, ExpandedNameCorpus, QNameDisplayCorpus,
    collapse_xml_whitespace, decode_predefined_entity, escape_char, is_name_char, is_name_start,
    is_valid_name, split_qname_validated,
};

use exemel::uri;

use std::num::NonZeroUsize;

const CORE_GROUP: &str = "core_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use criterion::Criterion;

// Keep generated native adapters in the module that calls metabench::main!.
include!("interner.rs");
include!("escaping.rs");
include!("uri.rs");
include!("names.rs");
include!("whitespace.rs");
include!("entities.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        INTERN_MANY,
        ESCAPE_TEXT,
        RESOLVE_URIS,
        VALIDATE_NAMES,
        CLASSIFY_CHARS,
        SPLIT_QNAMES,
        QNAME_TO_DISPLAY_STRING,
        EXPANDED_NAME_EQUALS_ACROSS,
        WHITESPACE_COLLAPSE,
        DECODE_ENTITIES,
        RESOLVE_ATOMS,
        INTERN_SCALE,
        CLASSIFY_CHARS_SCALE,
    ]
);
