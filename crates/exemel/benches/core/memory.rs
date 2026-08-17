//! Heap-footprint diagnostics over the same corpus as `core/comparisons.rs`.
//!
//! This is not a Criterion benchmark. Allocation counts are exact and deterministic, so sampling
//! them would only add noise; each scenario is run once under the tracking allocator and the
//! figures are printed as JSON lines. `docs/PERF.md` reports instruction counts separately.
//!
//! Run it with `cargo bench -p exemel --all-features --bench core_memory`.
//! Add `-- --dom-construction` to measure only public DOM parsing and navigator copies.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    reason = "benchmark code"
)]

use std::collections::BTreeMap;
use std::env;
use std::fmt::Write;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "xslt")]
use work::CollectTransform as _;

use crate::alloc::{Stats, Tracking, measure};
use crate::support::corpus::{self, Shape};
use crate::support::scenario::{CENTRAL_ALLOCATION_SCENARIOS, Contender, measured};
use exemel::xpath::XPath;
use exemel::xsd::Schema;
use exemel::xslt::Stylesheet;

#[path = "support/comparison.rs"]
mod work;

#[path = "support/retained.rs"]
mod retained;

#[path = "../support/xinclude_load.rs"]
mod xinclude_load;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use exemel::xslt;
use xinclude_load::IncludeLoad;

#[global_allocator]
static ALLOC: Tracking = Tracking;

/// Recorded local ceilings for Exemel's allocation counts and peak bytes.
///
/// Default runs assert these upper bounds. Other contenders provide comparison data only.
/// `--measure` reports fresh measurements without these assertions.
const CEILINGS: &[(&str, &str, usize, usize)] = &[
    ("stream_count", "wide", 0, 0),
    ("stream_count", "deep", 0, 0),
    ("stream_count", "text", 0, 0),
    ("stream_count", "namespaces", 0, 0),
    ("stream_attributes", "wide", 0, 0),
    ("stream_attributes", "deep", 0, 0),
    ("stream_attributes", "text", 0, 0),
    ("stream_attributes", "namespaces", 0, 0),
    ("stream_namespaces", "wide", 0, 0),
    ("stream_namespaces", "deep", 0, 0),
    ("stream_namespaces", "text", 0, 0),
    ("stream_namespaces", "namespaces", 1, 160),
    ("build_tree", "wide", 24, 7_755_428),
    ("build_tree", "deep", 25, 14_839_350),
    ("build_tree", "text", 31, 2_337_032),
    ("build_tree", "namespaces", 42, 5_410_966),
    ("navigate_tree", "wide", 0, 0),
    ("navigate_tree", "deep", 0, 0),
    ("navigate_tree", "text", 0, 0),
    ("navigate_tree", "namespaces", 0, 0),
    ("serialize_tree", "wide", 30, 1_900_898),
    ("serialize_tree", "deep", 41, 4_473_030),
    ("serialize_tree", "text", 5, 1_048_967),
    ("serialize_tree", "namespaces", 32, 1_901_133),
    ("stream_write", "contacts500", 34, 152_764),
    ("xpath_query", "select", 29, 183_920),
    ("xpath_query", "select_reverse", 26, 65_616),
    ("validate_schema", "validate", 6_121, 1_501_656),
    ("validate_schema", "compile", 126, 15_265),
    ("validate_schema", "compile+validate", 6_247, 1_501_656),
    ("validate_schema", "ints", 8_207, 779_168),
    ("validate_schema", "asserts", 11_990, 328_238),
    ("validate_dtd", "records500", 2_199, 35_799),
    ("validate_dtd", "records5000", 20_220, 230_096),
    ("validate_dtd", "decls256", 3_897, 220_143),
    ("canonicalize", "records", 10039, 581_965),
    ("canonicalize", "deep", 1029, 45428),
    ("canonicalize", "deep-exclusive", 1032, 45492),
    ("canonicalize", "subset", 2190, 71395),
    ("canonicalize", "subset-deep", 2090, 88749),
    ("sign_verify", "sign", 4_094, 501_260),
    ("sign_verify", "verify", 5_081, 144_123),
    ("transform_xslt", "transform", 8_242, 1_699_811),
    ("transform_xslt", "compile", 290, 12_622),
    ("transform_xslt", "compile+transform", 8_537, 1_711_083),
    ("append_namespaced", "sink-wide512", 28, 104_696),
    ("append_namespaced", "sink-depth64", 39, 58_312),
    ("append_namespaced", "from-nav-wide512", 46, 141_096),
    ("append_namespaced", "from-nav-depth64", 33, 24_160),
    ("append_namespaced", "append-parsed-wide512", 44, 105_312),
    ("append_namespaced", "append-parsed-depth64", 62, 75_184),
    ("xpath_strings", "starts-with", 5, 112),
    ("xpath_strings", "contains", 5, 112),
    ("xpath_strings", "ends-with", 5, 112),
    ("xpath_strings", "substring-before", 6, 18_540),
    ("xpath_strings", "substring-after", 6, 18_540),
    ("xpath_strings", "substring-2", 5, 24_689),
    ("xpath_strings", "substring-3", 5, 18_529),
    ("xslt_generate_id", "records20000", 100_054, 486_172),
    ("xslt_document", "external200", 14_165, 33_942),
    ("xslt_document", "self-dynamic", 1_163, 103_687),
    ("xslt_whitespace", "depth64", 880, 6_145),
    ("schematron_workspace", "fragments100", 1_464, 78_864),
    ("schematron_workspace", "namespaces100", 1_881, 9_128),
    ("schematron_workspace", "document-resolver", 390, 68_288),
    ("dsig_workspace", "unrelated10000", 54, 2_366),
    ("dsig_workspace", "manifest500", 14_094, 132_420),
    ("xsd_enumeration", "atomic1000", 1_463, 106_193),
    ("xsd_enumeration", "list1000", 5_367, 164_706),
    ("xsd_enumeration", "union1000", 6_072, 341_729),
    ("xsd_open_content", "flat1000", 43_515, 985_928),
    ("xsd_open_content", "nested1000", 43_516, 985_928),
    ("xsd_union_memo", "depth22", 102, 3_993),
    ("xsd_simple_assertions", "several3000", 102_146, 754_776),
    ("reader_defaults", "low1", 663, 14_561),
    ("reader_defaults", "high64", 7_859, 21_456),
    ("reader_entities", "refs256", 1_671, 7_891),
    ("reader_entities", "depth64", 813, 22_483),
];

