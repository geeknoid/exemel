//! Metabench benchmarks for streaming parsing.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    unreachable_pub,
    reason = "test, example, and benchmark code"
)]

use std::hint::black_box;

use std::io;

use std::path::PathBuf;

use encoding_rs::SHIFT_JIS;

use exemel::bench_reader;

use exemel::model::{EventKind as XmlEvent, XmlEvent as BorrowedEvent};

use exemel::{
    stream::adapters::{IoEventReader, StringEventReader},
    stream::{ByteReader, DtdPolicy, ReaderItem, ReaderItems, ReaderOptions},
};

use metabench::__private::gungraun::{Callgrind, EventKind, LibraryBenchmarkConfig};

const DEFAULT_BENCH_ELEMENT_COUNT: usize = 100;

const DEFAULT_BENCH_DECL_COUNT: usize = 64;

/// Number of `item` elements in the DTD validation benchmarks. Extra declarations enlarge
/// the lookup tables without changing the elements or attributes that need validation.
const VALIDATE_ELEMENT_COUNT: usize = 500;

const READER_GROUP: &str = "reader_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::consuming_benchmark;
use criterion::Criterion;
#[expect(dead_code, reason = "shared pinned corpus has unrelated generators")]
#[path = "../support/corpus.rs"]
mod corpus;
#[path = "support/stream_inputs.rs"]
mod stream_inputs;
use stream_inputs::{
    CHUNK_4K, CHUNK_64K, ONE_SLICE, StreamDocument, StreamEncoding, attribute_document,
    decoded_text, encoded, forwarding_document, recover_document, wide_file,
};

// Keep generated native adapters in the module that calls metabench::main!.
include!("parsing.rs");
include!("scaling.rs");
include!("namespaces.rs");
include!("dtd.rs");
include!("attributes.rs");
include!("recovery.rs");
include!("encoding.rs");
include!("delivery.rs");
include!("streaming.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        PARSE_SHAPES,
        PARSE_COUNT,
        PARSE_RESULT_PROPAGATION,
        PARSE_NAME_LENGTH,
        PARSE_RECOVERY,
        PARSE_ERROR_PATH,
        PARSE_CDATA,
        PARSE_COMMENTS_AND_PIS,
        PARSE_DTD,
        PARSE_DTD_DEFAULT_COUNT,
        PARSE_ENTITY_REFERENCE_COUNT,
        PARSE_ENTITY_NESTING_DEPTH,
        PARSE_DTD_PROHIBITED,
        PARSE_DTD_VALIDATE,
        PARSE_ATTRIBUTE_NORMALIZATION,
        PARSE_NAMESPACE_NAIVE,
        NAMESPACE_READER_RESOLVE,
        READ_READER_SNAPSHOT_DELIVERY,
        PUSH_READER_RESOURCE_SUSPENSION,
        PARSE_DTD_NAME_TABLES,
        PARSE_EXTERNAL_GENERAL_TABLE,
        READ_READER_CHUNKED_UTF8_DELIVERY,
        READ_READER_CHUNKED_UTF16_DELIVERY,
        READ_READER_CHUNKED_LEGACY_DELIVERY,
        FORWARD_READER_TO_SINK,
        FORWARD_READ_READER_TO_SINK,
        TRANSCODE_AND_PARSE,
        RAW_INCREMENTAL,
        PARSE_SCALE,
        PARSE_DEPTH_SCALE,
        PARSE_ATTRIBUTE_COUNT_SCALE,
        PARSE_ATTRIBUTE_VALUES,
        PARSE_ATTRIBUTE_LOOKUPS,
        PARSE_ATTRIBUTE_NAME_LENGTH,
        PARSE_RAW_ATTRIBUTE_VALUES,
        PARSE_QUICK_XML_ATTRIBUTE_VALUES,
        PARSE_NAMESPACE_DECL_SCALE,
        RAW_COUNT,
        RAW_COUNT_READ_ID,
        PUSH_BYTE_READER_UTF8,
        PUSH_BYTE_READER_UTF16LE,
        PUSH_BYTE_READER_LATIN1,
        READ_DECODED_TEXT,
        READ_FILE,
        PUSH_BYTE_READER_RECOVER,
        READ_RECOVER_TEXT,
    ]
);
