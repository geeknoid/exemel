//! Metabench benchmarks for serialization.

#![expect(clippy::unwrap_used, reason = "test, example, and benchmark code")]

use std::hint::black_box;

use bytesbuf::mem::GlobalPool;

#[expect(
    dead_code,
    reason = "writer benchmarks construct each event once and do not need the shared reborrow helper"
)]
#[path = "../serialization/support/events.rs"]
mod event_fixture;

use event_fixture::{element, qualified};

use exemel::model::{EventKind, XmlEvent, XmlName};

use exemel::{stream::WriterOptions, stream::adapters::IoEventWriter};

const WRITER_GROUP: &str = "writer_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use criterion::Criterion;
use exemel::bench_writer;
use exemel::stream::adapters::BytesWriter;

// Keep generated native adapters in the module that calls metabench::main!.
include!("serialization.rs");
include!("output.rs");
include!("escaping.rs");
include!("namespaces.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        COLLECT_BYTES,
        COLLECT_STRING,
        WRITE_IO,
        SERIALIZE_ELEMENTS,
        SERIALIZE_PREVALIDATED_ELEMENTS,
        SERIALIZE_ESCAPING_HEAVY,
        SERIALIZE_ATTRIBUTE_HEAVY,
        SERIALIZE_ATTRIBUTE_WIDTH,
        SERIALIZE_INDENTED,
        SERIALIZE_LARGE_TEXT,
        SERIALIZE_DEEP_PREFIXED,
        SERIALIZE_DEEP_BINDING_STACK,
    ]
);
