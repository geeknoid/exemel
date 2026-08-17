//! Metabench benchmarks for canonicalization.
//! Use the `c14n_dimensions` target for the namespace/token matrix.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    reason = "test, example, and benchmark code"
)]

use std::collections::BTreeSet;

use std::hint::black_box;

use core::fmt::Write as _;

use exemel::c14n::CanonicalizationMode;

use exemel::dom::{Document, NodeHandle};

use exemel::xpath::Context;

const C14N_GROUP: &str = "c14n_group";

#[path = "../../tests/c14n/support/collected.rs"]
mod c14n_collected;

use c14n_collected::CollectCanonicalization as _;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};
use criterion::Criterion;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use std::env;
use std::num::NonZeroUsize;

#[path = "../support/canon_event_inputs.rs"]
#[expect(
    dead_code,
    reason = "the shared byte and scaling drivers are used by allocation studies"
)]
mod canon_event_inputs;

// Keep generated native adapters in the module that calls metabench::main!.
include!("canonicalization.rs");
include!("namespaces.rs");
include!("subsets.rs");
include!("streaming.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        CANON_EXCLUSIVE_DEPTH_SCALE,
        CANON_DEPTH_SCALE,
        CANON_SUBSET_DEPTH_SCALE,
        CANON,
        CANON_EXCLUSIVE,
        CANON_NAMESPACES,
        CANON_WITH_COMMENTS,
        CANON_ATTRIBUTE_SORT,
        CANON_SUBSET,
        CANON_CHUNK_SIZE,
        CANON_STREAM_EVENTS,
    ]
);
