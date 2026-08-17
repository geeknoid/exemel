//! Exact allocation and peak-memory rows for every adversarial workload.

#![expect(
    clippy::print_stdout,
    reason = "this harness emits newline-delimited JSON"
)]

use std::env;
use std::hint::black_box;

use crate::alloc::{Stats, Tracking, measure};

#[path = "support/adversarial.rs"]
mod worst_cases;

#[global_allocator]
static ALLOC: Tracking = Tracking;

fn emit(crate_name: &str, scenario: &str, contender: &str, size: &str, stats: Stats) {
    println!(
        r#"{{"crate":"{crate_name}","scenario":"{scenario}","contender":"{contender}","size":"{size}","allocations":{},"total":{},"peak":{},"live":{}}}"#,
        stats.allocations, stats.total, stats.peak, stats.live
    );
}

fn row<T>(
    crate_name: &str,
    scenario: &str,
    contender: &str,
    size: &str,
    operation: impl FnOnce() -> T,
) {
    let (output, stats) = measure(operation);
    emit(crate_name, scenario, contender, size, stats);
    black_box(output);
}

fn core_rows() {
    for size in [16, 128, 1_024] {
        let bases = worst_cases::core_bases(size);
        row(
            "exemel-core",
            "all-relative-combine-bases",
            "exemel",
            &size.to_string(),
            || worst_cases::core_combine_bases(black_box(&bases)),
        );
    }
}

fn simd_rows() {
    let haystack = worst_cases::simd_full_miss();
    for (scenario, contender, run) in [
        (
            "find-byte-full-miss",
            "exemel",
            worst_cases::simd_find_byte as fn(&[u8]) -> Option<usize>,
        ),
        (
            "find-byte-full-miss",
            "scalar",
            worst_cases::scalar_find_byte,
        ),
        (
            "find-byte2-full-miss",
            "exemel",
            worst_cases::simd_find_byte2,
        ),
        (
            "find-byte2-full-miss",
            "scalar",
            worst_cases::scalar_find_byte2,
        ),
        (
            "find-byte3-full-miss",
            "exemel",
            worst_cases::simd_find_byte3,
        ),
        (
            "find-byte3-full-miss",
            "scalar",
            worst_cases::scalar_find_byte3,
        ),
        (
            "first-attr-escape-full-miss",
            "exemel",
            worst_cases::simd_first_attr_escape,
        ),
        (
            "first-attr-escape-full-miss",
            "scalar",
            worst_cases::scalar_first_attr_escape,
        ),
    ] {
        let (output, stats) = measure(|| run(black_box(&haystack)));
        assert_eq!(output, None);
        assert_eq!(
            (stats.allocations, stats.total, stats.peak, stats.live),
            (0, 0, 0, 0),
            "{scenario}/{contender} must remain allocation-free"
        );
        emit("exemel-simd", scenario, contender, "65536", stats);
    }
}

fn reader_rows() {
    for size in [16, 128, 512] {
        let case = worst_cases::dtd_case(size);
        let label = size.to_string();
        row(
            "exemel-reader",
            "dtd-default-validation",
            "exemel",
            &label,
            || worst_cases::dtd_exemel(black_box(&case)),
        );
        row(
            "exemel-reader",
            "dtd-default-validation",
            "oxixml-dtd",
            &label,
            || worst_cases::dtd_oxixml(black_box(&case)),
        );
    }
    for size in [16, 128, 512] {
        let case = worst_cases::namespace_case(size);
        let label = size.to_string();
        for (scenario, contender, run) in [
            (
                "oldest-prefix-namespace-stream",
                "exemel",
                worst_cases::reader_namespaces_exemel as fn(&worst_cases::NamespaceCase) -> u64,
            ),
            (
                "oldest-prefix-namespace-stream",
                "quick-xml",
                worst_cases::reader_namespaces_quick_xml,
            ),
            (
                "oldest-prefix-namespace-stream",
                "xml-rs",
                worst_cases::reader_namespaces_xml_rs,
            ),
            (
                "oldest-prefix-attribute-stream",
                "exemel",
                worst_cases::reader_attributes_exemel,
            ),
            (
                "oldest-prefix-attribute-stream",
                "quick-xml",
                worst_cases::reader_attributes_quick_xml,
            ),
            (
                "oldest-prefix-attribute-stream",
                "xml-rs",
                worst_cases::reader_attributes_xml_rs,
            ),
        ] {
            row("exemel-reader", scenario, contender, &label, || {
                run(black_box(&case))
            });
        }
    }
}

fn writer_rows() {
    for size in [16, 512] {
        let case = worst_cases::writer_case(size);
        let label = size.to_string();
        for (contender, run) in [
            (
                "exemel",
                worst_cases::writer_exemel as fn(&worst_cases::WriterCase) -> String,
            ),
            ("quick-xml", worst_cases::writer_quick_xml),
            ("xml-rs", worst_cases::writer_xml_rs),
        ] {
            row(
                "exemel-writer",
                "prevalidated-wide-bindings",
                contender,
                &label,
                || run(black_box(&case)),
            );
        }
    }
}

fn dom_rows() {
    for (shape, size) in [
        (worst_cases::DomShape::WideOwned, 128),
        (worst_cases::DomShape::WideOwned, 1_024),
        (worst_cases::DomShape::DeepOwned, 16),
        (worst_cases::DomShape::DeepOwned, 32),
        (worst_cases::DomShape::DeepOwned, 64),
    ] {
        let case = worst_cases::dom_case(shape, size);
        let label = format!("{}-{size}", shape.name());
        for (contender, run) in [
            (
                "exemel-mutable",
                worst_cases::dom_mutable as fn(&worst_cases::DomCase) -> u64,
            ),
            ("exemel-read-only", worst_cases::dom_read_only),
            ("roxmltree", worst_cases::dom_roxmltree),
        ] {
            row(
                "exemel-dom",
                "parse-walk-owned-shape",
                contender,
                &label,
                || run(black_box(&case)),
            );
        }
    }
}