/// Which `CEILINGS` entries were actually reached, by index.
///
/// The final check rejects entries that no measured scenario uses.
static CEILINGS_HIT: [AtomicBool; CEILINGS.len()] =
    [const { AtomicBool::new(false) }; CEILINGS.len()];

/// `--measure` prints fresh exact figures without enforcing the currently recorded ceilings.
static MEASURE_ONLY: AtomicBool = AtomicBool::new(false);

const MUTABLE_BUILD_CEILINGS: &[(&str, usize, usize)] = &[
    ("wide", 34, 9_011_024),
    ("deep", 35, 17_172_554),
    ("text", 39, 2_339_516),
    ("namespaces", 67, 6_365_642),
];

const DERIVED_WRITE_CEILING: (usize, usize) = (14, 65_536);

/// Stop the local run at the first allocation ceiling that a measurement exceeds.
fn enforce_ceiling(scenario: &str, contender: &str, shape: &str, stats: Stats) {
    if contender != "exemel" {
        return;
    }
    let Some((i, &(_, _, max_allocations, max_peak))) = CEILINGS
        .iter()
        .enumerate()
        .find(|(_, (s, sh, _, _))| *s == scenario && *sh == shape)
    else {
        return;
    };
    CEILINGS_HIT[i].store(true, Ordering::SeqCst);
    if MEASURE_ONLY.load(Ordering::SeqCst) {
        return;
    }
    assert!(
        stats.allocations <= max_allocations && stats.peak <= max_peak,
        "{scenario}/{shape} exceeded its allocation ceiling: \
         {} allocations / {} B peak, ceiling {max_allocations} / {max_peak} B. \
         Something on this path started allocating, or started allocating more. Where the \
         ceiling is zero it is a design property — the layer borrows out of the caller's buffer \
         — and any allocation at all means something began owning its data. If the new behaviour \
         is intended, rerun core_memory and update the entry in CEILINGS.",
        stats.allocations,
        stats.peak
    );
}

fn enforce_mutable_build_ceiling(shape: &str, stats: Stats) {
    let &(_, max_allocations, max_peak) = MUTABLE_BUILD_CEILINGS
        .iter()
        .find(|(candidate, _, _)| *candidate == shape)
        .expect("every construction shape has a mutable ceiling");
    if MEASURE_ONLY.load(Ordering::SeqCst) {
        return;
    }
    assert!(
        stats.allocations <= max_allocations && stats.peak <= max_peak,
        "build_tree/exemel-mutable/{shape} regressed: {} allocations / {} B peak, ceiling \
         {max_allocations} / {max_peak} B",
        stats.allocations,
        stats.peak
    );
}

/// Print one JSON line describing a measured scenario.
///
/// A line rather than one JSON document, so a partial run is still parseable and a crashed
/// scenario loses only its own row.
fn emit(scenario: &str, contender: &str, shape: &str, stats: Stats) {
    println!(
        r#"{{"scenario":"{scenario}","contender":"{contender}","shape":"{shape}","peak":{},"live":{},"total":{},"allocations":{}}}"#,
        stats.peak, stats.live, stats.total, stats.allocations
    );
    // After the row is printed, so a failing figure is in the log next to the assertion.
    enforce_ceiling(scenario, contender, shape, stats);
}

/// Measure every supporting contender on `id` across every corpus shape.
fn per_shape(id: &'static str, run: fn(Contender, &str) -> u64) {
    // Cross-check: every contender on the same scenario and shape must return the same figure.
    // That is the strongest available guard against a comparison row that silently compares
    // different amounts of work.
    let mut counts: BTreeMap<(&'static str, Shape), u64> = BTreeMap::new();
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        for who in measured(id) {
            // The corpus is built before `measure`, so its own allocation is not attributed to the
            // scenario. Only the work under test is counted.
            // A zero result is legitimate for some pairings — the `text` shape carries no
            // attributes, so `stream_attributes` correctly accumulates nothing — but every
            // contender must agree, which is what makes the row comparable.
            let (out, stats) = measure(|| run(who, black_box(&doc)));
            let expected = *counts.entry((id, shape)).or_insert(out);
            assert_eq!(
                out,
                expected,
                "{id}/{}/{} disagrees: {out} vs {expected}; the contenders are not doing \
                 equivalent work",
                who.name(),
                shape.name()
            );
            emit(id, who.name(), shape.name(), stats);
        }
    }
}

fn output_checksum(output: &str) -> u64 {
    output.bytes().fold(0_u64, |hash, byte| {
        hash.wrapping_mul(16_777_619).wrapping_add(u64::from(byte))
    })
}

