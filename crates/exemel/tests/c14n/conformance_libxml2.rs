#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    clippy::doc_markdown,
    reason = "conformance test harness"
)]
//! libxml2 Canonical XML conformance runner.
//!
//! Drives libxml2's c14n corpus through `exemel::c14n` and compares the canonical output
//! byte-for-byte. libxml2 organizes cases by mode directory (`without-comments`, `with-comments`,
//! `exc-without-comments`, `1-1-without-comments`), each `<name>.xml` with expected output in
//! `result/c14n/<mode>/<name>`.
//!
//! Cases carrying a `<name>.xpath` file select a **document subset** via an XPath node-set and
//! canonicalize only that subset (`exemel::c14n::canonicalize_subset`). Exclusive-mode subset cases
//! additionally read an optional `<name>.ns` file giving the `InclusiveNamespaces` PrefixList. This
//! runner covers all inclusive C14N 1.0/1.1 and exclusive cases, full-document and subset.
//!
//! Corpus is fetched (git-ignored):
//!
//! ```text
//! (vendored, compressed, under crates/exemel_test_corpus/corpus/libxml2/ — see its README)
//! cargo test -p exemel --all-features --test c14n_conformance conformance_libxml2::
//! ```
//!
//! Blessed baseline: `tests/c14n/data/conformance_libxml2_expected_failures.txt`
//! (re-bless with `EXEMEL_LIBXML2_C14N_BLESS=1`).

use crate::legacy_dom::LegacyNavigator;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::{Document, DocumentLoadOptions, LoadRequest, NodeHandle};
use exemel::stream::adapters::StringEventReader;
use exemel_test_corpus::{Suite, ensure};
use std::panic;

/// Parse a libxml2 `.xpath` subset selector (an `<XPath>` element whose text is the expression and
/// whose namespace declarations form the evaluation context), evaluate it against the input document
/// (with the namespace axis materialized), and return the document plus the selected node-set.
fn subset_node_set(input: &str, xpath_src: &str) -> Option<(Document, BTreeSet<NodeHandle>)> {
    use exemel::xpath::{Context, Value, XPath};
    let mut doc = Document::parse(StringEventReader::from_str(input)).ok()?;
    doc.materialize_namespace_nodes().unwrap();

    let xpath_doc = Document::parse(StringEventReader::from_str(xpath_src)).ok()?;
    let root = xpath_doc
        .document_element_handle()
        .map(ElementHandle::as_node)?;
    let expr = xpath_doc.string_value(root);
    let expr = expr.trim();

    // The evaluation context carries the prefix bindings in scope on the <XPath> element.
    let mut ctx = Context::new();
    for ns in xpath_doc.cursor_namespaces_in_scope(root) {
        if let Some((Some(prefix), uri)) = xpath_doc.namespace_binding(ns) {
            ctx = ctx.with_namespace(prefix, uri);
        }
    }
    let compiled = XPath::compile(expr).ok()?;
    let value = compiled
        .evaluate_with(
            NavigatorExt::node(&doc, doc.root_handle().as_node()).expect("retained source node"),
            &ctx,
        )
        .ok()?;
    let Value::Nodes(nodes) = value else {
        return None;
    };
    let set: BTreeSet<NodeHandle> = nodes.into_iter().collect();
    Some((doc, set))
}

fn data_root() -> PathBuf {
    ensure(Suite::Libxml2C14n).unwrap_or_else(|| PathBuf::from("/nonexistent-test-corpus/libxml2"))
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/c14n/data/conformance_libxml2_expected_failures.txt")
}

