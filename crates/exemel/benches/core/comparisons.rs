//! Customer scenarios and contender equivalence checks through Metabench.
//!
//! Each group identifies a scenario and contender. `scripts/perf_report.rs` collects the native
//! instruction counts and combines them with the specialized competitive suites.
//!
//! The `core_memory` target measures heap use over the same corpus.

#![expect(clippy::unwrap_used, clippy::panic, reason = "benchmark code")]

use std::hint::black_box;

use crate::support::corpus::{self, Shape};
use crate::support::scenario::{Contender, measured};
use criterion::BatchSize;
use criterion::{BenchmarkId, Criterion, Throughput};
use exemel::compile::CompilationStep;
use exemel::dom::{Document, ReadOnlyDocument};
use exemel::schematron::Schematron;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
use exemel::xsd;
use exemel::xsd::{Schema, SchemaForStreaming};
use exemel::xslt;
use exemel::xslt::Stylesheet;
use std::sync::OnceLock;

#[path = "support/comparison.rs"]
mod work;

/// Register one benchmark per supporting contender, for every corpus shape.
///
/// Shape is a second axis over contenders: a crate that wins on flat records may lose on deep
/// nesting, and collapsing that into one number hides what a reader most needs to see.
fn per_shape(c: &mut Criterion, id: &str, shapes: &[Shape]) {
    let mut group = c.benchmark_group(id);
    for &shape in shapes {
        let doc = corpus::default_document(shape);
        group.throughput(Throughput::Bytes(doc.len() as u64));
        let expected = stream_workload(id, Contender::Exemel)(&doc);
        for who in measured(id) {
            let run = stream_workload(id, who);
            assert_eq!(
                run(&doc),
                expected,
                "{id}/{}: {who:?} does different work",
                shape.name()
            );
            group.bench_with_input(BenchmarkId::new(who.name(), shape.name()), &(), |b, ()| {
                b.iter(|| black_box(run(black_box(&doc))));
            });
        }
        let cooked = cooked_stream_workload(id);
        assert_eq!(
            cooked(&doc),
            expected,
            "{id}/{}: exemel-cooked does different work",
            shape.name()
        );
        group.bench_with_input(
            BenchmarkId::new("exemel-cooked", shape.name()),
            &(),
            |b, ()| {
                b.iter(|| black_box(cooked(black_box(&doc))));
            },
        );
    }
    group.finish();
}

/// The standard shapes plus the namespace shape whose URIs repeat, for the scenarios whose cost
/// depends on how namespace URIs are interned.
const NAMESPACE_SHAPES: [Shape; 5] = [
    Shape::Wide,
    Shape::Deep,
    Shape::Text,
    Shape::Namespaces,
    Shape::NamespacesRepeated,
];

fn stream_count(c: &mut Criterion) {
    per_shape(c, "stream_count", &NAMESPACE_SHAPES);
}

fn stream_attributes(c: &mut Criterion) {
    per_shape(c, "stream_attributes", &Shape::ALL);
}

fn stream_namespaces(c: &mut Criterion) {
    per_shape(c, "stream_namespaces", &NAMESPACE_SHAPES);
}

fn build_tree(c: &mut Criterion) {
    let mut group = c.benchmark_group("build_tree");
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        group.throughput(Throughput::Bytes(doc.len() as u64));
        let expected = work::build_tree_roxmltree(&doc);
        for (name, build) in [
            ("exemel", work::build_tree_read_only as fn(&str) -> u64),
            ("exemel-mutable", work::build_tree_mutable),
            ("xmltree", work::build_tree_xmltree),
        ] {
            assert_eq!(
                build(&doc),
                expected,
                "build_tree/{}: {name} does different work",
                shape.name()
            );
        }
        group.bench_with_input(BenchmarkId::new("exemel", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_build_read_only(black_box(&doc))));
        });
        group.bench_with_input(
            BenchmarkId::new("exemel-mutable", shape.name()),
            &(),
            |b, ()| {
                b.iter(|| black_box(bench_build_mutable(black_box(&doc))));
            },
        );
        group.bench_with_input(BenchmarkId::new("roxmltree", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_build_roxmltree(black_box(&doc))));
        });
        group.bench_with_input(BenchmarkId::new("xmltree", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_build_xmltree(black_box(&doc))));
        });
    }
    group.finish();
}

