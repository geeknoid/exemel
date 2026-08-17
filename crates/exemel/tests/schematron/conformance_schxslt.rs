#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::doc_markdown,
    reason = "conformance test harness"
)]
//! SchXslt Schematron conformance testsuite runner.
//!
//! The suite (David Maus, MIT; <https://github.com/rkottmann/schxslt-testsuite>) is a set of
//! self-contained testcases exercising ISO Schematron 2016 features (rule context matching,
//! `let` ordering, abstract patterns/rules, `include`/`extends`, phases, and SVRL message
//! content). It is vendored, verbatim, under `crates/exemel_test_corpus/corpus/schxslt/` (see its `README.md`).
//!
//! Each `<testcase expectValid="…">` bundles the schema, the instance document(s), and — for
//! `features="svrl"` cases — `<expectation>`s that are `XPath` predicates over the SVRL result.
//! We compile the schema (resolving `<include>`s over the testcase's secondary documents),
//! validate the primary document, and check that
//!   * whether *any* assertion fired (a failed `assert` or triggered `report`) matches
//!     `expectValid` (the reference driver's `isValid()` means "empty SVRL"), and
//!   * every `<expectation>` holds against an SVRL document synthesised from the report.
//!
//! Divergences from the reference are pinned in `conformance_schxslt_expected_failures.txt`; the
//! test fails on a regression. Re-bless with `EXEMEL_SCHXSLT_BLESS=1`.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use exemel::dom::{NodeHandle, ReadOnlyDocument as Document};
use exemel::xpath::{Context, XPath};

use crate::support::SVRL_NS;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use std::env;

const TS_NS: &str = "tag:dmaus@dmaus.name,2019:Schematron:Testsuite";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

fn suite_root() -> PathBuf {
    exemel_test_corpus::ensure(exemel_test_corpus::Suite::SchXslt).map_or_else(
        || PathBuf::from("/nonexistent-test-corpus/schxslt/testsuite"),
        |p| p.join("testsuite"),
    )
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/schematron/data/conformance_schxslt_expected_failures.txt")
}

fn load_expected_failures() -> BTreeSet<String> {
    fs::read_to_string(expected_failures_path())
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// First child element of `parent` with local name `local` (in any namespace).
fn child_local(doc: &Document, parent: NodeHandle, local: &str) -> Option<NodeHandle> {
    doc.child_elements(parent)
        .map(|element| element.as_node().handle())
        .find(|&n| doc.local_name(n) == Some(local))
}

fn attr(doc: &Document, node: NodeHandle, name: &str) -> Option<String> {
    doc.resolve(node)
        .unwrap()
        .as_element()
        .unwrap()
        .attribute(name)
        .as_deref()
        .map(ToOwned::to_owned)
}

struct Testcase {
    id: String,
    expect_valid: bool,
    expect_error: bool,
    phase: Option<String>,
    schema_xml: String,
    primary_xml: String,
    /// (filename, serialized content) for every embedded document, keyed by filename for the
    /// `<include>`/`<extends>` resolver.
    docs: Vec<(String, String)>,
    expectations: Vec<String>,
}

fn parse_testcase(path: &Path) -> Testcase {
    let text = fs::read_to_string(path).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&text))
        .unwrap_or_else(|e| panic!("parse {}: {e:?}", path.display()));
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(
        doc.namespace_uri(root),
        Some(TS_NS),
        "not a testcase: {}",
        path.display()
    );
    let id = attr(&doc, root, "id")
        .unwrap_or_else(|| path.file_stem().unwrap().to_string_lossy().into_owned());
    let expect_valid = attr(&doc, root, "expectValid").as_deref() == Some("true");
    let expect_error = attr(&doc, root, "expectError").as_deref() == Some("true");

    let schemas = child_local(&doc, root, "schemas").expect("no <schemas>");
    let schema_doc_id = attr(&doc, schemas, "document").unwrap_or_else(|| "primary".into());
    // The testcase may request a specific validation phase (on <schemas> or the <testcase>).
    let phase = attr(&doc, schemas, "phase").or_else(|| attr(&doc, root, "phase"));
    // The <sch:schema> child (Schematron namespace).
    let schema_el = doc
        .child_elements(schemas)
        .map(|element| element.as_node().handle())
        .find(|&n| doc.local_name(n) == Some("schema"))
        .expect("no <schema> in <schemas>");
    let schema_xml = doc.resolve(schema_el).unwrap().to_xml_string().unwrap();

    let mut docs = Vec::new();
    let mut primary_xml = None;
    if let Some(documents) = child_local(&doc, root, "documents") {
        for d in doc
            .child_elements(documents)
            .map(|element| element.as_node().handle())
            .filter(|&n| doc.local_name(n) == Some("document"))
        {
            let filename = attr(&doc, d, "filename").unwrap_or_default();
            let content_el = doc
                .child_elements(d)
                .map(|element| element.as_node().handle())
                .next()
                .expect("empty <document>");
            let content = doc.resolve(content_el).unwrap().to_xml_string().unwrap();
            if attr(&doc, d, "id").as_deref() == Some(schema_doc_id.as_str()) {
                primary_xml = Some(content.clone());
            }
            docs.push((filename, content));
        }
    }
    let primary_xml = primary_xml.expect("no primary document matching <schemas @document>");

    let mut expectations = Vec::new();
    if let Some(exps) = child_local(&doc, root, "expectations") {
        for e in doc
            .child_elements(exps)
            .map(|element| element.as_node().handle())
            .filter(|&n| doc.local_name(n) == Some("expectation"))
        {
            if let Some(t) = attr(&doc, e, "test") {
                expectations.push(t);
            }
        }
    }

    Testcase {
        id,
        expect_valid,
        expect_error,
        phase,
        schema_xml,
        primary_xml,
        docs,
        expectations,
    }
}

