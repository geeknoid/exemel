#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::float_cmp,
    clippy::doc_markdown,
    reason = "conformance test harness"
)]
//! XPath 1.0 conformance corpus.
//!
//! A curated set of expression/expected-result cases exercising the constructs and function
//! library defined by the XPath 1.0 Recommendation (<https://www.w3.org/TR/1999/REC-xpath-19991116/>)
//! against a single fixture document. Each case's expected value follows the normative XPath
//! 1.0 semantics. Cases the engine does not yet satisfy are pinned in
//! `tests/xpath/data/conformance_expected_failures.txt`. The test fails on a regression and when a
//! listed case passes, because a stale entry must be pruned. To re-bless the list, run:
//!
//! ```text
//! EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features --test xpath conformance::
//! ```

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use exemel::dom::Document;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;

const FIXTURE: &str = r#"<?xml version="1.0"?>
<!DOCTYPE catalog [<!ATTLIST book id ID #IMPLIED>]>
<catalog xmlns:x="urn:x" xml:lang="en">
  <book id="b1" xml:id="b1" price="10"><title>Alpha</title><author>Ann</author></book>
  <book id="b2" xml:id="b2" price="25"><title>Beta</title><author>Bob</author><author>Cy</author></book>
  <x:note>hi</x:note>
  <empty/>
</catalog>"#;

/// The expected result of an expression, by result type.
enum Expect {
    Str(&'static str),
    Num(f64),
    Bool(bool),
    Count(usize),
}

/// (case name, expression, expected result). Expected values follow XPath 1.0 semantics.
const CASES: &[(&str, &str, Expect)] = &[
    // Location paths, axes, node tests.
    ("child-count", "/catalog/book", Expect::Count(2)),
    ("descendant-title", "//title", Expect::Count(2)),
    ("descendant-author", "//author", Expect::Count(3)),
    ("nested-author", "//book[2]/author", Expect::Count(2)),
    ("attr-axis", "//*[@id]", Expect::Count(2)),
    ("union", "//title | //author", Expect::Count(5)),
    (
        "following-sibling",
        "/catalog/book[1]/following-sibling::book",
        Expect::Count(1),
    ),
    ("ancestor", "//title[1]/ancestor::catalog", Expect::Count(1)),
    ("parent-abbrev", "name(//title[1]/..)", Expect::Str("book")),
    // Predicates and position.
    (
        "predicate-eq",
        "//book[@price=25]/title",
        Expect::Str("Beta"),
    ),
    (
        "predicate-gt",
        "//book[@price>20]/title",
        Expect::Str("Beta"),
    ),
    (
        "position-first",
        "//book[position()=1]/title",
        Expect::Str("Alpha"),
    ),
    ("position-abbrev", "//book[1]/title", Expect::Str("Alpha")),
    ("last", "//book[last()]/@id", Expect::Str("b2")),
    (
        "nested-predicate",
        "//book[author='Bob']/title",
        Expect::Str("Beta"),
    ),
    // Name / namespace functions.
    ("name", "name(/catalog/book[1])", Expect::Str("book")),
    (
        "local-name",
        "local-name(//*[local-name()='note'])",
        Expect::Str("note"),
    ),
    (
        "namespace-uri",
        "namespace-uri(//*[local-name()='note'])",
        Expect::Str("urn:x"),
    ),
    // id().
    ("id-count", "id('b1')", Expect::Count(1)),
    ("id-string", "id('b2')/title", Expect::Str("Beta")),
    ("id-name", "name(id('b1'))", Expect::Str("book")),
    // String functions.
    ("concat", "concat('a', 'b', 'c')", Expect::Str("abc")),
    (
        "substring-2arg",
        "substring('12345', 2)",
        Expect::Str("2345"),
    ),
    (
        "substring-3arg",
        "substring('12345', 2, 3)",
        Expect::Str("234"),
    ),
    (
        "substring-round",
        "substring('12345', 1.5, 2.6)",
        Expect::Str("234"),
    ),
    (
        "substring-before",
        "substring-before('1999/04/01', '/')",
        Expect::Str("1999"),
    ),
    (
        "substring-after",
        "substring-after('1999/04/01', '/')",
        Expect::Str("04/01"),
    ),
    ("string-length", "string-length('hello')", Expect::Num(5.0)),
    (
        "normalize-space",
        "normalize-space('  a   b  ')",
        Expect::Str("a b"),
    ),
    (
        "translate",
        "translate('bar', 'abc', 'ABC')",
        Expect::Str("BAr"),
    ),
    (
        "translate-remove",
        "translate('--aaa--', 'abc-', 'ABC')",
        Expect::Str("AAA"),
    ),
    ("contains", "contains('hello', 'ell')", Expect::Bool(true)),
    (
        "starts-with",
        "starts-with('hello', 'he')",
        Expect::Bool(true),
    ),
    (
        "string-of-node",
        "string(//book[1]/title)",
        Expect::Str("Alpha"),
    ),
    // Number functions.
    ("sum", "sum(//book/@price)", Expect::Num(35.0)),
    ("floor", "floor(2.7)", Expect::Num(2.0)),
    ("ceiling", "ceiling(2.1)", Expect::Num(3.0)),
    ("round-half-up", "round(2.5)", Expect::Num(3.0)),
    ("round-neg-half", "round(-2.5)", Expect::Num(-2.0)),
    ("number-coerce", "number('42') + 1", Expect::Num(43.0)),
    (
        "arithmetic",
        "1 + 2 * 3 - 8 div 4 + 7 mod 3",
        Expect::Num(6.0),
    ),
    // Boolean functions and coercions.
    ("not", "not(false())", Expect::Bool(true)),
    ("and", "true() and false()", Expect::Bool(false)),
    ("boolean-empty-string", "boolean('')", Expect::Bool(false)),
    ("boolean-nonempty", "boolean('x')", Expect::Bool(true)),
    ("boolean-nodeset", "boolean(//book)", Expect::Bool(true)),
    (
        "boolean-empty-nodeset",
        "boolean(//nope)",
        Expect::Bool(false),
    ),
    ("lang", "//title[lang('en')]", Expect::Count(2)),
    ("count-fn", "count(//book/@price)", Expect::Num(2.0)),
];

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xpath/data/conformance_expected_failures.txt")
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

fn matches(doc: &Document, expr: &str, expect: &Expect) -> bool {
    let Ok(xp) = XPath::compile(expr) else {
        return false;
    };
    let root = doc.root_handle().as_node();
    match expect {
        Expect::Str(s) => xp
            .evaluate_string(NavigatorExt::node(doc, root).expect("retained source node"))
            .is_ok_and(|v| v == *s),
        Expect::Num(n) => xp
            .evaluate(NavigatorExt::node(doc, root).expect("retained source node"))
            .is_ok_and(|v| v.to_number(doc) == *n),
        Expect::Bool(b) => xp
            .evaluate(NavigatorExt::node(doc, root).expect("retained source node"))
            .is_ok_and(|v| v.to_boolean() == *b),
        Expect::Count(c) => xp
            .select_nodes(NavigatorExt::node(doc, root).expect("retained source node"))
            .is_ok_and(|v| v.len() == *c),
    }
}

#[test]
fn xpath10_conformance() {
    let doc = Document::parse(StringEventReader::from_str(FIXTURE)).unwrap();

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    for (name, expr, expect) in CASES {
        if !matches(&doc, expr, expect) {
            mismatches.insert((*name).to_owned());
        }
    }

    if env::var_os("EXEMEL_CONFORMANCE_BLESS").is_some() {
        let mut out = String::from(
            "# XPath 1.0 cases the engine does not yet satisfy. Generated by\n\
             # `EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features --test xpath conformance::`.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} xpath expected failures ({} cases)",
            mismatches.len(),
            CASES.len()
        );
        return;
    }

    let allowed = load_expected_failures();
    let unexpected_failures: Vec<&String> = mismatches.difference(&allowed).collect();
    let unexpected_passes: Vec<&String> = allowed.difference(&mismatches).collect();

    println!(
        "XPath 1.0 conformance: {}/{} cases pass ({} known gaps)",
        CASES.len() - mismatches.len(),
        CASES.len(),
        allowed.len(),
    );
    assert!(
        unexpected_failures.is_empty(),
        "XPath conformance regressions (not in expected-failures list): {unexpected_failures:?}"
    );
    // Exact expected-failure lists cannot mask a later regression.
    assert!(
        unexpected_passes.is_empty(),
        "expected-failures list is stale: {} case(s) now pass and must be pruned (re-bless): {unexpected_passes:?}",
        unexpected_passes.len()
    );
}