fn navigate_tree(c: &mut Criterion) {
    // Trees are built once per shape, outside the measured region, so this isolates navigation
    // from construction — which is the whole reason both scenarios exist.
    let mut group = c.benchmark_group("navigate_tree");
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        let tree = Document::parse(StringEventReader::from_str(&doc)).unwrap();
        group.bench_with_input(BenchmarkId::new("exemel", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_navigate_exemel(black_box(&tree))));
        });
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&doc)).unwrap();
        group.bench_with_input(
            BenchmarkId::new("exemel-read-only", shape.name()),
            &(),
            |b, ()| {
                b.iter(|| black_box(bench_navigate_read_only(black_box(&read_only))));
            },
        );
        let ro = roxmltree::Document::parse(&doc).unwrap();
        let expected = work::navigate_roxmltree(&ro);
        assert_eq!(
            work::navigate_exemel(&tree),
            expected,
            "navigate_tree/{}: exemel",
            shape.name()
        );
        assert_eq!(
            work::navigate_read_only(&read_only),
            expected,
            "navigate_tree/{}: exemel-read-only",
            shape.name()
        );
        assert_eq!(
            work::navigate_generic(tree.root().as_node()),
            expected,
            "navigate_tree/{}: exemel-mutable-generic",
            shape.name()
        );
        assert_eq!(
            work::navigate_generic(read_only.root().as_node()),
            expected,
            "navigate_tree/{}: exemel-read-only-generic",
            shape.name()
        );
        group.bench_with_input(
            BenchmarkId::new("exemel-mutable-generic", shape.name()),
            &(),
            |b, ()| {
                b.iter(|| black_box(bench_navigate_mutable_generic(black_box(&tree))));
            },
        );
        group.bench_with_input(
            BenchmarkId::new("exemel-read-only-generic", shape.name()),
            &(),
            |b, ()| {
                b.iter(|| black_box(bench_navigate_read_only_generic(black_box(&read_only))));
            },
        );
        group.bench_with_input(BenchmarkId::new("roxmltree", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_navigate_roxmltree(black_box(&ro))));
        });
        let xmltree = support::xmltree::parse(&doc).unwrap();
        assert_eq!(
            support::xmltree::navigate(&xmltree),
            expected,
            "navigate_tree/{}: xmltree",
            shape.name()
        );
        group.bench_with_input(BenchmarkId::new("xmltree", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_navigate_xmltree(black_box(&xmltree))));
        });
    }
    group.finish();
}

fn serialize_tree(c: &mut Criterion) {
    let mut group = c.benchmark_group("serialize_tree");
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        let tree = Document::parse(StringEventReader::from_str(&doc)).unwrap();
        group.throughput(Throughput::Bytes(doc.len() as u64));
        group.bench_with_input(BenchmarkId::new("exemel", shape.name()), &(), |b, ()| {
            b.iter(|| black_box(bench_serialize_exemel(black_box(&tree))));
        });
    }
    group.finish();
}

