#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
    clippy::manual_let_else,
    clippy::manual_split_once,
    clippy::doc_markdown,
    reason = "conformance test harness"
)]
//! libxml2 XPath 1.0 conformance runner.
//!
//! Drives libxml2's engine-isolated XPath corpus (`test/XPath/expr` — context-free expressions —
//! and `test/XPath/tests` — expressions against `test/XPath/docs/*`) through `exemel::xpath` and
//! compares the result against libxml2's expected dump (`result/XPath/...`). libxml2's dump is not
//! engine-neutral, so results are normalized to a common form: scalar values compare directly, and
//! node-sets also compare exact node identities, expanded names, and string values through the
//! system libxml2 XPath evaluator. Namespace node ordering remains implementation-defined.
//!
//! The corpus is fetched (git-ignored), not vendored:
//!
//! ```text
//! (vendored, compressed, under crates/exemel_test_corpus/corpus/libxml2/ — see its README)
//! cargo test -p exemel --all-features --test xpath_conformance conformance_libxml2::
//! ```
//!
//! Skips when absent. Blessed baseline: `tests/xpath/data/conformance_libxml2_expected_failures.txt`
//! (re-bless with `EXEMEL_LIBXML2_XPATH_BLESS=1`).
//!
//! Each blessed delta was audited. Each one is a libxml2 non-conformance, not an
//! exemel bug — either exponent *input* (`1.23e3`), which the XPath 1.0 `Number` grammar (§3.7) does
//! not allow and exemel correctly rejects, or a large/tiny-number *output* that libxml2's result
//! dump renders in scientific notation (`1.23457e+19`, `1e-51`) where XPath 1.0 §4.2 `string()`
//! mandates decimal form, which exemel produces.

use crate::legacy_dom::LegacyNavigator;
use core::str;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr;

use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::model::NodeKind;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Value, XPath};

#[path = "../support/libxml2_requirement.rs"]
mod libxml2_requirement;
#[path = "support/libxml2_xpath.rs"]
mod native;

fn data_root() -> PathBuf {
    exemel_test_corpus::ensure(exemel_test_corpus::Suite::Libxml2C14n)
        .unwrap_or_else(|| PathBuf::from("/nonexistent-test-corpus/libxml2"))
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/xpath/data/conformance_libxml2_expected_failures.txt")
}

/// A normalized XPath result, comparable across engines.
#[derive(PartialEq, Debug)]
enum Norm {
    Error,
    Num(String),
    Bool(bool),
    Str(String),
    /// (count, [(coarse-kind, local-name)]) in document order.
    Nodes(usize, Vec<(char, String)>),
    /// Unparseable / unsupported expected form — skipped from strict comparison.
    Unknown,
}

/// XPath 1.0 §5.4 leaves the relative order of namespace nodes implementation-defined, so a
/// node-set consisting entirely of namespace nodes is compared order-insensitively (as a multiset).
/// Mixed or non-namespace node-sets keep their document order.
fn canonicalize_ns_order(mut items: Vec<(char, String)>) -> Vec<(char, String)> {
    if !items.is_empty() && items.iter().all(|(k, _)| *k == 'N') {
        items.sort();
    }
    items
}

/// Map a node kind to a single-letter coarse class shared by both engines.
fn coarse_kind(k: NodeKind) -> char {
    match k {
        NodeKind::Element => 'E',
        NodeKind::Attribute => 'A',
        NodeKind::Text | NodeKind::CData => 'T',
        NodeKind::Comment => 'C',
        NodeKind::ProcessingInstruction => 'P',
        NodeKind::Namespace => 'N',
        _ => 'X',
    }
}

fn coarse_kind_from_label(label: &str) -> char {
    // libxml2 dumps element/attribute/… labels uppercase but namespace nodes lowercase
    // ("namespace ns1 href=…"), so compare case-insensitively.
    match label.to_ascii_uppercase().as_str() {
        "ELEMENT" => 'E',
        "ATTRIBUTE" => 'A',
        "TEXT" | "CDATA" | "CDATA_SECTION" => 'T',
        "COMMENT" => 'C',
        "PROCESSING-INSTRUCTION" | "PROCESSING" | "PI" => 'P',
        "NAMESPACE" => 'N',
        _ => 'X',
    }
}