/// (C14n mode, include-comments) for a libxml2 mode directory.
fn mode_of(dir: &str) -> Option<(CanonicalizationMode, bool)> {
    match dir {
        "without-comments" => Some((CanonicalizationMode::InclusiveXml10, false)),
        "with-comments" => Some((CanonicalizationMode::InclusiveXml10, true)),
        "1-1-without-comments" => Some((CanonicalizationMode::InclusiveXml11, false)),
        // Exclusive cases in this corpus are all XPath-subset — handled by the subset skip below.
        "exc-without-comments" => Some((CanonicalizationMode::Exclusive, false)),
        _ => None,
    }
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

pub(super) fn libxml2_c14n_conformance() {
    run_suite(&data_root());
}

fn run_suite(root: &Path) {
    if !root.join("test/c14n").exists() {
        eprintln!(
            "SKIP: libxml2 c14n corpus unavailable (crates/exemel_test_corpus/corpus/libxml2 archive missing; Git LFS not pulled?)."
        );
        return;
    }
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut total = 0usize;

    for dir_entry in fs::read_dir(root.join("test/c14n")).unwrap() {
        let dir = dir_entry.unwrap().path();
        if !dir.is_dir() {
            continue;
        }
        let mode_name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let Some((mode, comments)) = mode_of(&mode_name) else {
            continue;
        };
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("xml") {
                continue;
            }
            let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
            let id = format!("{mode_name}/{stem}");
            // Subset (XPath node-set) cases: evaluate the `.xpath` selector and canonicalize only
            // the selected node-set. Exclusive-mode cases additionally read an optional `.ns` file
            // giving the `InclusiveNamespaces` PrefixList (whitespace-separated, `#default` allowed).
            let xpath_file = dir.join(format!("{stem}.xpath"));
            if xpath_file.exists() {
                let expected_path = root.join("result/c14n").join(&mode_name).join(&stem);
                let (Ok(expected), Ok(input), Ok(xpath_src)) = (
                    fs::read_to_string(&expected_path),
                    fs::read_to_string(&path),
                    fs::read_to_string(&xpath_file),
                ) else {
                    continue;
                };
                total += 1;
                let Some(node_set) = subset_node_set(&input, &xpath_src) else {
                    mismatches.insert(id);
                    continue;
                };
                let (doc, set) = node_set;
                let mut opts = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(comments)
                    .build();
                if mode == CanonicalizationMode::Exclusive
                    && let Ok(ns) = fs::read_to_string(dir.join(format!("{stem}.ns")))
                {
                    opts = CanonicalizationEngine::builder()
                        .mode(opts.mode())
                        .comments(opts.comments())
                        .inclusive_prefixes(ns.split_whitespace())
                        .build();
                }
                let actual = opts.collect_subset(&doc, &set);
                if actual != expected {
                    if env::var_os("EXEMEL_C14N_DEBUG").is_some() {
                        eprintln!(
                            "MISS(subset) {id}\n--- expected ---\n{expected}\n--- actual ---\n{actual}\n"
                        );
                    }
                    mismatches.insert(id);
                }
                continue;
            }
            let expected_path = root.join("result/c14n").join(&mode_name).join(&stem);
            let Ok(expected) = fs::read_to_string(&expected_path) else {
                continue;
            };
            let Ok(input) = fs::read_to_string(&path) else {
                continue;
            };
            total += 1;
            // Parse with a filesystem resolver so external parsed entities (e.g. example-5's
            // `world.txt`) are read from the case's directory, as libxml2 does. The resolver is
            // only consulted for documents that actually reference external entities.
            let base_dir = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            let mut handler = |request: LoadRequest<'_>| {
                match request {
                    LoadRequest::Resource(request) => {
                        match fs::read_to_string(base_dir.join(request.system_id())) {
                            Ok(text) => request.provide(text),
                            Err(_) => request.unavailable(),
                        }
                    }
                    #[cfg(feature = "xinclude")]
                    LoadRequest::Include(_) => panic!("unexpected inclusion"),
                    _ => panic!("unexpected future API variant"),
                }
                Ok(())
            };
            let parsed = {
                let load_options: &DocumentLoadOptions = &DocumentLoadOptions::default();
                Document::parse_with_options(
                    StringEventReader::from_str_with_options(
                        &input,
                        load_options.document_options().reader_options(),
                    ),
                    load_options,
                    Some(&mut handler),
                )
            };
            let Ok(doc) = parsed else {
                mismatches.insert(id);
                continue;
            };
            let opts = CanonicalizationEngine::builder()
                .mode(mode)
                .comments(comments)
                .build();
            let actual = opts.collect_document(&doc);
            if actual != expected {
                if env::var_os("EXEMEL_C14N_DEBUG").is_some() {
                    eprintln!(
                        "MISS {id}\n--- expected ---\n{expected}\n--- actual ---\n{actual}\n"
                    );
                }
                mismatches.insert(id);
            }
        }
    }

    assert!(total > 0, "libxml2 c14n corpus ran zero eligible cases");

    if env::var_os("EXEMEL_LIBXML2_C14N_BLESS").is_some() {
        let mut out = String::from(
            "# libxml2 c14n full-document cases exemel does not match byte-for-byte. Generated by\n\
             # `EXEMEL_LIBXML2_C14N_BLESS=1 cargo test -p exemel --all-features --test c14n_conformance conformance_libxml2::`.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} libxml2 c14n mismatches of {total} full-doc cases",
            mismatches.len()
        );
        return;
    }

    let allowed = load_expected_failures();
    let unexpected: Vec<&String> = mismatches.difference(&allowed).collect();
    let stale: Vec<&String> = allowed.difference(&mismatches).collect();
    println!(
        "libxml2 c14n conformance: {}/{total} full-doc cases match ({} known gaps)",
        total - mismatches.len(),
        allowed.len()
    );
    assert!(
        unexpected.is_empty(),
        "libxml2 c14n regressions ({}): {:?}",
        unexpected.len(),
        unexpected
    );
    assert!(
        stale.is_empty(),
        "stale libxml2 c14n expected failures: {stale:?}"
    );
}

#[test]
fn empty_existing_corpus_is_not_a_passing_conformance_run() {
    let root = crate::scratch_dir::ScratchDir::new();
    fs::create_dir_all(root.path().join("test/c14n")).unwrap();
    let failure = panic::catch_unwind(|| run_suite(root.path())).unwrap_err();
    let message = failure
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| failure.downcast_ref::<&str>().copied())
        .unwrap();
    assert!(message.contains("zero eligible cases"), "{message}");
}

use crate::c14n_collected::CollectCanonicalization as _;