fn stream_write(c: &mut Criterion) {
    let mut group = c.benchmark_group("stream_write");
    let contacts = work::contacts_case(work::CONTACT_COUNT);
    let output_bytes = work::stream_write(Contender::Exemel, &contacts).len();
    group.throughput(Throughput::Bytes(output_bytes as u64));
    for who in measured("stream_write") {
        work::assert_contacts_output(&contacts, &work::stream_write(who, &contacts));
    }
    work::assert_contacts_output(&contacts, &work::write_exemel_derived(&contacts));
    work::assert_contacts_output(&contacts, &work::write_exemel_indented(&contacts));
    work::assert_contacts_output(&contacts, &work::write_exemel_scoped(&contacts));
    for who in measured("stream_write") {
        group.bench_with_input(BenchmarkId::new(who.name(), "contacts500"), &(), |b, ()| {
            b.iter(|| black_box(work::stream_write(who, black_box(&contacts))));
        });
    }
    group.bench_with_input(
        BenchmarkId::new("exemel-derived", "contacts500"),
        &(),
        |b, ()| {
            b.iter(|| black_box(work::write_exemel_derived(black_box(&contacts))));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("exemel-indented", "contacts500"),
        &(),
        |b, ()| {
            b.iter(|| black_box(bench_stream_write_exemel_indented(black_box(&contacts))));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("exemel-scoped", "contacts500"),
        &(),
        |b, ()| {
            b.iter(|| black_box(bench_stream_write_exemel_scoped(black_box(&contacts))));
        },
    );
    group.finish();
}

fn xpath_query(c: &mut Criterion) {
    // Both the tree and the compiled expression are prepared outside the measured region, so this
    // times evaluation alone rather than expression compilation.
    let doc = corpus::records(corpus::RECORD_COUNT);
    let tree = Document::parse(StringEventReader::from_str(&doc)).unwrap();
    let compiled = work::compile_xpath_exemel();
    let reverse = work::compile_xpath_reverse_exemel();
    let mut group = c.benchmark_group("xpath_query");
    group.bench_with_input(BenchmarkId::new("exemel", "select"), &(), |b, ()| {
        b.iter(|| black_box(bench_xpath_select((black_box(&compiled), black_box(&tree)))));
    });
    // The reverse axes traverse differently from the forward ones and are the reason a step
    // re-sorts its result into document order, so a published report carrying only `select` says
    // nothing about what they cost.
    group.bench_with_input(
        BenchmarkId::new("exemel", "select_reverse"),
        &(),
        |b, ()| {
            b.iter(|| black_box(bench_xpath_reverse((black_box(&reverse), black_box(&tree)))));
        },
    );
    group.finish();
}

// Schema compilation happens once per schema and validation once per document, so they have
// completely different frequency arguments and are measured separately. `exemel/validate` is the
// recurring per-document cost, with the schema compiled outside the timed region as `xpath_query`
// already does for its expression; `exemel/compile` keeps the one-time cost visible rather than
// buried; `exemel/compile+validate` preserves the cold-start figure. Bundling them hid regressions
// in both directions, since either half can shelter behind the other dominating. `exemel/stream`
// validates the same records from bytes against a streaming schema, without an instance tree.
fn validate_schema(c: &mut Criterion) {
    let (schema, instance) = work::schema_corpus();
    let compiled = Document::parse(StringEventReader::from_str(&schema))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .map(|step| match step {
            CompilationStep::Complete(schema) => schema,
            CompilationStep::Document(_) => {
                panic!("benchmark schema has no references")
            }
        })
        .expect("bench schema compiles");
    let mut group = c.benchmark_group("validate_schema");
    group.throughput(Throughput::Bytes(instance.len() as u64));
    group.bench_with_input(BenchmarkId::new("exemel", "validate"), &(), |b, ()| {
        b.iter(|| {
            black_box(bench_schema_validate((
                black_box(&compiled),
                black_box(&instance),
            )))
        });
    });
    group.bench_with_input(BenchmarkId::new("exemel", "compile"), &(), |b, ()| {
        b.iter(|| black_box(bench_schema_compile(black_box(&schema))));
    });
    let (streaming, streaming_instance) = work::streaming_schema_corpus();
    group.bench_with_input(BenchmarkId::new("exemel", "stream"), &(), |b, ()| {
        b.iter(|| {
            black_box(bench_schema_stream((
                black_box(&streaming),
                black_box(&streaming_instance),
            )))
        });
    });
    group.bench_with_input(
        BenchmarkId::new("exemel/compile+validate", "default"),
        &(),
        |b, ()| {
            b.iter(|| {
                black_box(bench_schema_cold((
                    black_box(&schema),
                    black_box(&instance),
                )))
            });
        },
    );
    group.finish();
}

// Schematron validation takes the read-only store by default. It has no element-name index, so
// every pattern walks the tree; `patterns100` adds 100 patterns whose contexts match nothing.
fn validate_schematron(c: &mut Criterion) {
    let mut group = c.benchmark_group("validate_schematron");
    for (case, patterns, records) in [
        ("records300", 0, 300),
        ("records3000", 0, 3_000),
        ("patterns100", 100, 300),
    ] {
        let (schema, source) = work::schematron_read_only_inputs(patterns, records);
        assert!(work::schematron_validate_read_only(&schema, &source));
        group.bench_with_input(BenchmarkId::new("exemel", case), &(), |b, ()| {
            b.iter(|| {
                black_box(bench_schematron_validate((
                    black_box(&schema),
                    black_box(&source),
                )))
            });
        });
    }
    group.finish();
}

fn validate_dtd(c: &mut Criterion) {
    let mut group = c.benchmark_group("validate_dtd");
    for (shape, records, declarations) in [
        ("records500", 500, 16),
        ("records5000", 5_000, 16),
        ("decls256", 500, 256),
    ] {
        let document = work::dtd_corpus(records, declarations);
        assert!(work::validate_dtd_exemel(&document));
        group.throughput(Throughput::Bytes(document.len() as u64));
        group.bench_with_input(BenchmarkId::new("exemel", shape), &(), |b, ()| {
            b.iter(|| black_box(bench_dtd_validate(black_box(&document))));
        });
    }
    group.finish();
}

// Split for the same reason as `validate_schema`: a stylesheet is compiled once and applied to many
// documents. `exemel/transform` has both the compiled stylesheet and the parsed source outside the
// timed region, so it times the transform itself.
fn transform_xslt(c: &mut Criterion) {
    let (sheet, input) = work::xslt_corpus();
    let compiled = Document::parse(StringEventReader::from_str(&sheet))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .expect("bench stylesheet compiles");
    let mut group = c.benchmark_group("transform_xslt");
    group.throughput(Throughput::Bytes(input.len() as u64));
    group.bench_with_input(BenchmarkId::new("exemel", "transform"), &(), |b, ()| {
        b.iter(|| {
            black_box(bench_xslt_transform((
                black_box(&compiled),
                black_box(&input),
            )))
        });
    });
    group.bench_with_input(BenchmarkId::new("exemel", "compile"), &(), |b, ()| {
        b.iter(|| black_box(bench_xslt_compile(black_box(&sheet))));
    });
    group.bench_with_input(
        BenchmarkId::new("exemel/compile+transform", "default"),
        &(),
        |b, ()| {
            b.iter(|| black_box(bench_xslt_cold((black_box(&sheet), black_box(&input)))));
        },
    );
    group.finish();
}

// Canonicalization over both a flat and a deep namespace-bearing document, and in both modes on
// the deep one. Exclusive C14N computes the visibly-utilized namespace set per element while C14N
// 1.0 does not, so the pair is what shows whether depth costs the exclusive path extra.
fn canonicalize(c: &mut Criterion) {
    let flat_src = work::c14n_corpus();
    let flat =
        Document::parse(StringEventReader::from_str(&flat_src)).expect("bench corpus parses");
    let deep_src = work::c14n_deep_ns_corpus();
    let deep =
        Document::parse(StringEventReader::from_str(&deep_src)).expect("deep bench corpus parses");
    let mut group = c.benchmark_group("canonicalize");
    group.throughput(Throughput::Bytes(flat_src.len() as u64));
    group.bench_with_input(BenchmarkId::new("exemel", "records"), &(), |b, ()| {
        b.iter(|| black_box(bench_c14n_records(black_box(&flat))));
    });
    group.bench_with_input(BenchmarkId::new("exemel", "deep"), &(), |b, ()| {
        b.iter(|| black_box(bench_c14n_deep(black_box(&deep))));
    });
    group.bench_with_input(
        BenchmarkId::new("exemel/deep-exclusive", "default"),
        &(),
        |b, ()| {
            b.iter(|| black_box(bench_c14n_exclusive(black_box(&deep))));
        },
    );
    group.finish();
}

// Split for the same reason as `validate_schema`: a document is signed once and verified by every
// recipient, so the two have different frequency arguments and must not shelter behind each other.
// Both parse the document outside the timed region, since parsing is already measured by
// `build_tree` and would otherwise dominate.
fn sign_verify(c: &mut Criterion) {
    let src_xml = work::sign_corpus();
    let source =
        Document::parse(StringEventReader::from_str(&src_xml)).expect("bench corpus parses");
    let signed = work::signed_corpus();
    let mut group = c.benchmark_group("sign_verify");
    group.throughput(Throughput::Bytes(src_xml.len() as u64));
    group.bench_with_input(BenchmarkId::new("exemel", "sign"), &(), |b, ()| {
        b.iter_batched(
            || work::sign_inputs(&source),
            |input| black_box(bench_sign(black_box(input))),
            BatchSize::LargeInput,
        );
    });
    group.bench_with_input(BenchmarkId::new("exemel", "verify"), &(), |b, ()| {
        b.iter(|| black_box(bench_verify(black_box(&signed))));
    });
    group.finish();
}

fn shape_document(shape: Shape) -> &'static str {
    static WIDE: OnceLock<String> = OnceLock::new();
    static DEEP: OnceLock<String> = OnceLock::new();
    static TEXT: OnceLock<String> = OnceLock::new();
    static NAMESPACES: OnceLock<String> = OnceLock::new();
    static NAMESPACES_REPEATED: OnceLock<String> = OnceLock::new();
    let cell = match shape {
        Shape::Wide => &WIDE,
        Shape::Deep => &DEEP,
        Shape::Text => &TEXT,
        Shape::Namespaces => &NAMESPACES,
        Shape::NamespacesRepeated => &NAMESPACES_REPEATED,
    };
    cell.get_or_init(|| corpus::default_document(shape))
        .as_str()
}

fn records_document() -> &'static str {
    static RECORDS: OnceLock<String> = OnceLock::new();
    RECORDS
        .get_or_init(|| corpus::records(corpus::RECORD_COUNT))
        .as_str()
}

