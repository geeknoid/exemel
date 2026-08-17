//! Paired instruction-count benchmarks for equivalent DOM construction and traversal.

#![expect(
    clippy::panic,
    clippy::needless_pass_by_value,
    clippy::unwrap_used,
    reason = "benchmark code"
)]

use std::hint::black_box;

use crate::support::corpus::{Shape, default_document};
use criterion::BatchSize;
use criterion::BenchmarkId;
use criterion::Criterion;
use exemel::dom::ByteParser;
use exemel::dom::ParserItem;
use exemel::dom::derive_support;
use exemel::dom::{Document, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;

fn navigate_mutable(document: &Document) -> u64 {
    let mut total = 1;
    document
        .root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            total += 1;
            total += count as u64;
        });
    total
}

fn navigate_read_only(document: &ReadOnlyDocument) -> u64 {
    let mut total = 1;
    document
        .root()
        .as_node()
        .for_each_descendant_with_attribute_count(|_, count| {
            total += 1;
            total += count as u64;
        });
    total
}

fn navigate_roxmltree(document: &roxmltree::Document<'_>) -> u64 {
    let mut total = 0;
    for node in document.descendants() {
        total += 1;
        total += node.attributes().len() as u64;
    }
    total
}

#[metabench::benchmark(BENCH_BUILD_DOM_MUTABLE, DOM_GROUP, "build_dom_mutable")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
fn build_dom_mutable(xml: String) -> u64 {
    navigate_mutable(&Document::parse(StringEventReader::from_str(black_box(&xml))).unwrap())
}

#[metabench::benchmark(BENCH_BUILD_DOM_READ_ONLY, DOM_GROUP, "build_dom_read_only")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
fn build_dom_read_only(xml: String) -> u64 {
    navigate_read_only(
        &ReadOnlyDocument::parse(StringEventReader::from_str(black_box(&xml))).unwrap(),
    )
}

#[metabench::benchmark(BENCH_BUILD_DOM_ROXMLTREE, DOM_GROUP, "build_dom_roxmltree")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
fn build_dom_roxmltree(xml: String) -> u64 {
    navigate_roxmltree(&roxmltree::Document::parse(black_box(&xml)).unwrap())
}

#[metabench::benchmark(BENCH_BUILD_DOM_XMLTREE, DOM_GROUP, "build_dom_xmltree")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
fn build_dom_xmltree(xml: String) -> u64 {
    support::xmltree::navigate(&support::xmltree::parse(black_box(&xml)).unwrap())
}

const DOM_GROUP: &str = "dom_group";

const ENTRY_POINT_GROUP: &str = "dom_entry_points";

/// The `wide-owned-256` input of the `core_adversarial` owned-shape rows: 256 distinct element
/// names, each with two attributes and a text child.
fn wide_owned_256() -> String {
    use std::fmt::Write;

    let mut xml = String::from("<root>");
    for index in 0..256 {
        write!(
            xml,
            r#"<node{index} key="key-{index}" value="value-{index}">text-{index}</node{index}>"#
        )
        .unwrap();
    }
    xml.push_str("</root>");
    xml
}

