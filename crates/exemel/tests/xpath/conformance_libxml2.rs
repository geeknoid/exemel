#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::cast_possible_truncation,
    clippy::float_cmp,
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
//! The archive contains XPath and XPointer data. Only the XPath cases belong to this runner.
//!
//! ```text
//! EXEMEL_REQUIRE_CORPUS=1 EXEMEL_REQUIRE_LIBXML2=1 cargo test -p exemel --all-features --test xpath_conformance conformance_libxml2::
//! ```
//!
//! Without the two requirements, missing dependencies skip the comparison.
//! The baseline pins each difference and its Exemel outcome in `tests/xpath/data/conformance_libxml2_expected_failures.txt`
//! (re-bless with `EXEMEL_LIBXML2_XPATH_BLESS=1`).
//!
//! XPath 1.0 excludes exponents from the `Number` grammar (§3.7) and requires decimal
//! notation for finite numbers in `string()` (§4.2). Exemel rejects literals such as
//! `1.23e3` and prints decimal digits even when the libxml2 dump uses scientific notation.

use crate::legacy_dom::LegacyNavigator;
use crate::scratch_dir::ScratchDir;
use core::str;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::{Path, PathBuf};
use std::ptr;
use std::{fs, io};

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

// Pin the file list and multiplicities independently of the extracted tree. The source
// expressions give the exact order, including two repeated comparisons in expr/floats.
const CASE_FILES: &[(&str, Option<&str>, usize)] = &[
    ("expr/base", None, 17),
    ("expr/compare", None, 46),
    ("expr/equality", None, 26),
    ("expr/floats", None, 63),
    ("expr/functions", None, 43),
    ("expr/strings", None, 48),
    ("tests/chaptersbase", Some("chapters"), 17),
    ("tests/chaptersprefol", Some("chapters"), 8),
    ("tests/idsimple", Some("id"), 3),
    ("tests/langsimple", Some("lang"), 5),
    ("tests/mixedpat", Some("mixed"), 7),
    ("tests/nodespat", Some("nodes"), 5),
    ("tests/nssimple", Some("ns"), 5),
    ("tests/simpleabbr", Some("simple"), 10),
    ("tests/simplebase", Some("simple"), 16),
    ("tests/strbase", Some("str"), 1),
    ("tests/unicodesimple", Some("unicode"), 1),
    ("tests/usr1check", Some("usr1"), 1),
    ("tests/vidbase", Some("vid"), 5),
];

fn read_fixture(path: &Path) -> io::Result<String> {
    fs::read_to_string(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

fn read_blocks(root: &Path, file: &str, count: usize) -> io::Result<Vec<Block>> {
    let input = read_fixture(&root.join("test/XPath").join(file))?;
    let result = read_fixture(&root.join("result/XPath").join(file))?;
    let blocks = parse_result(&result);
    let expressions = input.lines().map(str::trim).filter(|line| !line.is_empty());
    if blocks.len() != count || !expressions.eq(blocks.iter().map(|block| block.expr.as_str())) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{file}: expected {count} result blocks in source order, found {}",
                blocks.len()
            ),
        ));
    }
    for block in &blocks {
        if matches!(block.expected, Norm::Unknown) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("unsupported expected result in {file}::{}", block.expr),
            ));
        }
    }
    Ok(blocks)
}