/// Normalize a `/`-separated relative path: drop `.` segments and collapse `dir/..` pairs, so a
/// base-URI-joined href (e.g. `subdir/../subdir/include.sch`) matches its stored `filename`.
fn normalize_path(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(out.last(), Some(&s) if s != "..") {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

fn expectation_satisfied(svrl: &Document, test: &str) -> bool {
    // The suite mixes XPath 1.0 and a couple of 2.0 constructs; map them onto the 1.0 engine.
    let translated = test.replace(" eq ", " = ").replace("exists(", "boolean(");
    let Ok(xp) = XPath::compile(&translated) else {
        return false;
    };
    let ctx = Context::new()
        .with_namespace("svrl", SVRL_NS)
        .with_namespace("xml", XML_NS);
    xp.evaluate_with(
        NavigatorExt::node(svrl, svrl.root_handle().as_node()).expect("retained source node"),
        &ctx,
    )
    .is_ok_and(|v| v.to_boolean())
}

/// Run one testcase; returns `true` if it conforms.
fn run_testcase(tc: &Testcase) -> bool {
    // A path-based resolver modelling a real filesystem: an href/URI resolves to the embedded
    // document whose `filename` matches it exactly (the testsuite stores full relative paths such
    // as `subdir/include.sch`). A leading `./` and redundant `../`-free `dir/./file` forms are
    // normalized so a base-URI-joined path matches its stored filename.
    let resolver = |href: &str| -> Option<String> {
        let want = normalize_path(href);
        tc.docs
            .iter()
            .find(|(name, _)| normalize_path(name) == want)
            .map(|(_, content)| content.clone())
    };
    let Ok(sch) = support::compile_schema(&tc.schema_xml, resolver) else {
        return tc.expect_error;
    };
    let Ok(src) = Document::parse(StringEventReader::from_str(&tc.primary_xml)) else {
        return tc.expect_error;
    };
    let result = support::validate_documents(&sch, &src, tc.phase.as_deref(), resolver);
    let Ok(report) = result else {
        return tc.expect_error;
    };
    if tc.expect_error {
        return false;
    }
    let empty = report.messages().next().is_none();
    let validity_ok = empty == tc.expect_valid;
    if env::var_os("EXEMEL_SCHXSLT_DEBUG").is_some() {
        eprintln!(
            "### {}\n  expectValid={} empty(actual)={} validity_ok={}",
            tc.id, tc.expect_valid, empty, validity_ok
        );
        for m in report.messages() {
            eprintln!(
                "  msg kind={:?} id={:?} role={:?} test={:?} text={:?} diag={:?}",
                m.kind(),
                m.id(),
                m.role(),
                m.test(),
                m.text(),
                m.diagnostics()
            );
        }
        if let Ok(svrl) = Document::parse(StringEventReader::from_str(&(report.to_svrl().unwrap())))
        {
            for t in &tc.expectations {
                eprintln!(
                    "  expectation {:?} => {}",
                    t,
                    expectation_satisfied(&svrl, t)
                );
            }
        }
    }
    if !validity_ok {
        return false;
    }
    svrl_expectations(&report.to_svrl().unwrap(), &tc.expectations)
}

fn svrl_expectations(xml: &str, expectations: &[String]) -> bool {
    let Ok(svrl) = Document::parse(StringEventReader::from_str(xml)) else {
        return false;
    };
    expectations.iter().all(|t| expectation_satisfied(&svrl, t))
}

#[test]
fn expected_validation_errors_must_occur_and_malformed_svrl_never_passes() {
    let mut testcase = Testcase {
        id: "oracle-control".to_owned(),
        expect_valid: true,
        expect_error: true,
        phase: None,
        schema_xml: r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"/>"#.to_owned(),
        primary_xml: "<r/>".to_owned(),
        docs: Vec::new(),
        expectations: Vec::new(),
    };
    assert!(
        !run_testcase(&testcase),
        "a successful run is not an expected error"
    );
    testcase.phase = Some("missing".to_owned());
    assert!(
        run_testcase(&testcase),
        "validation errors satisfy expectError"
    );
    testcase.expect_error = false;
    assert!(
        !run_testcase(&testcase),
        "unexpected validation errors fail"
    );
    assert!(!svrl_expectations("<broken>", &[]));
    assert!(!svrl_expectations("<a/><b/>", &[]));
    assert!(svrl_expectations("<r/>", &[]));
}

fn catalog_testcases() -> Vec<PathBuf> {
    let catalog = suite_root().join("testsuite.xml");
    let text = fs::read_to_string(&catalog).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&text)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let mut out = Vec::new();
    for tc in doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .filter(|&n| doc.local_name(n) == Some("testcase"))
    {
        if let Some(href) = doc
            .resolve(tc)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("href")
            .as_deref()
        {
            out.push(suite_root().join(href));
        }
    }
    out
}

#[test]
fn streamable_schxslt_cases_match_dom_messages() {
    use crate::schematron_collected::{CollectStreamingValidation as _, ordered_messages};

    if !suite_root().join("testsuite.xml").exists() {
        eprintln!("SchXslt corpus is unavailable; streaming parity was not checked.");
        return;
    }
    let mut checked = 0;
    for path in catalog_testcases() {
        let tc = parse_testcase(&path);
        if tc.expect_error {
            continue;
        }
        let resolver = |href: &str| {
            let want = normalize_path(href);
            tc.docs
                .iter()
                .find(|(name, _)| normalize_path(name) == want)
                .map(|(_, xml)| xml.clone())
        };
        let Ok(streaming) = support::compile_streaming_schema_with_phase(
            &tc.schema_xml,
            resolver,
            tc.phase.as_deref().unwrap_or("#DEFAULT"),
        ) else {
            continue;
        };
        let dom = support::compile_schema(&tc.schema_xml, resolver).unwrap();
        let document = Document::parse(StringEventReader::from_str(&tc.primary_xml)).unwrap();
        let expected =
            support::validate_documents(&dom, &document, tc.phase.as_deref(), resolver).unwrap();
        let mut reader = StringEventReader::from_str(&tc.primary_xml);
        let actual = streaming.collect_reader(&mut reader).unwrap();
        assert_eq!(actual.is_valid(), expected.is_valid(), "{}", tc.id);
        assert_eq!(
            ordered_messages(actual.messages().cloned()),
            ordered_messages(expected.messages().cloned()),
            "{}",
            tc.id,
        );
        #[cfg(feature = "std")]
        for size in [7, 4096] {
            let mut session = streaming.collected_bytes();
            for chunk in tc.primary_xml.as_bytes().chunks(size) {
                session.push(chunk).unwrap();
            }
            let actual = session.finish().unwrap();
            assert_eq!(
                actual.is_valid(),
                expected.is_valid(),
                "{} bytes={size}",
                tc.id
            );
            assert_eq!(
                ordered_messages(actual.messages().cloned()),
                ordered_messages(expected.messages().cloned()),
                "{} bytes={size}",
                tc.id,
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "the corpus must exercise the streaming subset");
    eprintln!("SchXslt streaming/DOM parity: {checked} cases");
}

#[test]
fn schxslt_schematron_conformance() {
    let root = suite_root();
    if !root.join("testsuite.xml").exists() {
        eprintln!(
            "SchXslt Schematron testsuite not found at {} — skipping (see crates/exemel_test_corpus/corpus/schxslt/README.md).",
            root.display()
        );
        return;
    }

    let bless = env::var_os("EXEMEL_SCHXSLT_BLESS").is_some();
    let expected = load_expected_failures();

    let mut failures = BTreeSet::new();
    let mut total = 0usize;
    for path in catalog_testcases() {
        let tc = parse_testcase(&path);
        total += 1;
        let conforms = run_testcase(&tc);
        if !conforms {
            failures.insert(tc.id);
        }
    }

    let passed = total - failures.len();
    eprintln!(
        "SchXslt Schematron conformance: {passed}/{total} testcases pass ({} known gaps)",
        failures.len()
    );

    if bless {
        let mut body = String::from(
            "# SchXslt Schematron conformance gaps (testcase ids). Regenerate with\n\
             # EXEMEL_SCHXSLT_BLESS=1 cargo test -p exemel --all-features --test schematron_conformance conformance_schxslt::\n",
        );
        for id in &failures {
            body.push_str(id);
            body.push('\n');
        }
        fs::write(expected_failures_path(), body).unwrap();
        return;
    }

    let newly_failing: Vec<_> = failures.difference(&expected).collect();
    let newly_passing: Vec<_> = expected.difference(&failures).collect();
    assert!(
        newly_failing.is_empty() && newly_passing.is_empty(),
        "Schematron conformance changed.\n  Newly failing (regressions): {newly_failing:?}\n  \
         Newly passing (update baseline): {newly_passing:?}\n  \
         Re-bless with EXEMEL_SCHXSLT_BLESS=1 if intended."
    );
}

use crate::support;