fn local_of(name: &str) -> String {
    let stripped = name.rsplit(':').next().unwrap_or(name);
    decode_libxml2_name(stripped)
}

/// libxml2's result dump escapes each non-ASCII UTF-8 byte of a name as `#HH`; decode those back to
/// the original string so names compare equal to exemel's (`#` is never a legal XML name char, so
/// this is a no-op for exemel-side names).
fn decode_libxml2_name(s: &str) -> String {
    if !s.contains('#') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (i + 2 < bytes.len() && bytes[i] == b'#')
            .then(|| {
                let h = str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
                u8::from_str_radix(h, 16).ok()
            })
            .flatten();
        if let Some(b) = hex {
            out.push(b);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Normalize exemel's evaluated value.
fn norm_exemel(value: &Value, doc: &Document) -> Norm {
    match value {
        Value::Num(n) => Norm::Num(exemel_format_number(*n)),
        Value::Bool(b) => Norm::Bool(*b),
        Value::Str(s) => Norm::Str(s.clone()),
        Value::Nodes(v) => {
            let mut items = Vec::new();
            for &n in v {
                let k = coarse_kind(doc.kind(n));
                // libxml2's dump names PI nodes by their target; fall back to it (and to a
                // namespace node's name) when the node has no element/attribute local name.
                let name = doc
                    .local_name(n)
                    .or_else(|| doc.pi_target(n))
                    .or_else(|| doc.namespace_node_name(n))
                    .map(local_of)
                    .unwrap_or_default();
                items.push((k, name));
            }
            Norm::Nodes(v.len(), canonicalize_ns_order(items))
        }
        // XPath 2.0 sequences and XSLT RTFs are not produced by the libxml2 1.0 differential
        // corpus; normalize by string value so the match stays exhaustive.
        Value::Seq(_) | Value::Rtf(..) => Norm::Str(value.to_string_value(doc)),
    }
}

/// XPath number formatting matching the engine (integers without a fraction, `NaN`/`Infinity`).
fn exemel_format_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == n.trunc() && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    format!("{n}")
}

/// Parse one libxml2 result block's object dump into a normalized value.
fn norm_libxml2(dump: &[&str]) -> Norm {
    let first = dump.first().copied().unwrap_or("").trim();
    let lower = first.to_ascii_lowercase();
    if lower == "object is empty (null)" {
        return Norm::Error;
    }
    if let Some(rest) = lower.strip_prefix("object is a number :") {
        // Use the original (case-preserving) tail after the colon.
        let val = first
            .splitn(2, ':')
            .nth(1)
            .unwrap_or(rest)
            .trim()
            .to_string();
        return Norm::Num(val);
    }
    if let Some(_rest) = lower.strip_prefix("object is a boolean :") {
        let val = first.splitn(2, ':').nth(1).unwrap_or("").trim();
        return Norm::Bool(val.eq_ignore_ascii_case("true"));
    }
    if lower.starts_with("object is a string :") {
        let val = first.splitn(2, ':').nth(1).unwrap_or("").trim().to_string();
        return Norm::Str(val);
    }
    if lower.starts_with("object is a node set") || lower.starts_with("object is an empty node set")
    {
        // Count + ordered top-level node descriptors (numbered lines like "1  ELEMENT foo").
        let mut items = Vec::new();
        for line in dump.iter().skip(1) {
            // Only top-level selected-node lines ("1  ELEMENT foo") — not their nested content
            // dump (which is indented further).
            let indent = line.len() - line.trim_start().len();
            if indent > 2 {
                continue;
            }
            let mut parts = line.split_whitespace();
            let Some(idx) = parts.next() else { continue };
            if !idx.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let Some(label) = parts.next() else { continue };
            let name = parts.next().map(local_of).unwrap_or_default();
            items.push((coarse_kind_from_label(label), name));
        }
        return Norm::Nodes(items.len(), canonicalize_ns_order(items));
    }
    Norm::Unknown
}

/// A single expected block: the expression and its normalized value.
struct Block {
    expr: String,
    expected: Norm,
}

/// Parse a libxml2 result file into ordered blocks.
fn parse_result(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    for chunk in text.split("========================") {
        let lines: Vec<&str> = chunk.lines().collect();
        let Some(expr_line) = lines
            .iter()
            .find(|l| l.trim_start().starts_with("Expression:"))
        else {
            continue;
        };
        let expr = expr_line
            .trim_start()
            .strip_prefix("Expression:")
            .unwrap_or("")
            .trim()
            .to_string();
        // The object dump is everything after the Expression line.
        let pos = lines.iter().position(|l| ptr::eq(*l, *expr_line)).unwrap();
        let dump: Vec<&str> = lines[pos + 1..].to_vec();
        blocks.push(Block {
            expr,
            expected: norm_libxml2(&dump),
        });
    }
    blocks
}

/// Map a `tests/<name>` file to its `docs/<doc>` by longest doc-name prefix.
fn doc_for(test_name: &str) -> Option<&'static str> {
    const DOCS: &[&str] = &[
        "chapters", "id", "issue289", "lang", "mixed", "nodes", "ns", "simple", "str", "unicode",
        "usr1", "vid",
    ];
    DOCS.iter()
        .filter(|d| test_name.starts_with(**d))
        .max_by_key(|d| d.len())
        .copied()
}