fn derive_rows() {
    for size in [1, 8, 32, 64] {
        let case = worst_cases::derive_case(size);
        row(
            "exemel_derive",
            "generated-field-dispatch",
            "exemel",
            &size.to_string(),
            || worst_cases::derive_from_xml_element(black_box(&case)),
        );
    }
    for size in [8, 32, 64] {
        let expansion = worst_cases::derive_expansion_case(size);
        row(
            "exemel_derive_impl",
            "wide-namespaced-expansion",
            "exemel",
            &size.to_string(),
            || worst_cases::derive_expand(black_box(expansion)),
        );
    }
}

fn xpath_rows() {
    for size in [16, 64, 128] {
        let label = size.to_string();
        let exemel = worst_cases::xpath_exemel_case(size);
        row("exemel-xpath", "reverse-nodeset", "exemel", &label, || {
            worst_cases::xpath_exemel(black_box(&exemel))
        });
        let fastxml = worst_cases::xpath_fastxml_case(size);
        row("exemel-xpath", "reverse-nodeset", "fastxml", &label, || {
            worst_cases::xpath_fastxml(black_box(&fastxml))
        });
        let xrust = worst_cases::xpath_xrust_case(size);
        row("exemel-xpath", "reverse-nodeset", "xrust", &label, || {
            worst_cases::xpath_xrust(black_box(&xrust))
        });
        let sxd = worst_cases::xpath_sxd_case(size);
        row(
            "exemel-xpath",
            "reverse-nodeset",
            "sxd-xpath",
            &label,
            || worst_cases::xpath_sxd(black_box(&sxd)),
        );
    }
}

fn xslt_rows() {
    for size in [16, 32, 64] {
        let label = size.to_string();
        let exemel = worst_cases::xslt_exemel_case(size);
        row(
            "exemel-xslt",
            "nested-sibling-number",
            "exemel",
            &label,
            || worst_cases::xslt_exemel(black_box(&exemel)),
        );
        let xrust = worst_cases::xslt_xrust_case(size);
        row(
            "exemel-xslt",
            "nested-sibling-number",
            "xrust",
            &label,
            || worst_cases::xslt_xrust(black_box(&xrust)),
        );
    }
}

fn internal_rows() {
    for size in [8, 32, 128] {
        let case = worst_cases::schematron_case(size);
        row(
            "exemel-schematron",
            "rules-lets-owned-workspace",
            "exemel",
            &size.to_string(),
            || worst_cases::schematron_run(black_box(case)),
        );
    }
    for size in [16, 32, 64] {
        let case = worst_cases::c14n_case(size);
        row(
            "exemel-c14n",
            "deep-namespace-subset",
            "exemel",
            &size.to_string(),
            || worst_cases::c14n_run(black_box(&case)),
        );
    }
    for size in [8, 64, 256] {
        let case = worst_cases::manifest_case(size);
        row(
            "exemel-dsig",
            "manifest-references",
            "exemel",
            &size.to_string(),
            || worst_cases::manifest_run(black_box(&case)),
        );
    }
    for size in [4, 16, 64] {
        let case = worst_cases::signature_xpath_case(size);
        row(
            "exemel-dsig",
            "xpath-transform-references",
            "exemel",
            &size.to_string(),
            || worst_cases::signature_xpath_run(black_box(&case)),
        );
    }
}

fn xsd_and_facade_rows() {
    for size in [64, 512, 2_048] {
        let label = size.to_string();
        let exemel = worst_cases::xsd_exemel_case(size);
        row(
            "exemel-xsd",
            "precompiled-pattern-validation",
            "exemel",
            &label,
            || worst_cases::xsd_exemel(black_box(&exemel)),
        );
        let fastxml = worst_cases::xsd_fastxml_case(size);
        row(
            "exemel-xsd",
            "precompiled-pattern-validation",
            "fastxml",
            &label,
            || worst_cases::xsd_fastxml(black_box(&fastxml)),
        );
    }
    for size in [64, 256, 1_024] {
        let case = worst_cases::xsd_assertion_case(size);
        row(
            "exemel-xsd",
            "xsd11-assertions",
            "exemel",
            &size.to_string(),
            || worst_cases::xsd_assertions(black_box(&case)),
        );
    }
    for size in [16, 128] {
        let case = worst_cases::facade_case(size);
        row(
            "exemel",
            "full-transform-sign-verify-pipeline",
            "exemel",
            &size.to_string(),
            || worst_cases::facade_run(black_box(&case)),
        );
    }
}

fn main() {
    if cfg!(debug_assertions) || env::args().any(|argument| argument == "--test") {
        return;
    }

    if env::args().any(|argument| argument == "--xslt-only") {
        xslt_rows();
        return;
    }
    if env::args().any(|argument| argument == "--xsd-only") {
        xsd_and_facade_rows();
        return;
    }

    core_rows();
    simd_rows();
    if env::args().any(|argument| argument == "--smoke") {
        return;
    }
    reader_rows();
    writer_rows();
    dom_rows();
    derive_rows();
    xpath_rows();
    xslt_rows();
    internal_rows();
    xsd_and_facade_rows();
}

#[path = "../support/mod.rs"]
mod support;

#[path = "../support/alloc.rs"]
mod alloc;