fn wide_all_inputs(width: usize) -> (String, String) {
    let mut schema_text = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="rows"><xs:complexType><xs:sequence><xs:element name="row" maxOccurs="unbounded"><xs:complexType><xs:all>"#,
    );
    for index in 0..width {
        write!(
            schema_text,
            r#"<xs:element name="f{index}" type="xs:string"/>"#
        )
        .unwrap();
    }
    schema_text.push_str(
        "</xs:all></xs:complexType></xs:element></xs:sequence></xs:complexType></xs:element></xs:schema>",
    );
    let mut instance = String::from("<rows>");
    for _ in 0..16 {
        instance.push_str("<row>");
        for index in (0..width).rev() {
            write!(instance, "<f{index}>v</f{index}>").unwrap();
        }
        instance.push_str("</row>");
    }
    instance.push_str("</rows>");
    (schema_text, instance)
}

fn main() {
    // `cargo test --all-targets` executes harnessless benches in the debug test profile, whose
    // larger debug-only handles make optimized-profile memory ceilings inapplicable.
    if cfg!(debug_assertions) {
        return;
    }

    let mut measure_only = false;
    for argument in env::args() {
        if argument == "--test" {
            return;
        }
        measure_only |= argument == "--measure";
    }
    MEASURE_ONLY.store(measure_only, Ordering::SeqCst);

    if env::args().any(|argument| argument == "--b1-b4") {
        measure_b1_b4();
        return;
    }
    if env::args().any(|argument| argument == "--stream-write") {
        measure_stream_write();
        return;
    }
    if env::args().any(|argument| argument == "--retained") {
        retained::run();
        return;
    }
    if env::args().any(|argument| argument == "--xinclude-load") {
        measure_xinclude_loading();
        return;
    }
    if env::args().any(|argument| argument == "--dom-construction") {
        measure_dom_construction();
        measure_dom_copies();
        return;
    }

    per_shape("stream_count", work::stream_count);
    per_shape("stream_attributes", work::stream_attributes);
    per_shape("stream_namespaces", work::stream_namespaces);
    measure_dom_construction();
    measure_xinclude_loading();
    measure_remaining_scenarios();
}

fn measure_dom_construction() {
    // The focused selector does not run the streaming rows that normally initialize entropy.
    black_box(work::build_tree_read_only("<warmup/>"));
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        let (expected, stats) = measure(|| work::build_tree_read_only(black_box(&doc)));
        emit("build_tree", "exemel", shape.name(), stats);
        let (actual, stats) = measure(|| work::build_tree_mutable(black_box(&doc)));
        assert_eq!(
            actual,
            expected,
            "build_tree/exemel-mutable/{} disagrees with the read-only projection",
            shape.name()
        );
        enforce_mutable_build_ceiling(shape.name(), stats);
        emit("build_tree", "exemel-mutable", shape.name(), stats);
        let (actual, stats) = measure(|| work::build_tree_roxmltree(black_box(&doc)));
        assert_eq!(
            actual,
            expected,
            "build_tree/roxmltree/{} disagrees with the Exemel projection",
            shape.name()
        );
        emit("build_tree", "roxmltree", shape.name(), stats);
        let (actual, stats) = measure(|| work::build_tree_xmltree(black_box(&doc)));
        assert_eq!(actual, expected, "xmltree DOM projection differs");
        emit("build_tree", "xmltree", shape.name(), stats);
    }
}