fn eval(doc: &Document, expr: &str) -> Option<Value> {
    // libxml2's XPath harness evaluates with the document element as the context node.
    let ctx = doc
        .document_element_handle()
        .map_or_else(|| doc.root_handle().as_node(), ElementHandle::as_node);
    XPath::compile(expr).ok().and_then(|xp| {
        xp.evaluate(NavigatorExt::node(doc, ctx).expect("retained source node"))
            .ok()
    })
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

#[test]
fn libxml2_xpath_conformance() {
    let root = data_root();
    if !root.join("test/XPath").exists() {
        eprintln!(
            "SKIP: libxml2 XPath corpus unavailable (crates/exemel_test_corpus/corpus/libxml2 archive missing; Git LFS not pulled?)."
        );
        return;
    }
    let Some(library) = native::LibXml2::load() else {
        libxml2_requirement::libxml2_unavailable("exact XPath node-set oracle");
        return;
    };

    // The empty-context document used for the context-free `expr/` cases.
    let empty = Document::parse(StringEventReader::from_str("<empty/>")).unwrap();
    let empty_native = library.document("<empty/>");
    let mut docs: BTreeMap<String, (Document, native::NativeDocument<'_>)> = BTreeMap::new();

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut total = 0usize;

    // 1. Context-free expression tests.
    let expr_dir = root.join("test/XPath/expr");
    for entry in fs::read_dir(&expr_dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let result = match fs::read_to_string(root.join("result/XPath/expr").join(&name)) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for block in parse_result(&result) {
            assert!(
                !matches!(block.expected, Norm::Unknown),
                "unsupported expected result in expr/{name}::{}",
                block.expr
            );
            total += 1;
            let id = format!("expr/{name}::{}", block.expr);
            match eval(&empty, &block.expr) {
                None if block.expected == Norm::Error => {}
                Some(v)
                    if norm_exemel(&v, &empty) == block.expected
                        && match &v {
                            Value::Nodes(nodes) => empty_native.matches(&block.expr, nodes, &empty),
                            _ => true,
                        } => {}
                other => {
                    if env::var_os("EXEMEL_XPATH_DEBUG").is_some() {
                        let got = other.as_ref().map(|v| norm_exemel(v, &empty));
                        eprintln!("MISS {id}\n  exp={:?}\n  got={:?}", block.expected, got);
                    }
                    mismatches.insert(id);
                }
            }
        }
    }

    // 2. Document-context tests.
    let tests_dir = root.join("test/XPath/tests");
    for entry in fs::read_dir(&tests_dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let Some(doc_name) = doc_for(&name) else {
            continue;
        };
        let (doc, native) = docs.entry(doc_name.to_string()).or_insert_with(|| {
            let text = fs::read_to_string(root.join("test/XPath/docs").join(doc_name)).unwrap();
            let mut doc = Document::parse(StringEventReader::from_str(&text)).unwrap();
            // Enable spec-correct XPath namespace-axis nodes (full in-scope set incl. `xml`, each
            // parented to its context element).
            doc.materialize_namespace_nodes().unwrap();
            (doc, library.document(&text))
        });
        let result = match fs::read_to_string(root.join("result/XPath/tests").join(&name)) {
            Ok(r) => r,
            Err(_) => continue,
        };
        for block in parse_result(&result) {
            assert!(
                !matches!(block.expected, Norm::Unknown),
                "unsupported expected result in tests/{name}::{}",
                block.expr
            );
            total += 1;
            let id = format!("tests/{name}::{}", block.expr);
            match eval(doc, &block.expr) {
                None if block.expected == Norm::Error => {}
                Some(v)
                    if norm_exemel(&v, doc) == block.expected
                        && match &v {
                            Value::Nodes(nodes) => native.matches(&block.expr, nodes, doc),
                            _ => true,
                        } => {}
                other => {
                    if env::var_os("EXEMEL_XPATH_DEBUG").is_some() {
                        let got = other.as_ref().map(|v| norm_exemel(v, doc));
                        eprintln!("MISS {id}\n  exp={:?}\n  got={:?}", block.expected, got);
                    }

                    mismatches.insert(id);
                }
            }
        }
    }

    if env::var_os("EXEMEL_LIBXML2_XPATH_BLESS").is_some() {
        let mut out = String::from(
            "# libxml2 XPath cases whose normalized result exemel does not match. Generated by\n\
             # `EXEMEL_LIBXML2_XPATH_BLESS=1 cargo test -p exemel --all-features --test xpath_conformance conformance_libxml2::`.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} libxml2 XPath mismatches of {total} cases",
            mismatches.len()
        );
        return;
    }

    let allowed = load_expected_failures();
    let unexpected: Vec<&String> = mismatches.difference(&allowed).collect();
    let fixed: Vec<&String> = allowed.difference(&mismatches).collect();
    println!(
        "libxml2 XPath conformance: {}/{total} match ({} known gaps)",
        total - mismatches.len(),
        allowed.len()
    );
    assert!(
        fixed.is_empty(),
        "stale libxml2 XPath expected failures: {fixed:?}"
    );
    assert!(
        unexpected.is_empty(),
        "libxml2 XPath regressions ({}): {:?}",
        unexpected.len(),
        unexpected.iter().take(40).collect::<Vec<_>>()
    );
}

#[test]
#[expect(
    clippy::panic,
    reason = "asserts that fixture expressions select nodes"
)]
fn native_node_oracle_rejects_same_named_siblings_and_checks_namespace_owners() {
    let Some(library) = native::LibXml2::load() else {
        libxml2_requirement::libxml2_unavailable("XPath node identity regression");
        return;
    };
    let xml = r#"<r xmlns:p="urn:p"><v key="first">a</v><v key="second">b</v><p:v>c</p:v></r>"#;
    let mut doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let reference = library.document(xml);
    for expression in [
        "/r/v[1]",
        "/r/v[2]/@key",
        "/r/v[2]/text()",
        "/r/*[3]",
        "/r/v[2]/namespace::*",
        "/",
    ] {
        let Value::Nodes(nodes) = eval(&doc, expression).unwrap() else {
            panic!("node-set fixture");
        };
        assert!(reference.matches(expression, &nodes, &doc), "{expression}");
    }
    let Value::Nodes(wrong) = eval(&doc, "/r/v[2]").unwrap() else {
        panic!("node-set fixture");
    };
    assert!(!reference.matches("/r/v[1]", &wrong, &doc));
}
