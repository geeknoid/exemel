//! Metabench benchmarks for derived XML serialization and typed event mapping.

#![expect(
    dead_code,
    clippy::unwrap_used,
    reason = "benchmark fixtures and exact-result controls"
)]

use std::{fmt::Write as _, hint::black_box};

use bytesbuf::{BytesView, mem::GlobalPool};
use exemel::{
    bench_reader::Corpus,
    model::XmlName,
    serialization::{
        self, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents, UnknownAttributes,
    },
    stream::EventWriter,
};

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};
use criterion::Criterion;
use std::str;

const DERIVE_GROUP: &str = "derive_group";
const MAPPING_GROUP: &str = "serialization/prepared/event_mapping";

// Keep generated native adapters in the module that calls metabench::main!.
include!("elements.rs");
include!("event_mapping.rs");
include!("tagged.rs");
include!("payloads.rs");
include!("record_fixtures.rs");
include!("records.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        TO_XML,
        FROM_XML,
        TO_XML_ATTRIBUTES,
        FROM_XML_ATTRIBUTES,
        TO_XML_NESTED,
        FROM_XML_NESTED,
        TO_XML_NAMESPACED,
        FROM_XML_NAMESPACED,
        FROM_XML_DENY_UNKNOWN,
        TO_XML_SCALE,
        FROM_XML_SCALE,
        FROM_XML_SCALAR,
        TO_XML_BINARY,
        FROM_XML_CAPTURE,
        ORDINARY_PREPARED_DECODE,
        ORDINARY_PARSE_DECODE,
        ORDINARY_ENCODE_STREAMED,
        ORDINARY_ENCODE_RETAINED,
        FLAT1_PREPARED_DECODE,
        FLAT1_PARSE_DECODE,
        FLAT1_ENCODE_STREAMED,
        FLAT1_ENCODE_RETAINED,
        FLAT8_PREPARED_DECODE,
        FLAT8_PARSE_DECODE,
        FLAT8_ENCODE_STREAMED,
        FLAT8_ENCODE_RETAINED,
        FLAT32_PREPARED_DECODE,
        FLAT32_PARSE_DECODE,
        FLAT32_ENCODE_STREAMED,
        FLAT32_ENCODE_RETAINED,
        TAGGED_IMMEDIATE_PREPARED,
        TAGGED_IMMEDIATE_PARSE,
        TAGGED_DEFERRED_PREPARED,
        TAGGED_DEFERRED_PARSE,
        CONTACTS_TO_STRING,
        CONTACTS_TO_BYTES,
        CONTACTS_TO_WRITER,
        CONTACTS_FROM_STRING,
        CONTACTS_FROM_BYTES,
        CONTACTS_FROM_BORROWED,
        TEN_FIELDS_TO_STRING,
        TEN_FIELDS_TO_BYTES,
        TEN_FIELDS_TO_WRITER,
        TEN_FIELDS_FROM_STRING,
        TEN_FIELDS_FROM_BYTES,
        TEN_FIELDS_FROM_BORROWED,
        SNAPSHOT_REFCELL,
        SNAPSHOT_MUTEX,
    ]
);