#[test]
fn inventory_requires_every_result_before_comparison_or_blessing() {
    let scratch = ScratchDir::new();
    let root = scratch.path();
    for dir in ["test/XPath/expr", "result/XPath/expr"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    let result = root.join("result/XPath/expr/base");
    let read = || read_blocks(root, "expr/base", 2).map(|blocks| blocks.len());
    let first = "========================\nExpression: 1\nObject is a number : 1\n";
    let second = "========================\nExpression: 2\nObject is a number : 2\n";
    fs::write(root.join("test/XPath/expr/base"), "1\n2\n").unwrap();
    fs::write(&result, format!("{first}{second}")).unwrap();
    assert_eq!(read().unwrap(), 2);
    fs::write(&result, first).unwrap();
    assert_eq!(read().unwrap_err().kind(), io::ErrorKind::InvalidData);
    fs::write(&result, first.repeat(2)).unwrap();
    assert_eq!(read().unwrap_err().kind(), io::ErrorKind::InvalidData);
    fs::remove_file(&result).unwrap();
    assert_eq!(read().unwrap_err().kind(), io::ErrorKind::NotFound);
    fs::create_dir(&result).unwrap();
    assert_ne!(read().unwrap_err().kind(), io::ErrorKind::NotFound);
}

fn eval(doc: &Document, expr: &str) -> Result<Value, &'static str> {
    // libxml2's XPath harness evaluates with the document element as the context node.
    let ctx = doc
        .document_element_handle()
        .map_or_else(|| doc.root_handle().as_node(), ElementHandle::as_node);
    XPath::compile(expr)
        .map_err(|_error| "compile-error")?
        .evaluate(NavigatorExt::node(doc, ctx).expect("retained source node"))
        .map_err(|_error| "evaluation-error")
}

fn load_expected_failures() -> BTreeSet<String> {
    read_fixture(&expected_failures_path())
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect()
}

#[test]
fn libxml2_xpath_conformance() {
    let Some(root) = exemel_test_corpus::ensure(exemel_test_corpus::Suite::Libxml2C14n) else {
        eprintln!(
            "SKIP: libxml2 XPath corpus unavailable (crates/exemel_test_corpus/corpus/libxml2 archive missing; Git LFS not pulled?)."
        );
        return;
    };
    let inventory: Vec<_> = CASE_FILES
        .iter()
        .map(|&(file, doc, count)| (file, doc, read_blocks(&root, file, count).unwrap()))
        .collect();
    let Some(library) = native::LibXml2::load() else {
        libxml2_requirement::libxml2_unavailable("exact XPath node-set oracle");
        return;
    };

    let mut docs = BTreeMap::new();
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let total: usize = inventory.iter().map(|(_, _, blocks)| blocks.len()).sum();
    for (file, context, blocks) in inventory {
        let (doc, native) = docs.entry(context).or_insert_with(|| {
            let text = context.map_or_else(
                || "<empty/>".to_owned(),
                |name| read_fixture(&root.join("test/XPath/docs").join(name)).unwrap(),
            );
            let mut doc = Document::parse(StringEventReader::from_str(&text)).unwrap();
            // Enable spec-correct XPath namespace-axis nodes (full in-scope set incl. `xml`, each
            // parented to its context element).
            doc.materialize_namespace_nodes().unwrap();
            (doc, library.document(&text))
        });
        for block in blocks {
            let id = format!("{file}::{}", block.expr);
            match eval(doc, &block.expr) {
                Err(_) if block.expected == Norm::Error => {}
                Ok(v)
                    if norm_exemel(&v, doc) == block.expected
                        && match &v {
                            Value::Nodes(nodes) => native.matches(&block.expr, nodes, doc),
                            _ => true,
                        } => {}
                other => {
                    let outcome = match other {
                        Err(stage) => stage.to_owned(),
                        Ok(value) => format!("{:?}", norm_exemel(&value, doc)),
                    };
                    if env::var_os("EXEMEL_XPATH_DEBUG").is_some() {
                        eprintln!("MISS {id}\n  exp={:?}\n  got={outcome}", block.expected);
                    }
                    mismatches.insert(format!("{id}\t{outcome}"));
                }
            }
        }
    }

    if env::var_os("EXEMEL_LIBXML2_XPATH_BLESS").is_some() {
        let mut out = String::from(
            "# libxml2 XPath differences: case ID, tab, expected Exemel outcome. Generated by\n\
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
        "stale libxml2 XPath expected failures: {fixed:?}; new outcomes: {unexpected:?}"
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
    let Value::Nodes(siblings) = eval(&doc, "/r/v").unwrap() else {
        panic!("node-set fixture");
    };
    let [first, second] = siblings[..] else {
        panic!("expected two siblings");
    };
    assert!(reference.matches("/r/v", &[first, second], &doc));
    assert!(!reference.matches("/r/v", &[first, first], &doc));
    assert!(!reference.matches("/r/v", &[second, first], &doc));
}