/// Heap use of DOM loads that expand `xi:include`, for both stores and both entry points.
///
/// The loaded document is still live when each measurement ends, so `live` is the tree's footprint.
fn measure_xinclude_loading() {
    fn load<D>(
        build: fn(&IncludeLoad) -> D,
        count: fn(&D) -> u64,
        input: &IncludeLoad,
    ) -> (u64, Stats) {
        let (document, stats) = measure(|| build(black_box(input)));
        (count(&document), stats)
    }
    type Loader = (&'static str, fn(&IncludeLoad) -> (u64, Stats));
    let loaders: [Loader; 4] = [
        ("exemel-bytes", |input| {
            load(xinclude_load::bytes_mutable, work::navigate_exemel, input)
        }),
        ("exemel-bytes-read-only", |input| {
            load(
                xinclude_load::bytes_read_only,
                work::navigate_read_only,
                input,
            )
        }),
        ("exemel-reader", |input| {
            load(xinclude_load::reader_mutable, work::navigate_exemel, input)
        }),
        ("exemel-reader-read-only", |input| {
            load(
                xinclude_load::reader_read_only,
                work::navigate_read_only,
                input,
            )
        }),
    ];
    let wide = corpus::default_document(Shape::Wide);
    let mut cases = Vec::new();
    for shape in [Shape::Wide, Shape::Deep, Shape::Namespaces] {
        for (state, xinclude) in [("off", false), ("on", true)] {
            cases.push((
                format!("{}-{state}", shape.name()),
                IncludeLoad::plain(corpus::default_document(shape), xinclude),
            ));
        }
    }
    cases.push((
        String::from("wide-include"),
        IncludeLoad::include_near_start(&wide),
    ));
    for depth in [1, 2, 4] {
        cases.push((
            format!("nested{depth}"),
            IncludeLoad::nested(depth, wide.clone()),
        ));
    }
    cases.push((String::from("chain4"), IncludeLoad::chain(4, wide)));
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for (case, input) in &cases {
        for (contender, loader) in loaders {
            let (count, stats) = loader(input);
            let expected = *counts.entry(case.clone()).or_insert(count);
            assert_eq!(
                count, expected,
                "xinclude_load/{contender}/{case} disagrees with the other loaders"
            );
            emit("xinclude_load", contender, case, stats);
        }
    }
    for shape in ["wide", "deep", "namespaces"] {
        assert_eq!(
            counts[&format!("{shape}-on")],
            counts[&format!("{shape}-off")],
            "enabling XInclude changed a document without inclusions"
        );
    }
    let plain = counts["wide-off"];
    assert!(
        counts["wide-include"] > plain,
        "the inclusion was not expanded"
    );
    assert!(
        plain < counts["nested1"]
            && counts["nested1"] < counts["nested2"]
            && counts["nested2"] < counts["nested4"],
        "the nested inclusions were not expanded"
    );
}

// The largest fixture variants match the per-crate Callgrind ladders.
fn measure_b1_b4() {
    let mut stylesheet = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/>"#,
    );
    for index in 0..512 {
        write!(
            stylesheet,
            r#"<xsl:variable name="g{index}" select="'value'"/>"#
        )
        .unwrap();
    }
    stylesheet.push_str(r#"<xsl:template match="/">ok</xsl:template></xsl:stylesheet>"#);
    let sheet = Document::parse(StringEventReader::from_str(&stylesheet))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
    let source =
        Document::parse(StringEventReader::from_str("<root><item>0</item></root>")).unwrap();
    let (output, stats) = measure(|| {
        sheet
            .collect_transform(black_box(&source))
            .unwrap()
            .into_output()
    });
    assert_eq!(output, "ok");
    emit("b1_global_width", "exemel", "g512", stats);
    let sources: Vec<_> = (0..8)
        .map(|_| {
            Document::parse(StringEventReader::from_str("<root><item>0</item></root>")).unwrap()
        })
        .collect();
    let (checksum, stats) = measure(|| {
        sources.into_iter().fold(0_u64, |sum, doc| {
            let output = sheet
                .collect_transform(black_box(&doc))
                .unwrap()
                .into_output();
            assert_eq!(output, "ok");
            sum.wrapping_add(black_box(output_checksum(&output)))
        })
    });
    assert_eq!(checksum, output_checksum("ok").wrapping_mul(8));
    emit("b1_global_width", "exemel", "g512-many8", stats);

    let mut xml = String::from("<root>");
    for index in 0..2_000 {
        write!(xml, "<item>{index}</item>").unwrap();
    }
    xml.push_str("</root>");
    for (shape, level, count, size) in [
        ("single2000", "", "item", 2_000),
        ("any2000", r#" level="any""#, "item", 2_000),
        ("dynamic-single200", "", "item[@selected='yes']", 200),
        (
            "dynamic-any200",
            r#" level="any""#,
            "item[@selected='yes']",
            200,
        ),
    ] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="/root/item"><xsl:number{level} count="{count}"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        let sheet = Document::parse(StringEventReader::from_str(&sheet))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap();
        let source = if size == 2_000 {
            Document::parse(StringEventReader::from_str(&xml)).unwrap()
        } else {
            let mut small = String::from("<root>");
            for index in 0..size {
                write!(small, "<item>{index}</item>").unwrap();
            }
            small.push_str("</root>");
            Document::parse(StringEventReader::from_str(&small)).unwrap()
        };
        let (output, stats) = measure(|| {
            sheet
                .collect_transform(black_box(&source))
                .unwrap()
                .into_output()
        });
        assert_eq!(output.matches(',').count(), size, "{shape} skipped items");
        if count == "item" {
            assert!(output.starts_with("1,2,3,"));
            assert!(output.ends_with(&format!("{size},")));
        }
        black_box(output_checksum(&output));
        emit("b2_explicit_number", "exemel", shape, stats);
    }

    let (schema_text, instance) = wide_all_inputs(256);
    let schema = Document::parse(StringEventReader::from_str(&schema_text))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .map(|step| match step {
            CompilationStep::Complete(schema) => schema,
            CompilationStep::Document(_) => {
                panic!("benchmark schema has no references")
            }
        })
        .unwrap();
    let (valid, stats) = measure(|| {
        schema
            .validate(
                &Document::parse(StringEventReader::from_str(black_box(&instance)))
                    .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok()
    });
    assert!(valid, "wide xs:all instance must validate");
    emit("b3_wide_all", "exemel", "validate256", stats);

    for (shape, substitution) in [("wildcard", false), ("substitution", true)] {
        let (mut schema_text, mut instance) = wide_all_inputs(8);
        if substitution {
            schema_text = schema_text.replacen(
                    r#"<xs:element name="rows">"#,
                    r#"<xs:element name="head" type="xs:string" abstract="true"/><xs:element name="member" type="xs:string" substitutionGroup="head"/><xs:element name="rows">"#,
                    1,
                );
            schema_text = schema_text.replacen(
                r#"<xs:element name="f0" type="xs:string"/>"#,
                r#"<xs:element ref="head"/>"#,
                1,
            );
            instance = instance.replace("<f0>v</f0>", "<member>v</member>");
        } else {
            schema_text = schema_text.replacen(
                    "</xs:all>",
                    r###"<xs:any namespace="##any" notQName="f0" processContents="skip" minOccurs="0"/></xs:all>"###,
                    1,
                );
            instance = instance.replace("<f0>v</f0>", "<f0>v</f0><extra/>");
        }
        let schema = Document::parse(StringEventReader::from_str(&schema_text))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(|step| match step {
                CompilationStep::Complete(schema) => schema,
                CompilationStep::Document(_) => {
                    panic!("benchmark schema has no references")
                }
            })
            .unwrap();
        let (valid, stats) = measure(|| {
            schema
                .validate(
                    &Document::parse(StringEventReader::from_str(black_box(&instance)))
                        .expect("instance XML must parse"),
                )
                .expect("assessment completed")
                .into_result()
                .is_ok()
        });
        assert!(valid, "{shape} xs:all control must validate");
        emit("b3_wide_all", "exemel", shape, stats);
    }

    for (shape, n, depth, mutated, repeat) in [
        ("shallow10000-first", 10_000, 1, true, false),
        ("shallow10000-repeat100", 10_000, 1, true, true),
        ("deep10000-first", 10_000, 32, true, false),
        ("deep10000-repeat100", 10_000, 32, true, true),
        ("immutable1000-first", 1_000, 1, false, false),
        ("immutable1000-repeat100", 1_000, 1, false, true),
    ] {
        let mut xml = String::from("<root>");
        for _ in 0..depth {
            xml.push_str("<branch>");
        }
        for index in 0..n {
            xml.push_str(if index % 2 == 0 {
                "<item/>"
            } else {
                "<other/>"
            });
        }
        for _ in 0..depth {
            xml.push_str("</branch>");
        }
        xml.push_str("</root>");
        let mut doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let mut parent = doc.document_element().unwrap();
        for _ in 0..depth {
            parent = parent.as_node().child_elements().next().unwrap();
        }
        if mutated {
            let first = parent
                .as_node()
                .child_elements()
                .map(|element| element.as_node().handle())
                .next()
                .unwrap();
            let last = parent
                .as_node()
                .child_elements()
                .map(|element| element.as_node().handle())
                .last()
                .unwrap();
            doc.edit(first).unwrap().insert_before(last).unwrap();
        }
        // Two linear scans of interleaved siblings force the union to sort into document
        // order without a quadratic reverse-axis walk on every repetition.
        let xpath = XPath::compile("//item | //other").unwrap();
        let check = doc.clone_deep().unwrap();
        let mut parent = check.document_element().unwrap();
        for _ in 0..depth {
            parent = parent.as_node().child_elements().next().unwrap();
        }
        let expected: Vec<_> = parent
            .as_node()
            .child_elements()
            .map(|element| element.as_node().handle())
            .collect();
        assert_eq!(
            xpath.select_nodes(check.root().as_node()).unwrap(),
            expected
        );
        if repeat {
            assert_eq!(xpath.select_nodes(doc.root().as_node()).unwrap().len(), n);
        }
        let (counts, stats) = measure(|| {
            let mut counts = 0;
            for _ in 0..if repeat { 100 } else { 1 } {
                counts += xpath
                    .select_nodes(black_box(&doc).root().as_node())
                    .unwrap()
                    .len();
            }
            counts
        });
        assert_eq!(counts, n * if repeat { 100 } else { 1 });
        emit("b4_reordered_union", "exemel", shape, stats);
    }
}

fn measure_stream_write() {
    let contacts = work::contacts_case(work::CONTACT_COUNT);
    for who in measured("stream_write") {
        let (output, stats) = measure(|| black_box(work::stream_write(who, black_box(&contacts))));
        work::assert_contacts_output(&contacts, &output);
        emit("stream_write", who.name(), "contacts500", stats);
    }
    let (output, stats) = measure(|| black_box(work::write_exemel_derived(black_box(&contacts))));
    work::assert_contacts_output(&contacts, &output);
    emit("stream_write", "exemel-derived", "contacts500", stats);
    if !MEASURE_ONLY.load(Ordering::SeqCst) {
        let (max_allocations, max_peak) = DERIVED_WRITE_CEILING;
        assert!(
            stats.allocations <= max_allocations && stats.peak <= max_peak,
            "stream_write/exemel-derived/contacts500 regressed: {} allocations / {} B peak, \
             ceiling {max_allocations} / {max_peak} B",
            stats.allocations,
            stats.peak
        );
    }
    for (name, write) in [
        (
            "exemel-indented",
            work::write_exemel_indented as fn(&[work::Contact]) -> Vec<u8>,
        ),
        (
            "exemel-scoped",
            work::write_exemel_scoped as fn(&[work::Contact]) -> Vec<u8>,
        ),
    ] {
        let (output, stats) = measure(|| black_box(write(black_box(&contacts))));
        work::assert_contacts_output(&contacts, &output);
        emit("stream_write", name, "contacts500", stats);
    }
}

fn measure_remaining_scenarios() {
    measure_stream_write();
    for shape in Shape::ALL {
        let doc = corpus::default_document(shape);
        let tree = Document::parse(StringEventReader::from_str(&doc)).unwrap();
        let (_, stats) = measure(|| work::navigate_exemel(black_box(&tree)));
        emit("navigate_tree", "exemel", shape.name(), stats);
        let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&doc)).unwrap();
        let (_, stats) = measure(|| work::navigate_read_only(black_box(&read_only)));
        emit("navigate_tree", "exemel-read-only", shape.name(), stats);
        assert_eq!(
            (stats.allocations, stats.peak),
            (0, 0),
            "navigate_tree/exemel-read-only/{} must remain allocation-free",
            shape.name()
        );
        let (_, stats) = measure(|| work::serialize_exemel(black_box(&tree)));
        emit("serialize_tree", "exemel", shape.name(), stats);

        let ro = roxmltree::Document::parse(&doc).unwrap();
        let (_, stats) = measure(|| work::navigate_roxmltree(black_box(&ro)));
        emit("navigate_tree", "roxmltree", shape.name(), stats);
        let xmltree = support::xmltree::parse(&doc).unwrap();
        let (actual, stats) = measure(|| support::xmltree::navigate(black_box(&xmltree)));
        assert_eq!(actual, work::navigate_roxmltree(&ro));
        emit("navigate_tree", "xmltree", shape.name(), stats);
    }

    let records = corpus::records(corpus::RECORD_COUNT);
    measure_capability_scenarios(&records);
    measure_central_acceptance_scenarios();

    let missing_inventory: Vec<_> = CENTRAL_ALLOCATION_SCENARIOS
        .iter()
        .filter(|expected| {
            !CEILINGS.iter().any(|(scenario, shape, _, _)| {
                *scenario == expected.scenario && *shape == expected.shape
            })
        })
        .map(|expected| (expected.scenario, expected.shape))
        .collect();
    assert!(
        missing_inventory.is_empty(),
        "central allocation scenarios missing CEILINGS rows: {missing_inventory:?}"
    );

    let unreached: Vec<String> = CEILINGS
        .iter()
        .zip(&CEILINGS_HIT)
        .filter(|(_, hit)| !hit.load(Ordering::SeqCst))
        .map(|((scenario, shape, _, _), _)| format!("{scenario}/{shape}"))
        .collect();
    assert!(
        unreached.is_empty(),
        "these CEILINGS entries matched no measured row: {unreached:?}. A ceiling that never \
         matches gates nothing, so either the scenario or shape was renamed and the entry needs \
         updating, or the scenario was removed and the entry should go with it."
    );
}