/// A named input document for the entry-point rows.
type EntryPointCase = (&'static str, fn() -> String);

const ENTRY_POINT_CASES: [EntryPointCase; 5] = [
    ("wide", || default_document(Shape::Wide)),
    ("deep", || default_document(Shape::Deep)),
    ("text", || default_document(Shape::Text)),
    ("namespaces", || default_document(Shape::Namespaces)),
    ("wide_owned_256", wide_owned_256),
];

// The four public ways to build a tree from the same in-memory text, side by side, so the gap
// between the generic event-reader path and the specialized string path stays visible. Each row
// builds and drops the tree; traversal is excluded.
#[metabench::benchmark(BENCH_ENTRY_DOCUMENT_PARSE, ENTRY_POINT_GROUP, "document_parse")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
#[bench::wide_owned_256(wide_owned_256())]
fn entry_document_parse(xml: String) -> usize {
    Document::parse(StringEventReader::from_str(black_box(&xml)))
        .unwrap()
        .root()
        .as_node()
        .children()
        .count()
}

#[metabench::benchmark(BENCH_ENTRY_PARSE_DOCUMENT, ENTRY_POINT_GROUP, "derive_parse_document")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
#[bench::wide_owned_256(wide_owned_256())]
fn entry_parse_document(xml: String) -> usize {
    derive_support::parse_document(black_box(&xml))
        .unwrap()
        .root()
        .as_node()
        .children()
        .count()
}

#[metabench::benchmark(BENCH_ENTRY_BYTE_PARSER, ENTRY_POINT_GROUP, "byte_parser")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
#[bench::wide_owned_256(wide_owned_256())]
fn entry_byte_parser(xml: String) -> usize {
    let mut parser = ByteParser::new().unwrap();
    for chunk in black_box(xml.as_bytes()).chunks(64 * 1024) {
        assert!(parser.push(chunk).unwrap().next_item().is_none());
    }
    let mut items = parser.finish().unwrap();
    let Some(Ok(ParserItem::Complete(document))) = items.next_item() else {
        panic!("benchmark input has no external resources");
    };
    document.root().as_node().children().count()
}

#[metabench::benchmark(BENCH_ENTRY_READ_ONLY_PARSE, ENTRY_POINT_GROUP, "read_only_parse")]
#[bench::wide(default_document(Shape::Wide))]
#[bench::deep(default_document(Shape::Deep))]
#[bench::text(default_document(Shape::Text))]
#[bench::namespaces(default_document(Shape::Namespaces))]
#[bench::wide_owned_256(wide_owned_256())]
fn entry_read_only_parse(xml: String) -> usize {
    ReadOnlyDocument::parse(StringEventReader::from_str(black_box(&xml)))
        .unwrap()
        .root()
        .as_node()
        .children()
        .count()
}

/// A named way to build a tree from a document's text, returning a count that keeps the tree live.
type EntryPoint = (&'static str, fn(String) -> usize);

fn register_entry_points(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(ENTRY_POINT_GROUP);
    let entries: [EntryPoint; 4] = [
        (
            BENCH_ENTRY_DOCUMENT_PARSE.benchmark_name(),
            entry_document_parse,
        ),
        (
            BENCH_ENTRY_PARSE_DOCUMENT.benchmark_name(),
            entry_parse_document,
        ),
        (BENCH_ENTRY_BYTE_PARSER.benchmark_name(), entry_byte_parser),
        (
            BENCH_ENTRY_READ_ONLY_PARSE.benchmark_name(),
            entry_read_only_parse,
        ),
    ];
    for (name, entry) in entries {
        for (case, input) in ENTRY_POINT_CASES {
            group.bench_with_input(BenchmarkId::new(name, case), &(), |b, ()| {
                b.iter_batched(input, entry, BatchSize::LargeInput);
            });
        }
    }
    group.finish();
}

#[expect(
    clippy::too_many_lines,
    reason = "registration keeps all case IDs together"
)]
fn register(criterion: &mut Criterion) {
    register_entry_points(criterion);
    let mut group = criterion.benchmark_group(DOM_GROUP);
    for shape in Shape::ALL {
        group.bench_with_input(
            BenchmarkId::new(BENCH_BUILD_DOM_XMLTREE.benchmark_name(), shape.name()),
            &(),
            |b, ()| {
                b.iter_batched(
                    || default_document(shape),
                    build_dom_xmltree,
                    BatchSize::LargeInput,
                );
            },
        );
    }
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_MUTABLE.benchmark_name(), "wide"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Wide),
                build_dom_mutable,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_MUTABLE.benchmark_name(), "deep"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Deep),
                build_dom_mutable,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_MUTABLE.benchmark_name(), "text"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Text),
                build_dom_mutable,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_MUTABLE.benchmark_name(), "namespaces"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Namespaces),
                build_dom_mutable,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_READ_ONLY.benchmark_name(), "wide"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Wide),
                build_dom_read_only,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_READ_ONLY.benchmark_name(), "deep"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Deep),
                build_dom_read_only,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_READ_ONLY.benchmark_name(), "text"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Text),
                build_dom_read_only,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_READ_ONLY.benchmark_name(), "namespaces"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Namespaces),
                build_dom_read_only,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_ROXMLTREE.benchmark_name(), "wide"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Wide),
                build_dom_roxmltree,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_ROXMLTREE.benchmark_name(), "deep"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Deep),
                build_dom_roxmltree,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_ROXMLTREE.benchmark_name(), "text"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Text),
                build_dom_roxmltree,
                BatchSize::LargeInput,
            );
        },
    );
    group.bench_with_input(
        BenchmarkId::new(BENCH_BUILD_DOM_ROXMLTREE.benchmark_name(), "namespaces"),
        &(),
        |b, ()| {
            b.iter_batched(
                || default_document(Shape::Namespaces),
                build_dom_roxmltree,
                BatchSize::LargeInput,
            );
        },
    );
    group.finish();
}

metabench::main!(
    criterion = register,
    benchmarks = [
        BENCH_BUILD_DOM_MUTABLE,
        BENCH_BUILD_DOM_READ_ONLY,
        BENCH_BUILD_DOM_ROXMLTREE,
        BENCH_BUILD_DOM_XMLTREE,
        BENCH_ENTRY_DOCUMENT_PARSE,
        BENCH_ENTRY_PARSE_DOCUMENT,
        BENCH_ENTRY_BYTE_PARSER,
        BENCH_ENTRY_READ_ONLY_PARSE,
    ]
);

#[path = "../support/mod.rs"]
mod support;
