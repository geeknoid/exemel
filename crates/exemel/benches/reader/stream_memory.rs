//! Heap use of the streaming readers, for each delivered event.
//!
//! This is not a Criterion benchmark. Allocation counts are exact and deterministic, so each case
//! runs once under the tracking allocator and prints one JSON line with its event count.
//! `scripts/perf_report.rs` divides the figures by that count for `docs/PERF.md`. The cases are the
//! streaming rows of the `reader` target, built from the same inputs.
//!
//! Run it with `cargo bench -p exemel --all-features --bench reader_stream_memory`.

#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::format_push_string,
    reason = "benchmark fixtures and allocator measurements"
)]

use std::env;
use std::hint::black_box;
use std::path::Path;

use exemel::stream::adapters::{IoEventReader, StringEventReader};
use exemel::stream::{ByteReader, ReaderItem, ReaderItems, ReaderOptions};

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "../support/corpus.rs"]
mod corpus;
#[path = "support/stream_inputs.rs"]
mod stream_inputs;

use alloc::{Stats, measure};
use stream_inputs::{
    CHUNK_4K, CHUNK_64K, ONE_SLICE, StreamDocument, StreamEncoding, decoded_text, encoded,
    recover_document, wide_file,
};

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

const DOCUMENTS: [(&str, StreamDocument); 4] = [
    ("attributes", StreamDocument::Attributes),
    ("forwarding", StreamDocument::Forwarding),
    ("wide", StreamDocument::Wide),
    ("deep", StreamDocument::Deep),
];

const CHUNKS: [(&str, usize); 3] = [("4k", CHUNK_4K), ("64k", CHUNK_64K), ("slice", ONE_SLICE)];

fn drain<B: AsRef<[u8]>>(mut items: ReaderItems<'_, B>) -> usize {
    let mut events = 0;
    while let Some(item) = items.next_item() {
        match item.unwrap() {
            ReaderItem::Event(event) => {
                black_box(&event);
                events += 1;
            }
            ReaderItem::Resource(request) => request.unavailable(),
        }
    }
    events
}

/// Push `bytes` in `chunk`-sized slices, finish, and count the delivered events.
fn push(bytes: &[u8], chunk: usize, options: &ReaderOptions) -> usize {
    let mut reader = ByteReader::with_options(options);
    let mut events = 0;
    for piece in bytes.chunks(chunk) {
        events += drain(reader.push(black_box(piece)).unwrap());
    }
    events + drain(reader.finish().unwrap())
}

fn read_text(xml: &str, options: &ReaderOptions) -> usize {
    let mut reader = StringEventReader::from_str_with_options(black_box(xml), options);
    let mut events = 0;
    while let Some(event) = reader.next_event() {
        black_box(&event.unwrap());
        events += 1;
    }
    events
}

fn read_file(path: &Path) -> usize {
    let mut reader = IoEventReader::from_file(black_box(path)).unwrap();
    let mut events = 0;
    while let Some(event) = reader.next_event() {
        black_box(&event.unwrap());
        events += 1;
    }
    events
}

/// Print one JSON line for a measured case, named like its `reader` benchmark.
fn emit(scenario: &str, input: &str, (events, stats): (usize, Stats)) {
    assert!(events > 0, "{scenario}/{input} delivered no events");
    println!(
        r#"{{"scenario":"{scenario}","input":"{input}","events":{events},"allocations":{},"total":{},"peak":{},"live":{}}}"#,
        stats.allocations, stats.total, stats.peak, stats.live
    );
}

fn main() {
    // `cargo test --all-targets` runs harnessless benches in the debug test profile, where the
    // 64 MiB file case is slow and the figures do not describe the optimized build.
    if cfg!(debug_assertions) || env::args().any(|argument| argument == "--test") {
        return;
    }
    let strict = ReaderOptions::default();
    let recover = ReaderOptions::default().with_recover(true);
    for (scenario, encoding) in [
        ("push_byte_reader_utf8", StreamEncoding::Utf8),
        ("push_byte_reader_latin1", StreamEncoding::Latin1),
    ] {
        for (document, kind) in DOCUMENTS {
            let bytes = encoded(kind, encoding);
            for (size, chunk) in CHUNKS {
                emit(
                    scenario,
                    &format!("{document}_{size}"),
                    measure(|| push(&bytes, chunk, &strict)),
                );
            }
        }
    }
    for (document, kind) in DOCUMENTS {
        for (suffix, encoding) in [
            ("unicode", StreamEncoding::Utf8),
            ("latin1", StreamEncoding::Latin1),
        ] {
            let xml = decoded_text(kind, encoding);
            emit(
                "read_decoded_text",
                &format!("{document}_{suffix}"),
                measure(|| read_text(&xml, &strict)),
            );
        }
    }
    for (input, size) in [("mib1", 1 << 20), ("mib64", 64 << 20)] {
        let path = wide_file(size);
        emit("read_file", input, measure(|| read_file(&path)));
    }
    let xml = recover_document();
    emit(
        "push_byte_reader_recover",
        "wide_errors_64k",
        measure(|| push(xml.as_bytes(), CHUNK_64K, &recover)),
    );
    emit(
        "read_recover_text",
        "wide_errors",
        measure(|| read_text(&xml, &recover)),
    );
}