/// Exemel capability scenarios, measured after the cross-crate cases.
fn measure_capability_scenarios(records: &str) {
    // Keep phase labels aligned with the corresponding workloads in `core/comparisons.rs`.
    let tree = Document::parse(StringEventReader::from_str(records)).unwrap();
    let compiled_xpath = work::compile_xpath_exemel();
    let (_, stats) =
        measure(|| work::xpath_exemel_precompiled(black_box(&compiled_xpath), black_box(&tree)));
    emit("xpath_query", "exemel", "select", stats);

    let compiled_reverse = work::compile_xpath_reverse_exemel();
    let (hits, stats) =
        measure(|| work::xpath_exemel_precompiled(black_box(&compiled_reverse), black_box(&tree)));
    // A reverse-axis query that selected nothing would measure nothing, and would do it silently.
    assert!(hits > 0, "the reverse-axis query must select something");
    emit("xpath_query", "exemel", "select_reverse", stats);

    let (schema, instance) = work::schema_corpus();
    let compiled_schema = Document::parse(StringEventReader::from_str(&schema))
        .map_err(xsd::CompilationError::from)
        .and_then(Schema::compile)
        .map(|step| match step {
            CompilationStep::Complete(schema) => schema,
            CompilationStep::Document(_) => {
                panic!("benchmark schema has no references")
            }
        })
        .unwrap();
    let (ok, stats) = measure(|| {
        work::validate_exemel_precompiled(black_box(&compiled_schema), black_box(&instance))
    });
    assert!(ok, "the validate_schema corpus must be valid");
    emit("validate_schema", "exemel", "validate", stats);

    let (_, stats) = measure(|| work::compile_schema_exemel(black_box(&schema)));
    emit("validate_schema", "exemel", "compile", stats);

    let (ok, stats) = measure(|| work::validate_exemel(black_box(&schema), black_box(&instance)));
    assert!(ok, "the validate_schema corpus must be valid");
    emit("validate_schema", "exemel", "compile+validate", stats);

    for (shape, records, declarations) in [
        ("records500", 500, 16),
        ("records5000", 5_000, 16),
        ("decls256", 500, 256),
    ] {
        let document = work::dtd_corpus(records, declarations);
        let (valid, stats) = measure(|| work::validate_dtd_exemel(black_box(&document)));
        assert!(valid, "validate_dtd/{shape} must validate successfully");
        emit("validate_dtd", "exemel", shape, stats);
    }

    // Two deliberately adversarial schema shapes the `records` corpus does not reach: bounded
    // integer types, whose range check the pure byte scan of `xs:nonNegativeInteger` skips, and an
    // XSD 1.1 assertion on a repeated element, which is where a per-occurrence XPath compile would
    // show up. Reported next to instructions from the XSD suite.
    let (schema, instance) = work::int_schema_corpus();
    let (ok, stats) = measure(|| work::validate_exemel(black_box(&schema), black_box(&instance)));
    assert!(ok, "the bounded-integer corpus must be valid");
    emit("validate_schema", "exemel", "ints", stats);

    let (schema, instance) = work::assert_schema_corpus();
    let (ok, stats) = measure(|| work::validate_exemel(black_box(&schema), black_box(&instance)));
    assert!(ok, "the xs:assert corpus must be valid");
    emit("validate_schema", "exemel", "asserts", stats);

    // Canonicalization on two shapes: the shared `records` corpus, and a deep namespace-bearing
    // one. The deep shape is where an ancestor re-walk in the exclusive namespace computation
    // shows up as allocations, and comparing the two modes on it separates that cost from the
    // cost of serializing a deep tree at all.
    let c14n_flat = Document::parse(StringEventReader::from_str(&(work::c14n_corpus()))).unwrap();
    let (n, stats) = measure(|| work::canonicalize_exemel(black_box(&c14n_flat)));
    assert!(n > 0, "the canonicalize corpus must produce output");
    emit("canonicalize", "exemel", "records", stats);

    let c14n_deep =
        Document::parse(StringEventReader::from_str(&(work::c14n_deep_ns_corpus()))).unwrap();
    let (n, stats) = measure(|| work::canonicalize_exemel(black_box(&c14n_deep)));
    assert!(n > 0, "the deep canonicalize corpus must produce output");
    emit("canonicalize", "exemel", "deep", stats);

    let (n, stats) = measure(|| work::canonicalize_exclusive_exemel(black_box(&c14n_deep)));
    assert!(n > 0, "the deep exclusive corpus must produce output");
    emit("canonicalize", "exemel", "deep-exclusive", stats);

    let (subset_doc, subset_set) = work::c14n_subset_corpus();
    let (n, stats) = measure(|| {
        work::canonicalize_subset_exemel(black_box(&subset_doc), black_box(&subset_set))
    });
    assert!(n > 0, "the subset canonicalize corpus must produce output");
    emit("canonicalize", "exemel", "subset", stats);

    let (deep_subset_doc, deep_subset_set) = work::c14n_deep_subset_corpus();
    let (n, stats) = measure(|| {
        work::canonicalize_subset_exemel(black_box(&deep_subset_doc), black_box(&deep_subset_set))
    });
    assert!(
        n > 0,
        "the deep subset canonicalize corpus must produce output"
    );
    emit("canonicalize", "exemel", "subset-deep", stats);

    // Signing and verification are measured apart because they have different frequencies and
    // different inputs: a document is signed once and verified by everyone who receives it.
    let sign_src = Document::parse(StringEventReader::from_str(&(work::sign_corpus()))).unwrap();
    let input = work::sign_inputs(&sign_src);
    let (n, stats) = measure(|| work::sign_exemel(black_box(input)));
    assert!(n > 0, "the sign_verify corpus must produce a signature");
    emit("sign_verify", "exemel", "sign", stats);

    let signed = work::signed_corpus();
    let (ok, stats) = measure(|| work::verify_exemel(black_box(&signed)));
    assert!(ok, "the sign_verify corpus must verify");
    emit("sign_verify", "exemel", "verify", stats);

    let (sheet, input) = work::xslt_corpus();
    let compiled_sheet = Document::parse(StringEventReader::from_str(&sheet))
        .map_err(xslt::CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
    let (n, stats) = measure(|| {
        work::transform_exemel_precompiled(black_box(&compiled_sheet), black_box(&input))
    });
    assert!(n > 0, "the transform_xslt corpus must produce output");
    emit("transform_xslt", "exemel", "transform", stats);

    let (_, stats) = measure(|| work::compile_stylesheet_exemel(black_box(&sheet)));
    emit("transform_xslt", "exemel", "compile", stats);

    let (n, stats) = measure(|| work::transform_exemel(black_box(&sheet), black_box(&input)));
    assert!(n > 0, "the transform_xslt corpus must produce output");
    emit("transform_xslt", "exemel", "compile+transform", stats);
}

/// Measure the allocation-only acceptance scenarios that are intentionally outside the published
/// cross-crate customer table.
fn measure_dom_copies() {
    let source = work::namespaced_width_document(512);
    let (nodes, stats) = measure(|| work::from_nav_namespaces(black_box(&source)));
    assert_eq!(nodes, 1_025, "wide from_document node count");
    emit("append_namespaced", "exemel", "from-nav-wide512", stats);

    let source = work::namespaced_depth_document(64);
    let (nodes, stats) = measure(|| work::from_nav_namespaces(black_box(&source)));
    assert_eq!(nodes, 66, "deep from_document node count");
    emit("append_namespaced", "exemel", "from-nav-depth64", stats);
}

fn measure_central_acceptance_scenarios() {
    let (doc, parent) = work::append_namespaced_destination();
    let (nodes, stats) =
        measure(|| work::append_sink_namespaces_width(black_box(doc), black_box(parent), 512));
    assert_eq!(nodes, 1_024, "wide AppendSink node count");
    emit("append_namespaced", "exemel", "sink-wide512", stats);

    let (doc, parent) = work::append_namespaced_destination();
    let (nodes, stats) =
        measure(|| work::append_sink_namespaces_depth(black_box(doc), black_box(parent), 64));
    assert_eq!(nodes, 65, "deep AppendSink node count");
    emit("append_namespaced", "exemel", "sink-depth64", stats);

    measure_dom_copies();

    let (doc, parent) = work::append_namespaced_destination();
    let input = work::namespaced_width_fragment(512);
    let (nodes, stats) = measure(|| {
        work::append_parsed_namespaces(black_box(doc), black_box(parent), black_box(&input))
    });
    assert_eq!(nodes, 1_025, "wide append_parsed node count");
    emit(
        "append_namespaced",
        "exemel",
        "append-parsed-wide512",
        stats,
    );

    let (doc, parent) = work::append_namespaced_destination();
    let input = work::namespaced_depth_fragment(64);
    let (nodes, stats) = measure(|| {
        work::append_parsed_namespaces(black_box(doc), black_box(parent), black_box(&input))
    });
    assert_eq!(nodes, 66, "deep append_parsed node count");
    emit(
        "append_namespaced",
        "exemel",
        "append-parsed-depth64",
        stats,
    );

    let doc = work::xpath_string_document();
    for (shape, expression) in [
        ("starts-with", "starts-with(/root/@value, '開始日😀é')"),
        ("contains", "contains(/root/@value, 'é分割語🦀')"),
        ("ends-with", "ends-with(/root/@value, '語🦀ß終了')"),
    ] {
        let xpath = work::compile_xpath_string(expression);
        let (matched, stats) =
            measure(|| work::xpath_string_boolean(black_box(&xpath), black_box(&doc)));
        assert!(matched, "{shape} fixture must match");
        emit("xpath_strings", "exemel", shape, stats);
    }
    for (shape, expression) in [
        ("substring-before", "substring-before(/root/@value, '分割')"),
        ("substring-after", "substring-after(/root/@value, '分割')"),
        ("substring-2", "substring(/root/@value, 4097)"),
        ("substring-3", "substring(/root/@value, 3073, 6144)"),
    ] {
        let xpath = work::compile_xpath_string(expression);
        let (length, stats) =
            measure(|| work::xpath_string_length(black_box(&xpath), black_box(&doc)));
        assert!(length > 0, "{shape} fixture must return text");
        emit("xpath_strings", "exemel", shape, stats);
    }

    let (sheet, source) = work::generate_id_inputs(20_000);
    let (checksum, stats) =
        measure(|| work::generate_id_exemel(black_box(&sheet), black_box(&source)));
    assert_ne!(checksum, 0, "generate-id output must be consumed");
    emit("xslt_generate_id", "exemel", "records20000", stats);

    let (sheet, source) = work::external_document_inputs(200);
    let (output, stats) =
        measure(|| work::external_document_exemel(black_box(&sheet), black_box(&source)));
    assert_eq!(
        work::external_document_match_count(&output),
        Some(200),
        "every source record must produce exactly one successful external lookup"
    );
    emit("xslt_document", "exemel", "external200", stats);

    let (sheet, source) = work::self_document_inputs();
    let (checksum, stats) =
        measure(|| work::self_document_exemel(black_box(&sheet), black_box(&source)));
    assert_ne!(checksum, 0, "self document() output must be consumed");
    emit("xslt_document", "exemel", "self-dynamic", stats);

    let (sheet, source, expected) = work::whitespace_depth_inputs(64);
    let (count, stats) =
        measure(|| work::whitespace_strip_exemel(black_box(&sheet), black_box(&source)));
    assert_eq!(count, expected, "whitespace fixture changed semantics");
    emit("xslt_whitespace", "exemel", "depth64", stats);

    let (schema, source) = work::schematron_fragment_count_inputs(100);
    let (valid, stats) =
        measure(|| work::schematron_validate_document(black_box(&schema), black_box(source)));
    assert!(valid, "fragment-count Schematron fixture must validate");
    emit("schematron_workspace", "exemel", "fragments100", stats);

    let (schema, source) = work::schematron_namespace_inputs(100);
    let (valid, stats) =
        measure(|| work::schematron_validate_document(black_box(&schema), black_box(source)));
    assert!(valid, "namespace-count Schematron fixture must validate");
    emit("schematron_workspace", "exemel", "namespaces100", stats);

    let (schema, source) = work::schematron_document_reference_inputs();
    let (valid, stats) = measure(|| {
        work::schematron_validate_document_reference(black_box(&schema), black_box(&source))
    });
    assert!(valid, "document() Schematron fixture must validate");
    emit("schematron_workspace", "exemel", "document-resolver", stats);

    let document = work::dsig_unrelated_document(10_000);
    let (valid, stats) = measure(|| work::dsig_verify_document(black_box(&document)));
    assert!(valid, "unrelated-content signature must verify");
    emit("dsig_workspace", "exemel", "unrelated10000", stats);

    let (document, verification, manifest) = work::dsig_manifest_inputs(500);
    let (references, stats) = measure(|| {
        work::dsig_verify_manifest(
            black_box(&document),
            black_box(&verification),
            black_box(manifest),
        )
    });
    assert_eq!(
        references, 500,
        "the manifest gate must verify all 500 references"
    );
    emit("dsig_workspace", "exemel", "manifest500", stats);

    for (shape, variety) in [
        ("atomic1000", work::EnumerationVariety::Atomic),
        ("list1000", work::EnumerationVariety::List),
        ("union1000", work::EnumerationVariety::Union),
    ] {
        let (schema, instance) = work::xsd_enumeration_inputs(variety, 1_000);
        let (valid, stats) =
            measure(|| work::xsd_validate_precompiled(black_box(&schema), black_box(&instance)));
        assert!(valid, "{shape} enumeration fixture must validate");
        emit("xsd_enumeration", "exemel", shape, stats);
    }

    for (shape, nested) in [("flat1000", false), ("nested1000", true)] {
        let (schema, instance) = work::xsd_open_content_inputs(nested, 1_000);
        let (valid, stats) =
            measure(|| work::xsd_validate_precompiled(black_box(&schema), black_box(&instance)));
        assert!(valid, "{shape} open-content fixture must validate");
        emit("xsd_open_content", "exemel", shape, stats);
    }

    let (schema, instance) = work::xsd_nested_union_inputs(22);
    let (rejected, stats) =
        measure(|| work::xsd_reject_precompiled(black_box(&schema), black_box(&instance)));
    assert!(rejected, "nested-union fixture must reject its value");
    emit("xsd_union_memo", "exemel", "depth22", stats);

    let (schema, instance) = work::xsd_simple_assertion_inputs(3_000, 3);
    let control_errors = work::xsd_simple_assertion_control_errors(&schema);
    assert_eq!(
        control_errors.len(),
        1,
        "the invalid control must fail only its simple-type assertion"
    );
    assert!(
        control_errors[0].contains("xs:assertion test evaluated to false"),
        "the invalid control failed for the wrong reason: {}",
        control_errors[0]
    );
    drop(control_errors);
    let (valid, stats) =
        measure(|| work::xsd_validate_precompiled(black_box(&schema), black_box(&instance)));
    assert!(valid, "simple-assertion fixture must validate");
    emit("xsd_simple_assertions", "exemel", "several3000", stats);

    for (shape, defaults, expected) in [("low1", 1, 100), ("high64", 64, 6_400)] {
        let input = work::reader_default_count_document(defaults);
        let (attributes, stats) = measure(|| work::reader_apply_defaults(black_box(&input)));
        assert_eq!(attributes, expected, "{shape} default count changed");
        emit("reader_defaults", "exemel", shape, stats);
    }

    let input = work::reader_entity_state_document(32, 256);
    let (elements, stats) = measure(|| work::reader_parse_entity_state(black_box(&input)));
    assert_eq!(elements, 289, "reference-count fixture changed");
    emit("reader_entities", "exemel", "refs256", stats);

    let input = work::reader_entity_state_document(64, 64);
    let (elements, stats) = measure(|| work::reader_parse_entity_state(black_box(&input)));
    assert_eq!(elements, 129, "entity-depth fixture changed");
    emit("reader_entities", "exemel", "depth64", stats);
}

#[path = "../support/mod.rs"]
mod support;

#[path = "../support/alloc.rs"]
mod alloc;