// Native cases borrow prepared inputs for the lifetime of the short-lived benchmark process.
fn fixture<T: 'static>(input: T) -> &'static T {
    Box::leak(Box::new(input))
}

macro_rules! customer_workload {
    ($id:ident, $function:ident, $group:literal, $name:literal, $type:ty, $output:ty, $body:expr, [$($case:ident => $input:expr),+ $(,)?]) => {
        #[metabench::benchmark($id, $group, $name)]
        $(#[bench::$case($input)])+
        fn $function(input: $type) -> $output { ($body)(input) }
    };
}

customer_workload!(BENCH_STREAM_COUNT_EXEMEL, bench_stream_count_exemel, "stream_count", "exemel", &str, u64, |doc: &str| work::stream_count(Contender::Exemel, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_COUNT_QUICK_XML, bench_stream_count_quick_xml, "stream_count", "quick-xml", &str, u64, |doc: &str| work::stream_count(Contender::QuickXml, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_COUNT_XML_RS, bench_stream_count_xml_rs, "stream_count", "xml-rs", &str, u64, |doc: &str| work::stream_count(Contender::XmlRs, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_ATTRIBUTES_EXEMEL, bench_stream_attributes_exemel, "stream_attributes", "exemel", &str, u64, |doc: &str| work::stream_attributes(Contender::Exemel, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_STREAM_ATTRIBUTES_QUICK_XML, bench_stream_attributes_quick_xml, "stream_attributes", "quick-xml", &str, u64, |doc: &str| work::stream_attributes(Contender::QuickXml, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_STREAM_ATTRIBUTES_XML_RS, bench_stream_attributes_xml_rs, "stream_attributes", "xml-rs", &str, u64, |doc: &str| work::stream_attributes(Contender::XmlRs, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_STREAM_NAMESPACES_EXEMEL, bench_stream_namespaces_exemel, "stream_namespaces", "exemel", &str, u64, |doc: &str| work::stream_namespaces(Contender::Exemel, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_NAMESPACES_QUICK_XML, bench_stream_namespaces_quick_xml, "stream_namespaces", "quick-xml", &str, u64, |doc: &str| work::stream_namespaces(Contender::QuickXml, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_NAMESPACES_XML_RS, bench_stream_namespaces_xml_rs, "stream_namespaces", "xml-rs", &str, u64, |doc: &str| work::stream_namespaces(Contender::XmlRs, doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_COUNT_EXEMEL_COOKED, bench_stream_count_exemel_cooked, "stream_count", "exemel-cooked", &str, u64, |doc: &str| work::stream_count_cooked(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_STREAM_ATTRIBUTES_EXEMEL_COOKED, bench_stream_attributes_exemel_cooked, "stream_attributes", "exemel-cooked", &str, u64, |doc: &str| work::stream_attributes_cooked(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_STREAM_NAMESPACES_EXEMEL_COOKED, bench_stream_namespaces_exemel_cooked, "stream_namespaces", "exemel-cooked", &str, u64, |doc: &str| work::stream_namespaces_cooked(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
    namespaces_repeated => shape_document(Shape::NamespacesRepeated),
]);
customer_workload!(BENCH_BUILD_READ_ONLY, bench_build_read_only, "build_tree", "exemel", &str, u64, |doc: &str| work::build_tree_read_only(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_BUILD_MUTABLE, bench_build_mutable, "build_tree", "exemel-mutable", &str, u64, |doc: &str| work::build_tree_mutable(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_BUILD_ROXMLTREE, bench_build_roxmltree, "build_tree", "roxmltree", &str, u64, |doc: &str| work::build_tree_roxmltree(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_BUILD_XMLTREE, bench_build_xmltree, "build_tree", "xmltree", &str, u64, |doc: &str| work::build_tree_xmltree(doc), [
    wide => shape_document(Shape::Wide),
    deep => shape_document(Shape::Deep),
    text => shape_document(Shape::Text),
    namespaces => shape_document(Shape::Namespaces),
]);
customer_workload!(BENCH_NAVIGATE_EXEMEL, bench_navigate_exemel, "navigate_tree", "exemel", &Document, u64, |doc: &Document| work::navigate_exemel(doc), [
    wide => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Wide))).unwrap()),
    deep => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Deep))).unwrap()),
    text => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Text))).unwrap()),
    namespaces => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Namespaces))).unwrap()),
]);
customer_workload!(BENCH_NAVIGATE_READ_ONLY, bench_navigate_read_only, "navigate_tree", "exemel-read-only", &ReadOnlyDocument, u64, |doc: &ReadOnlyDocument| work::navigate_read_only(doc), [
    wide => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Wide))).unwrap()),
    deep => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Deep))).unwrap()),
    text => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Text))).unwrap()),
    namespaces => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Namespaces))).unwrap()),
]);
customer_workload!(BENCH_NAVIGATE_MUTABLE_GENERIC, bench_navigate_mutable_generic, "navigate_tree", "exemel-mutable-generic", &Document, u64, |doc: &Document| work::navigate_generic(doc.root().as_node()), [
    wide => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Wide))).unwrap()),
    deep => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Deep))).unwrap()),
    text => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Text))).unwrap()),
    namespaces => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Namespaces))).unwrap()),
]);
customer_workload!(BENCH_NAVIGATE_READ_ONLY_GENERIC, bench_navigate_read_only_generic, "navigate_tree", "exemel-read-only-generic", &ReadOnlyDocument, u64, |doc: &ReadOnlyDocument| work::navigate_generic(doc.root().as_node()), [
    wide => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Wide))).unwrap()),
    deep => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Deep))).unwrap()),
    text => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Text))).unwrap()),
    namespaces => fixture(ReadOnlyDocument::parse(StringEventReader::from_str(shape_document(Shape::Namespaces))).unwrap()),
]);
customer_workload!(BENCH_NAVIGATE_ROXMLTREE, bench_navigate_roxmltree, "navigate_tree", "roxmltree", &roxmltree::Document<'_>, u64, |doc: &roxmltree::Document<'_>| work::navigate_roxmltree(doc), [
    wide => fixture(roxmltree::Document::parse(shape_document(Shape::Wide)).unwrap()),
    deep => fixture(roxmltree::Document::parse(shape_document(Shape::Deep)).unwrap()),
    text => fixture(roxmltree::Document::parse(shape_document(Shape::Text)).unwrap()),
    namespaces => fixture(roxmltree::Document::parse(shape_document(Shape::Namespaces)).unwrap()),
]);
customer_workload!(BENCH_NAVIGATE_XMLTREE, bench_navigate_xmltree, "navigate_tree", "xmltree", &[xmltree::XMLNode], u64, |doc: &[xmltree::XMLNode]| support::xmltree::navigate(doc), [
    wide => fixture(support::xmltree::parse(shape_document(Shape::Wide)).unwrap()),
    deep => fixture(support::xmltree::parse(shape_document(Shape::Deep)).unwrap()),
    text => fixture(support::xmltree::parse(shape_document(Shape::Text)).unwrap()),
    namespaces => fixture(support::xmltree::parse(shape_document(Shape::Namespaces)).unwrap()),
]);
customer_workload!(BENCH_SERIALIZE_EXEMEL, bench_serialize_exemel, "serialize_tree", "exemel", &Document, u64, |doc: &Document| work::serialize_exemel(doc), [
    wide => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Wide))).unwrap()),
    deep => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Deep))).unwrap()),
    text => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Text))).unwrap()),
    namespaces => fixture(Document::parse(StringEventReader::from_str(shape_document(Shape::Namespaces))).unwrap()),
]);
customer_workload!(BENCH_STREAM_WRITE_EXEMEL, bench_stream_write_exemel, "stream_write", "exemel", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::stream_write(Contender::Exemel, contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_STREAM_WRITE_EXEMEL_DERIVED, bench_stream_write_exemel_derived, "stream_write", "exemel-derived", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::write_exemel_derived(contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_STREAM_WRITE_QUICK_XML, bench_stream_write_quick_xml, "stream_write", "quick-xml", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::stream_write(Contender::QuickXml, contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_STREAM_WRITE_XML_RS, bench_stream_write_xml_rs, "stream_write", "xml-rs", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::stream_write(Contender::XmlRs, contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_STREAM_WRITE_EXEMEL_INDENTED, bench_stream_write_exemel_indented, "stream_write", "exemel-indented", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::write_exemel_indented(contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_STREAM_WRITE_EXEMEL_SCOPED, bench_stream_write_exemel_scoped, "stream_write", "exemel-scoped", &[work::Contact], Vec<u8>, |contacts: &[work::Contact]| work::write_exemel_scoped(contacts), [
    contacts500 => fixture(work::contacts_case(work::CONTACT_COUNT)).as_slice(),
]);
customer_workload!(BENCH_XPATH_SELECT, bench_xpath_select, "xpath_query", "exemel", (&XPath, &Document), u64, |input: (&XPath, &Document)| work::xpath_exemel_precompiled(input.0,input.1), [
    select => { let pair = fixture((work::compile_xpath_exemel(),Document::parse(StringEventReader::from_str(records_document())).unwrap())); (&pair.0,&pair.1) },
]);
customer_workload!(BENCH_XPATH_REVERSE, bench_xpath_reverse, "xpath_query", "exemel", (&XPath, &Document), u64, |input: (&XPath, &Document)| work::xpath_exemel_precompiled(input.0,input.1), [
    select_reverse => { let pair = fixture((work::compile_xpath_reverse_exemel(),Document::parse(StringEventReader::from_str(records_document())).unwrap())); (&pair.0,&pair.1) },
]);
customer_workload!(BENCH_SCHEMA_VALIDATE, bench_schema_validate, "validate_schema", "exemel", (&Schema, &str), bool, |input: (&Schema, &str)| work::validate_exemel_precompiled(input.0,input.1), [
    validate => { let pair = fixture({ let (schema, instance) = work::schema_corpus(); (Document::parse(StringEventReader::from_str(&schema)).map_err(xsd::CompilationError::from).and_then(Schema::compile).map(|step| match step {
            CompilationStep::Complete(schema) => schema,
            CompilationStep::Document(_) => panic!("benchmark schema has no references"),
        }).unwrap(), instance) }); (&pair.0,pair.1.as_str()) },
]);
customer_workload!(BENCH_SCHEMA_STREAM, bench_schema_stream, "validate_schema", "exemel", (&SchemaForStreaming, &str), bool, |input: (&SchemaForStreaming, &str)| work::validate_exemel_streaming(input.0,input.1), [
    stream => { let pair = fixture(work::streaming_schema_corpus()); (&pair.0,pair.1.as_str()) },
]);
customer_workload!(BENCH_SCHEMA_COMPILE, bench_schema_compile, "validate_schema", "exemel", &str, bool, |schema: &str| work::compile_schema_exemel(schema), [
    compile => fixture(work::schema_corpus().0).as_str(),
]);
customer_workload!(BENCH_SCHEMA_COLD, bench_schema_cold, "validate_schema", "exemel/compile+validate", (&str,&str), bool, |input: (&str,&str)| work::validate_exemel(input.0,input.1), [
    default => { let pair = fixture(work::schema_corpus()); (pair.0.as_str(),pair.1.as_str()) },
]);
customer_workload!(BENCH_SCHEMATRON_VALIDATE, bench_schematron_validate, "validate_schematron", "exemel", (&Schematron, &ReadOnlyDocument), bool, |input: (&Schematron, &ReadOnlyDocument)| work::schematron_validate_read_only(input.0,input.1), [
    records300 => { let pair = fixture(work::schematron_read_only_inputs(0, 300)); (&pair.0,&pair.1) },
    records3000 => { let pair = fixture(work::schematron_read_only_inputs(0, 3_000)); (&pair.0,&pair.1) },
    patterns100 => { let pair = fixture(work::schematron_read_only_inputs(100, 300)); (&pair.0,&pair.1) },
]);
customer_workload!(BENCH_DTD_VALIDATE, bench_dtd_validate, "validate_dtd", "exemel", &str, bool, |doc: &str| work::validate_dtd_exemel(doc), [
    records500 => fixture(work::dtd_corpus(500, 16)).as_str(),
    records5000 => fixture(work::dtd_corpus(5_000, 16)).as_str(),
    decls256 => fixture(work::dtd_corpus(500, 256)).as_str(),
]);
customer_workload!(BENCH_XSLT_TRANSFORM, bench_xslt_transform, "transform_xslt", "exemel", (&Stylesheet, &str), u64, |input: (&Stylesheet, &str)| work::transform_exemel_precompiled(input.0,input.1), [
    transform => { let pair = fixture({ let (sheet, input) = work::xslt_corpus(); (Document::parse(StringEventReader::from_str(&sheet)).map_err(xslt::CompilationError::from).and_then(|document| Stylesheet::compile(document)?.into_result()).unwrap(),input) }); (&pair.0,pair.1.as_str()) },
]);
customer_workload!(BENCH_XSLT_COMPILE, bench_xslt_compile, "transform_xslt", "exemel", &str, bool, |sheet: &str| work::compile_stylesheet_exemel(sheet), [
    compile => fixture(work::xslt_corpus().0).as_str(),
]);
customer_workload!(BENCH_XSLT_COLD, bench_xslt_cold, "transform_xslt", "exemel/compile+transform", (&str,&str), u64, |input: (&str,&str)| work::transform_exemel(input.0,input.1), [
    default => { let pair = fixture(work::xslt_corpus()); (pair.0.as_str(),pair.1.as_str()) },
]);
customer_workload!(BENCH_C14N_RECORDS, bench_c14n_records, "canonicalize", "exemel", &Document, u64, |doc: &Document| work::canonicalize_exemel(doc), [
    records => fixture(Document::parse(StringEventReader::from_str(&(work::c14n_corpus()))).unwrap()),
]);
customer_workload!(BENCH_C14N_DEEP, bench_c14n_deep, "canonicalize", "exemel", &Document, u64, |doc: &Document| work::canonicalize_exemel(doc), [
    deep => fixture(Document::parse(StringEventReader::from_str(&(work::c14n_deep_ns_corpus()))).unwrap()),
]);
customer_workload!(BENCH_C14N_EXCLUSIVE, bench_c14n_exclusive, "canonicalize", "exemel/deep-exclusive", &Document, u64, |doc: &Document| work::canonicalize_exclusive_exemel(doc), [
    default => fixture(Document::parse(StringEventReader::from_str(&(work::c14n_deep_ns_corpus()))).unwrap()),
]);
customer_workload!(BENCH_SIGN, bench_sign, "sign_verify", "exemel", work::SignInputs<'_>, u64, |input: work::SignInputs<'_>| work::sign_exemel(input), [
    sign => work::sign_inputs(fixture(Document::parse(StringEventReader::from_str(&(work::sign_corpus()))).unwrap())),
]);
customer_workload!(BENCH_VERIFY, bench_verify, "sign_verify", "exemel", &Document, bool, |doc: &Document| work::verify_exemel(doc), [
    verify => fixture(work::signed_corpus()),
]);

fn stream_workload(id: &str, who: Contender) -> fn(&str) -> u64 {
    match (id, who) {
        ("stream_count", Contender::Exemel) => bench_stream_count_exemel,
        ("stream_count", Contender::QuickXml) => bench_stream_count_quick_xml,
        ("stream_count", Contender::XmlRs) => bench_stream_count_xml_rs,
        ("stream_attributes", Contender::Exemel) => bench_stream_attributes_exemel,
        ("stream_attributes", Contender::QuickXml) => bench_stream_attributes_quick_xml,
        ("stream_attributes", Contender::XmlRs) => bench_stream_attributes_xml_rs,
        ("stream_namespaces", Contender::Exemel) => bench_stream_namespaces_exemel,
        ("stream_namespaces", Contender::QuickXml) => bench_stream_namespaces_quick_xml,
        ("stream_namespaces", Contender::XmlRs) => bench_stream_namespaces_xml_rs,
        _ => panic!("unsupported stream scenario/contender: {id}/{who:?}"),
    }
}

fn cooked_stream_workload(id: &str) -> fn(&str) -> u64 {
    match id {
        "stream_count" => bench_stream_count_exemel_cooked,
        "stream_attributes" => bench_stream_attributes_exemel_cooked,
        "stream_namespaces" => bench_stream_namespaces_exemel_cooked,
        _ => panic!("unsupported cooked stream scenario: {id}"),
    }
}

fn register(c: &mut Criterion) {
    stream_count(c);
    stream_attributes(c);
    stream_namespaces(c);
    build_tree(c);
    navigate_tree(c);
    serialize_tree(c);
    stream_write(c);
    xpath_query(c);
    validate_schema(c);
    validate_schematron(c);
    validate_dtd(c);
    transform_xslt(c);
    canonicalize(c);
    sign_verify(c);
}

metabench::main!(
    criterion = register,
    benchmarks = [
        BENCH_STREAM_COUNT_EXEMEL,
        BENCH_STREAM_COUNT_QUICK_XML,
        BENCH_STREAM_COUNT_XML_RS,
        BENCH_STREAM_ATTRIBUTES_EXEMEL,
        BENCH_STREAM_ATTRIBUTES_QUICK_XML,
        BENCH_STREAM_ATTRIBUTES_XML_RS,
        BENCH_STREAM_NAMESPACES_EXEMEL,
        BENCH_STREAM_NAMESPACES_QUICK_XML,
        BENCH_STREAM_NAMESPACES_XML_RS,
        BENCH_STREAM_COUNT_EXEMEL_COOKED,
        BENCH_STREAM_ATTRIBUTES_EXEMEL_COOKED,
        BENCH_STREAM_NAMESPACES_EXEMEL_COOKED,
        BENCH_BUILD_READ_ONLY,
        BENCH_BUILD_MUTABLE,
        BENCH_BUILD_ROXMLTREE,
        BENCH_BUILD_XMLTREE,
        BENCH_NAVIGATE_EXEMEL,
        BENCH_NAVIGATE_READ_ONLY,
        BENCH_NAVIGATE_MUTABLE_GENERIC,
        BENCH_NAVIGATE_READ_ONLY_GENERIC,
        BENCH_NAVIGATE_ROXMLTREE,
        BENCH_NAVIGATE_XMLTREE,
        BENCH_SERIALIZE_EXEMEL,
        BENCH_STREAM_WRITE_EXEMEL,
        BENCH_STREAM_WRITE_EXEMEL_DERIVED,
        BENCH_STREAM_WRITE_QUICK_XML,
        BENCH_STREAM_WRITE_XML_RS,
        BENCH_STREAM_WRITE_EXEMEL_INDENTED,
        BENCH_STREAM_WRITE_EXEMEL_SCOPED,
        BENCH_XPATH_SELECT,
        BENCH_XPATH_REVERSE,
        BENCH_SCHEMA_VALIDATE,
        BENCH_SCHEMA_STREAM,
        BENCH_SCHEMA_COMPILE,
        BENCH_SCHEMA_COLD,
        BENCH_SCHEMATRON_VALIDATE,
        BENCH_DTD_VALIDATE,
        BENCH_XSLT_TRANSFORM,
        BENCH_XSLT_COMPILE,
        BENCH_XSLT_COLD,
        BENCH_C14N_RECORDS,
        BENCH_C14N_DEEP,
        BENCH_C14N_EXCLUSIVE,
        BENCH_SIGN,
        BENCH_VERIFY,
    ]
);

#[path = "../support/mod.rs"]
mod support;
