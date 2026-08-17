//! Paired instruction-count benchmarks for traversal of prebuilt DOMs.

#![expect(clippy::unwrap_used, reason = "benchmark code")]

use std::hint::black_box;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::support::corpus::{Shape, default_document};
use criterion::BenchmarkId;
use criterion::Criterion;
use exemel::dom::{Document, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use std::ptr;

static PREPARED: AtomicUsize = AtomicUsize::new(0);

fn shape_index(shape: Shape) -> usize {
    Shape::ALL
        .iter()
        .position(|candidate| *candidate == shape)
        .unwrap()
}

fn input(shape: Shape) -> &'static str {
    static INPUTS: [OnceLock<String>; 4] = [const { OnceLock::new() }; 4];
    INPUTS[shape_index(shape)].get_or_init(|| default_document(shape))
}

fn mutable_document(shape: Shape) -> &'static Document {
    static DOCUMENTS: [OnceLock<Document>; 4] = [const { OnceLock::new() }; 4];
    DOCUMENTS[shape_index(shape)].get_or_init(|| {
        let doc = Document::parse(StringEventReader::from_str(input(shape))).unwrap();
        PREPARED.fetch_add(1, Ordering::Relaxed);
        doc
    })
}

fn read_only_document(shape: Shape) -> &'static ReadOnlyDocument {
    static DOCUMENTS: [OnceLock<ReadOnlyDocument>; 4] = [const { OnceLock::new() }; 4];
    DOCUMENTS[shape_index(shape)].get_or_init(|| {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str(input(shape))).unwrap();
        PREPARED.fetch_add(1, Ordering::Relaxed);
        doc
    })
}

fn roxmltree_document(shape: Shape) -> &'static roxmltree::Document<'static> {
    static DOCUMENTS: [OnceLock<roxmltree::Document<'static>>; 4] = [const { OnceLock::new() }; 4];
    DOCUMENTS[shape_index(shape)].get_or_init(|| {
        let doc = roxmltree::Document::parse(input(shape)).unwrap();
        PREPARED.fetch_add(1, Ordering::Relaxed);
        doc
    })
}

fn xmltree_document(shape: Shape) -> &'static Vec<xmltree::XMLNode> {
    static DOCUMENTS: [OnceLock<Vec<xmltree::XMLNode>>; 4] = [const { OnceLock::new() }; 4];
    DOCUMENTS[shape_index(shape)].get_or_init(|| {
        let doc = support::xmltree::parse(input(shape)).unwrap();
        PREPARED.fetch_add(1, Ordering::Relaxed);
        doc
    })
}

#[metabench::benchmark(BENCH_NAVIGATE_MUTABLE, NAVIGATION_GROUP, "navigate_mutable")]
#[bench::wide(mutable_document(Shape::Wide))]
#[bench::deep(mutable_document(Shape::Deep))]
#[bench::text(mutable_document(Shape::Text))]
#[bench::namespaces(mutable_document(Shape::Namespaces))]
fn navigate_mutable(document: &Document) -> u64 {
    let mut total = 1;
    document
        .root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            total += 1;
            total += count as u64;
        });
    black_box(total)
}

#[metabench::benchmark(BENCH_NAVIGATE_READ_ONLY, NAVIGATION_GROUP, "navigate_read_only")]
#[bench::wide(read_only_document(Shape::Wide))]
#[bench::deep(read_only_document(Shape::Deep))]
#[bench::text(read_only_document(Shape::Text))]
#[bench::namespaces(read_only_document(Shape::Namespaces))]
fn navigate_read_only(document: &ReadOnlyDocument) -> u64 {
    let mut total = 1;
    document
        .root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            total += 1;
            total += count as u64;
        });
    black_box(total)
}

#[metabench::benchmark(BENCH_NAVIGATE_ROXMLTREE, NAVIGATION_GROUP, "navigate_roxmltree")]
#[bench::wide(roxmltree_document(Shape::Wide))]
#[bench::deep(roxmltree_document(Shape::Deep))]
#[bench::text(roxmltree_document(Shape::Text))]
#[bench::namespaces(roxmltree_document(Shape::Namespaces))]
fn navigate_roxmltree(document: &roxmltree::Document<'_>) -> u64 {
    let mut total = 0;
    for node in document.descendants() {
        total += 1;
        total += node.attributes().len() as u64;
    }
    black_box(total)
}

#[metabench::benchmark(BENCH_NAVIGATE_XMLTREE, NAVIGATION_GROUP, "navigate_xmltree")]
#[bench::wide(xmltree_document(Shape::Wide))]
#[bench::deep(xmltree_document(Shape::Deep))]
#[bench::text(xmltree_document(Shape::Text))]
#[bench::namespaces(xmltree_document(Shape::Namespaces))]
fn navigate_xmltree(document: &[xmltree::XMLNode]) -> u64 {
    black_box(support::xmltree::navigate(document))
}

const NAVIGATION_GROUP: &str = "navigation_group";

fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(NAVIGATION_GROUP);
    for shape in Shape::ALL {
        let mutable = mutable_document(shape);
        let read_only = read_only_document(shape);
        let roxmltree = roxmltree_document(shape);
        let xmltree = xmltree_document(shape);
        let expected = navigate_roxmltree(roxmltree);
        assert_eq!(navigate_mutable(mutable), expected);
        assert_eq!(navigate_read_only(read_only), expected);
        assert_eq!(navigate_xmltree(xmltree), expected);
        let prepared = PREPARED.load(Ordering::Relaxed);
        for _ in 0..100 {
            assert!(ptr::eq(mutable_document(shape), mutable));
            assert!(ptr::eq(read_only_document(shape), read_only));
            assert!(ptr::eq(roxmltree_document(shape), roxmltree));
            assert!(ptr::eq(xmltree_document(shape), xmltree));
        }
        assert_eq!(PREPARED.load(Ordering::Relaxed), prepared);
        group.bench_function(
            BenchmarkId::new(BENCH_NAVIGATE_MUTABLE.benchmark_name(), shape.name()),
            |b| b.iter(|| navigate_mutable(black_box(mutable))),
        );
        group.bench_function(
            BenchmarkId::new(BENCH_NAVIGATE_READ_ONLY.benchmark_name(), shape.name()),
            |b| b.iter(|| navigate_read_only(black_box(read_only))),
        );
        group.bench_function(
            BenchmarkId::new(BENCH_NAVIGATE_ROXMLTREE.benchmark_name(), shape.name()),
            |b| b.iter(|| navigate_roxmltree(black_box(roxmltree))),
        );
        group.bench_function(
            BenchmarkId::new(BENCH_NAVIGATE_XMLTREE.benchmark_name(), shape.name()),
            |b| b.iter(|| navigate_xmltree(black_box(xmltree))),
        );
        assert_eq!(PREPARED.load(Ordering::Relaxed), prepared);
    }
    assert_eq!(PREPARED.load(Ordering::Relaxed), 16);
    group.finish();
}

metabench::main!(
    criterion = register,
    benchmarks = [
        BENCH_NAVIGATE_MUTABLE,
        BENCH_NAVIGATE_READ_ONLY,
        BENCH_NAVIGATE_ROXMLTREE,
        BENCH_NAVIGATE_XMLTREE,
    ]
);

#[path = "../support/mod.rs"]
mod support;
