#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::collapsible_if,
    reason = "conformance test harness"
)]
//! W3C XML Conformance Test Suite runner.
//!
//! This drives the vendored, verbatim W3C suite (`crates/exemel_test_corpus/corpus/xmlconf/`, see
//! its `README.md`) against the streaming reader to give a measured baseline of
//! well-formedness conformance. It **dogfoods** the Exemel reader itself to parse the
//! suite's own catalog files, then runs the reader over every listed case.
//!
//! Since the reader is a strict, non-validating, well-formedness parser, expectations are:
//!
//! * `not-wf` cases must be rejected (the reader must yield an error),
//! * `valid` and `invalid` cases must be accepted (both are well-formed; validity is not
//!   checked by a non-validating parser),
//! * `error` cases are optional per the XML spec and are skipped.
//!
//! The reader is not expected to pass 100% today (external entities, DTD grammar
//! validation, and some encodings are not all handled). Rather than hide that, every
//! current mismatch is recorded in `tests/reader/data/conformance_expected_failures.txt`. The test
//! fails on a **regression** (a case mismatches that is not on that list) or on **any
//! panic** (the reader must always be graceful). It also fails when a listed case passes,
//! because a stale entry must be pruned. Regenerate the list (under `--all-features`) with:
//!
//! ```text
//! EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features --test reader_conformance conformance::
//! ```
//!
//! Every case is decoded by the production reader. The test-only decoder gives a second
//! opinion: when it rejects a case's bytes, the production reader must reject them with an
//! encoding error too, or the case counts as a panic.

use super::encoding;
use super::error_kind::ErrorKind;
use super::resource_reader::ResourceReader;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::Write;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use exemel::model::XmlEvent;
use exemel::model::{EventKind, QName, XmlName};
use exemel::stream::DtdPolicy;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::{EventReader, IoEventReader, StringEventReader};

/// Leaf catalog files (those that contain `<TEST>` elements), relative to the suite root.
/// The aggregator `xmlconf.xml` files pull these in via external entities and DTD
/// processing that a non-validating reader deliberately does not perform, so we enumerate
/// the leaf catalogs directly. This list is stable for the pinned `xmlts20130923` release.
const CATALOGS: &[&str] = &[
    "xmltest/xmltest.xml",
    "sun/sun-valid.xml",
    "sun/sun-invalid.xml",
    "sun/sun-not-wf.xml",
    "sun/sun-error.xml",
    "oasis/oasis.xml",
    "japanese/japanese.xml",
    "ibm/ibm_oasis_valid.xml",
    "ibm/ibm_oasis_invalid.xml",
    "ibm/ibm_oasis_not-wf.xml",
    "ibm/xml-1.1/ibm_valid.xml",
    "ibm/xml-1.1/ibm_invalid.xml",
    "ibm/xml-1.1/ibm_not-wf.xml",
    "eduni/errata-2e/errata2e.xml",
    "eduni/errata-3e/errata3e.xml",
    "eduni/errata-4e/errata4e.xml",
    "eduni/misc/ht-bh.xml",
    "eduni/namespaces/1.0/rmt-ns10.xml",
    "eduni/namespaces/1.1/rmt-ns11.xml",
    "eduni/namespaces/errata-1e/errata1e.xml",
    "eduni/xml-1.1/xml11.xml",
];

fn suite_root() -> Option<PathBuf> {
    exemel_test_corpus::ensure(exemel_test_corpus::Suite::Xmlconf)
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reader/data/conformance_expected_failures.txt")
}

/// A single test case extracted from a catalog.
struct Case {
    id: String,
    kind: String,
    /// True when the case does not apply to XML 1.0 fifth edition (the edition the reader
    /// implements) — i.e. an `EDITION` attribute is present and does not list edition `5`.
    non_edition5: bool,
    path: PathBuf,
    /// The expected canonical output (`OUTPUT`), when the catalog names one.
    output: Option<PathBuf>,
}

/// Parse a catalog file using `exemel-reader` and collect its `TEST` entries.
///
/// Several leaf catalogs (e.g. the Sun ones) are XML *fragments* — a bare sequence of
/// `<TEST>` elements with no single document root, since upstream includes them as
/// external entities inside an aggregator. We therefore strip any leading BOM/XML
/// declaration and wrap the body in a synthetic root so it is well-formed, then parse it
/// with our own reader.
fn parse_catalog(catalog_path: &Path, cases: &mut Vec<Case>) {
    let raw = fs::read(catalog_path)
        .unwrap_or_else(|e| std::panic!("read catalog {}: {e}", catalog_path.display()));
    let base_dir = catalog_path.parent().unwrap().to_path_buf();

    let text = String::from_utf8_lossy(&raw);
    let mut body = text.strip_prefix('\u{feff}').unwrap_or(&text).trim_start();
    if body.starts_with("<?xml") {
        if let Some(pos) = body.find("?>") {
            body = body[pos + 2..].trim_start();
        }
    }
    let wrapped = format!("<xmlconf-catalog>{body}</xmlconf-catalog>");

    let mut reader = StringEventReader::from_str(&wrapped);

    while let Some(ev) = reader.next_event() {
        let ev =
            ev.unwrap_or_else(|e| std::panic!("catalog event {}: {e:?}", catalog_path.display()));
        let EventKind::StartElement {
            name, attributes, ..
        } = ev.kind()
        else {
            continue;
        };
        if canonical_name(name) != "TEST" {
            continue;
        }

        let mut id = None;
        let mut kind = None;
        let mut uri = None;
        let mut edition = None;
        let mut output = None;
        for a in attributes {
            let value = a.value.to_owned();
            match canonical_name(a.name).as_str() {
                "ID" => id = Some(value),
                "TYPE" => kind = Some(value),
                "URI" => uri = Some(value),
                "EDITION" => edition = Some(value),
                "OUTPUT" => output = Some(value),
                _ => {}
            }
        }

        let (Some(id), Some(kind), Some(uri)) = (id, kind, uri) else {
            continue;
        };
        // The `EDITION` attribute lists the XML 1.0 editions a case applies to (space
        // separated). When present and not listing `5`, the case targets older editions
        // whose character/name classes differ, so it does not apply to this reader.
        let non_edition5 = edition
            .as_deref()
            .is_some_and(|e| !e.split_whitespace().any(|tok| tok == "5"));
        cases.push(Case {
            id,
            kind,
            non_edition5,
            path: base_dir.join(uri),
            output: output.map(|output| base_dir.join(output)),
        });
    }
}

/// Run the reader over `bytes`; return `true` iff the document parses with no error.
///
/// The byte reader detects and decodes each input's encoding before parsing.
fn parses_ok(bytes: &[u8], namespaces: bool, base_dir: &Path) -> bool {
    first_error_kind(bytes, namespaces, base_dir).is_none()
}

/// Parse `bytes` and return the [`ErrorKind`] of the first error the reader reports, or `None` if
/// the document (and any external entities/subsets read via the resolver) is well-formed. Shares the
/// setup with [`parses_ok`]; used by the negative-reason audit.
fn first_error_kind(bytes: &[u8], namespaces: bool, base_dir: &Path) -> Option<ErrorKind> {
    let kind =
        ResourceReader::validate_bytes(bytes, &conformance_options(namespaces), |_, system_id| {
            load_resource(base_dir, system_id)
        })
        .err()
        .as_ref()
        .map(ErrorKind::from);
    check_production_decoder(bytes, kind);
    kind
}

/// Conformance measures pure XML well-formedness, so raise the reader's DoS-guard limits
/// (name/text length, nesting) well above anything the suite exercises. The XML-1.0 suites
/// (xmltest/sun/oasis/ibm) test XML 1.0 where a colon is an ordinary name character, so
/// namespace processing is enabled only for the namespace suites. A filesystem resolver
/// reads external entities/subsets so their well-formedness is checked, as a fully
/// conformant processor that reads external entities would.
fn conformance_options(namespaces: bool) -> ReaderOptions {
    ReaderOptions::default()
        .with_max_name_len(usize::MAX)
        .with_max_text_len(usize::MAX)
        .with_max_depth(usize::MAX)
        .with_max_attributes_per_element(usize::MAX)
        .with_namespaces(namespaces)
}

/// Panic unless the production reader, which reported `kind`, rejects with an encoding
/// error every input that the test-only decoder rejects.
fn check_production_decoder(bytes: &[u8], kind: Option<ErrorKind>) {
    if encoding::decode(bytes).is_err() {
        assert_eq!(
            kind,
            Some(ErrorKind::InvalidEncoding),
            "the test decoder rejects these bytes"
        );
    }
}

/// Read and decode `system_id`, keeping a byte-order mark as a leading U+FEFF as
/// `ResourceRequest::provide` asks.
fn load_resource(base: &Path, system_id: &str) -> Option<String> {
    let candidate = base.join(system_id);
    let bytes = fs::read(&candidate).ok()?;
    let text = encoding::decode(&bytes).ok()?;
    let has_bom = [&[0xEF, 0xBB, 0xBF][..], &[0xFE, 0xFF], &[0xFF, 0xFE]]
        .iter()
        .any(|bom| bytes.starts_with(bom));
    Some(if has_bom {
        format!("\u{feff}{text}")
    } else {
        text.into_owned()
    })
}

/// Parse and validate `bytes` in `DtdPolicy::Validate` mode, resolving the external subset
/// and external entities from `base_dir`. Returns `true` iff the document is valid.
fn validates_ok(bytes: &[u8], base_dir: &Path, namespaces: bool) -> bool {
    let options = conformance_options(namespaces).with_dtd(DtdPolicy::Validate);
    let kind = ResourceReader::validate_bytes(bytes, &options, |_, system_id| {
        load_resource(base_dir, system_id)
    })
    .err()
    .as_ref()
    .map(ErrorKind::from);
    check_production_decoder(bytes, kind);
    kind.is_none()
}

fn load_expected_failures() -> BTreeSet<String> {
    let path = expected_failures_path();
    let Ok(text) = fs::read_to_string(&path) else {
        return BTreeSet::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect()
}

#[test]
fn w3c_xml_conformance() {
    let Some(root) = suite_root() else {
        eprintln!(
            "SKIP: W3C XML suite unavailable (crates/exemel_test_corpus/corpus/xmlconf not unpacked)."
        );
        return;
    };

    let mut cases = Vec::new();
    for catalog in CATALOGS {
        parse_catalog(&root.join(catalog), &mut cases);
    }
    assert!(cases.len() > 2000, "only found {} cases", cases.len());

    let mut executed: BTreeSet<String> = BTreeSet::new();
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut panicked: BTreeSet<String> = BTreeSet::new();
    let (mut skipped, mut missing) = (0_usize, 0_usize);

    for case in &cases {
        // `error` cases are optional per the XML spec.
        if case.kind == "error" {
            skipped += 1;
            continue;
        }
        // Cases that do not apply to XML 1.0 fifth edition (older character/name classes).
        if case.non_edition5 {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = fs::read(&case.path) else {
            missing += 1;
            continue;
        };

        executed.insert(case.id.clone());

        let expected_ok = matches!(case.kind.as_str(), "valid" | "invalid");
        let namespaces = case.path.to_string_lossy().contains("namespaces");
        let base_dir = case.path.parent().unwrap_or_else(|| Path::new("."));
        let result =
            panic::catch_unwind(AssertUnwindSafe(|| parses_ok(&bytes, namespaces, base_dir)));
        match result {
            Ok(actual_ok) => {
                if actual_ok != expected_ok {
                    mismatches.insert(case.id.clone());
                }
            }
            Err(_) => {
                panicked.insert(case.id.clone());
            }
        }
    }

    if env::var_os("EXEMEL_CONFORMANCE_BLESS").is_some() {
        write_expected_failures(&mismatches);
        println!(
            "blessed {} expected failures ({} cases, {} skipped, {} missing, {} panics)",
            mismatches.len(),
            cases.len(),
            skipped,
            missing,
            panicked.len()
        );
        assert!(panicked.is_empty(), "reader panicked on: {panicked:?}");
        return;
    }

    let allowed = load_expected_failures();
    let known: BTreeSet<_> = cases.iter().map(|case| &case.id).collect();
    assert!(
        allowed.iter().all(|id| known.contains(id)),
        "well-formedness expected failures name nonexistent corpus cases"
    );
    let unexpected_failures: Vec<&String> = mismatches.difference(&allowed).collect();
    let unexpected_passes: Vec<&String> = allowed
        .iter()
        .filter(|id| executed.contains(*id) && !mismatches.contains(*id))
        .collect();

    let passed = executed.len() - mismatches.len();
    println!(
        "W3C XML conformance: {passed}/{} executed passed ({} known failures, {skipped} skipped, {missing} missing)",
        executed.len(),
        allowed.len(),
    );
    assert!(
        panicked.is_empty(),
        "reader panicked (must always be graceful) or contradicted the test decoder on: {panicked:?}"
    );
    assert!(
        unexpected_failures.is_empty(),
        "conformance regressions (newly failing, not in expected-failures list): {unexpected_failures:?}"
    );
    // Asserted, not merely noted. An expected-failures list is a ratchet only if it is exact in
    // both directions: a stale entry describes nothing and stands as a pre-authorized exemption for
    // the next regression of that case, which would then be invisible.
    //
    // Only executed cases can count as unexpected passes.
    assert!(
        unexpected_passes.is_empty(),
        "expected-failures list is stale: {} executed case(s) now pass and must be pruned (re-bless): {unexpected_passes:?}",
        unexpected_passes.len(),
    );
}

fn write_expected_failures(ids: &BTreeSet<String>) {
    let mut out = String::from(
        "# W3C XML Conformance Test Suite — cases the non-validating reader does not yet\n\
     # satisfy. Generated by `EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features\n\
     # --test reader_conformance conformance::`. One test ID per line; shrinking this list is the goal.\n",
    );
    for id in ids {
        out.push_str(id);
        out.push('\n');
    }
    fs::write(expected_failures_path(), out).unwrap();
}

fn output_expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reader/data/conformance_output_expected_failures.txt")
}

/// A document rendered in the canonical form of the xmlconf `OUTPUT` files: James Clark's
/// canonical XML (`xmltest/canonxml.html`), with no XML declaration, DOCTYPE, or comments,
/// CDATA as text, sorted attributes, and every element as a start-end pair. An XML 1.1
/// document keeps its declaration and writes its restricted control characters as references.
#[derive(Default)]
struct Canonical {
    out: String,
    xml11: bool,
}

impl Canonical {
    fn push_data(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '&' => self.out.push_str("&amp;"),
                '<' => self.out.push_str("&lt;"),
                '>' => self.out.push_str("&gt;"),
                '"' => self.out.push_str("&quot;"),
                '\t' => self.out.push_str("&#9;"),
                '\n' => self.out.push_str("&#10;"),
                '\r' => self.out.push_str("&#13;"),
                '\u{1}'..='\u{1f}' | '\u{7f}'..='\u{9f}' if self.xml11 => {
                    write!(self.out, "&#{};", u32::from(c)).unwrap();
                }
                c => self.out.push(c),
            }
        }
    }

    fn push_name(&mut self, name: XmlName<'_>) {
        self.out.push_str(&canonical_name(name));
    }

    fn push_event(&mut self, event: &XmlEvent<'_, '_>) {
        match event.kind() {
            EventKind::StartDocument { declaration } => {
                if declaration.and_then(|d| d.version.as_deref()) == Some("1.1") {
                    self.xml11 = true;
                    self.out.push_str("<?xml version=\"1.1\"?>");
                }
            }
            EventKind::StartElement {
                name, attributes, ..
            } => {
                self.out.push('<');
                self.push_name(name);
                let mut sorted: Vec<(String, &str)> = attributes
                    .iter()
                    .map(|attribute| (canonical_name(attribute.name), attribute.value))
                    .collect();
                sorted.sort_unstable();
                for (name, value) in sorted {
                    self.out.push(' ');
                    self.out.push_str(&name);
                    self.out.push_str("=\"");
                    self.push_data(value);
                    self.out.push('"');
                }
                self.out.push('>');
            }
            EventKind::EndElement { name } => {
                self.out.push_str("</");
                self.push_name(name);
                self.out.push('>');
            }
            EventKind::Text(text) | EventKind::CData(text) => self.push_data(text),
            EventKind::ProcessingInstruction { target, data } => {
                self.out.push_str("<?");
                self.out.push_str(target);
                self.out.push(' ');
                self.out.push_str(data);
                self.out.push_str("?>");
            }
            // An unexpanded reference has no canonical form, so it can never match.
            EventKind::EntityReference(entity) => {
                self.out.push('&');
                self.out.push_str(entity);
                self.out.push(';');
            }
            EventKind::EndDocument | EventKind::Comment(_) | EventKind::Doctype(_) => {}
        }
    }
}

fn canonical_name(name: XmlName<'_>) -> String {
    QName {
        prefix: name.prefix,
        local: name.local,
    }
    .to_string()
}

/// Read `bytes` with the production byte decoder and render the document in canonical form.
///
/// The case's file name is the base URI, so system identifiers in nested entities
/// resolve relative to `base_dir` as they would relative to the file.
fn canonical_form(bytes: &[u8], path: &Path) -> exemel::Result<String> {
    let base_dir = path.parent().unwrap();
    let file_name = path.file_name().unwrap().to_str().unwrap();
    let mut reader = IoEventReader::from_reader_with_options(
        bytes,
        &conformance_options(false).with_dtd_processing_instructions(true),
    )
    .with_base_uri(file_name);
    let mut canonical = Canonical::default();
    while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
        match load_resource(base_dir, request.system_id()) {
            Some(text) => request.provide(text),
            None => request.unavailable(),
        }
        Ok(())
    }) {
        canonical.push_event(&event?);
    }
    Ok(canonical.out)
}

/// The document content of an `OUTPUT` file. The second canonical form writes the
/// processing instructions of the DTD, then a DOCTYPE that lists the notations. Events do
/// not carry notations, so that DOCTYPE is not compared.
fn expected_content(output: &str) -> String {
    let mut prolog = output;
    while prolog.starts_with("<?")
        && let Some(end) = prolog.find("?>")
    {
        prolog = &prolog[end + 2..];
    }
    let pis = &output[..output.len() - prolog.len()];
    match prolog
        .strip_prefix("<!DOCTYPE")
        .and_then(|doctype| doctype.split_once("]>\n"))
    {
        Some((_, content)) => format!("{pis}{content}"),
        None => output.to_owned(),
    }
}

/// Every well-formed case with an `OUTPUT` file must produce exactly that canonical output.
/// This is an independent oracle for content (entity replacement, attribute defaults and
/// normalization, character references) that the verdict-only tests above do not check.
/// Cases that differ today are listed in `conformance_output_expected_failures.txt`, which
/// `EXEMEL_CONFORMANCE_BLESS=1` regenerates; the list must be exact in both directions.
#[test]
fn w3c_xml_canonical_output() {
    let Some(root) = suite_root() else {
        eprintln!(
            "SKIP: W3C XML suite unavailable (crates/exemel_test_corpus/corpus/xmlconf not unpacked)."
        );
        return;
    };
    let mut cases = Vec::new();
    for catalog in CATALOGS {
        parse_catalog(&root.join(catalog), &mut cases);
    }

    let mut executed: BTreeSet<String> = BTreeSet::new();
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut panicked: BTreeSet<String> = BTreeSet::new();
    for case in &cases {
        let Some(output) = &case.output else {
            continue;
        };
        if case.non_edition5 || !matches!(case.kind.as_str(), "valid" | "invalid") {
            continue;
        }
        let (Ok(bytes), Ok(expected)) = (fs::read(&case.path), fs::read_to_string(output)) else {
            continue;
        };
        executed.insert(case.id.clone());
        match panic::catch_unwind(AssertUnwindSafe(|| canonical_form(&bytes, &case.path))) {
            Ok(Ok(actual)) if actual == expected_content(&expected) => {}
            Ok(_) => {
                mismatches.insert(case.id.clone());
            }
            Err(_) => {
                panicked.insert(case.id.clone());
            }
        }
    }
    assert!(
        executed.len() > 300,
        "only {} cases name an expected output",
        executed.len()
    );

    if env::var_os("EXEMEL_CONFORMANCE_BLESS").is_some() {
        let mut out = String::from(
            "# W3C xmlconf cases whose canonical output (`OUTPUT`) the reader does not yet\n\
         # reproduce. Generated by `EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features\n\
         # --test reader_conformance conformance::w3c_xml_canonical_output`. One test ID per line;\n\
         # shrinking this list is the goal.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(output_expected_failures_path(), out).unwrap();
        println!(
            "blessed {} canonical-output failures ({} executed)",
            mismatches.len(),
            executed.len()
        );
        assert!(panicked.is_empty(), "reader panicked on: {panicked:?}");
        return;
    }

    let allowed: BTreeSet<String> = fs::read_to_string(output_expected_failures_path())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect();
    let known: BTreeSet<_> = cases.iter().map(|case| &case.id).collect();
    assert!(
        allowed.iter().all(|id| known.contains(id)),
        "canonical-output expected failures name nonexistent corpus cases"
    );
    let unexpected_failures: Vec<&String> = mismatches.difference(&allowed).collect();
    let unexpected_passes: Vec<&String> = allowed
        .iter()
        .filter(|id| executed.contains(*id) && !mismatches.contains(*id))
        .collect();
    println!(
        "W3C XML canonical output: {}/{} executed matched ({} known failures)",
        executed.len() - mismatches.len(),
        executed.len(),
        allowed.len(),
    );
    assert!(
        panicked.is_empty(),
        "reader panicked or contradicted the test decoder on: {panicked:?}"
    );
    assert!(
        unexpected_failures.is_empty(),
        "canonical output regressions (not in the expected-failures list): {unexpected_failures:?}"
    );
    assert!(
        unexpected_passes.is_empty(),
        "canonical-output expected-failures list is stale; re-bless: {unexpected_passes:?}"
    );
}

fn validation_expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/reader/data/conformance_validation_expected_failures.txt")
}

fn load_validation_expected_failures() -> BTreeSet<String> {
    let Ok(text) = fs::read_to_string(validation_expected_failures_path()) else {
        return BTreeSet::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToOwned::to_owned)
        .collect()
}

/// Validating-mode conformance: `valid` cases must validate, `invalid` and `not-wf` cases
/// must be rejected. External subsets/entities are resolved from each case's directory.
#[test]
fn w3c_xml_validation() {
    let Some(root) = suite_root() else {
        eprintln!(
            "SKIP: W3C XML suite unavailable (crates/exemel_test_corpus/corpus/xmlconf not unpacked)."
        );
        return;
    };

    let mut cases = Vec::new();
    for catalog in CATALOGS {
        parse_catalog(&root.join(catalog), &mut cases);
    }

    let mut executed: BTreeSet<String> = BTreeSet::new();
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut panicked: BTreeSet<String> = BTreeSet::new();

    for case in &cases {
        if case.kind == "error" || case.non_edition5 {
            continue;
        }
        if !matches!(case.kind.as_str(), "valid" | "invalid" | "not-wf") {
            continue;
        }
        let Ok(bytes) = fs::read(&case.path) else {
            continue;
        };
        executed.insert(case.id.clone());
        let base = case.path.parent().unwrap().to_path_buf();
        let namespaces = case.path.to_string_lossy().contains("namespaces");
        let expected_ok = case.kind == "valid";
        let result =
            panic::catch_unwind(AssertUnwindSafe(|| validates_ok(&bytes, &base, namespaces)));
        match result {
            Ok(actual_ok) if actual_ok == expected_ok => {}
            Ok(_) => {
                mismatches.insert(case.id.clone());
            }
            Err(_) => {
                panicked.insert(case.id.clone());
            }
        }
    }

    if env::var_os("EXEMEL_VALIDATION_BLESS").is_some() {
        let mut out = String::from(
            "# W3C XML validating-mode cases the validating reader does not yet satisfy.\n\
         # Generated by EXEMEL_VALIDATION_BLESS=1. One test ID per line.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(validation_expected_failures_path(), out).unwrap();
        assert!(panicked.is_empty(), "validator panicked on: {panicked:?}");
        println!(
            "blessed {} validation failures ({} executed)",
            mismatches.len(),
            executed.len()
        );
        return;
    }

    let allowed = load_validation_expected_failures();
    let unexpected: Vec<&String> = mismatches.difference(&allowed).collect();
    let stale: Vec<&String> = allowed.difference(&mismatches).collect();
    let passed = executed.len() - mismatches.len();
    println!(
        "W3C XML validation: {passed}/{} executed correct ({} known gaps)",
        executed.len(),
        allowed.len(),
    );
    assert!(
        panicked.is_empty(),
        "validator must be graceful, panicked or contradicted the test decoder on: {panicked:?}"
    );
    assert!(
        unexpected.is_empty(),
        "validation regressions (not in baseline): {unexpected:?}"
    );
    assert!(
        stale.is_empty(),
        "stale validation expected failures: {stale:?}"
    );
}

/// The path of the blessed not-wf rejection-reason snapshot.
fn notwf_reasons_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reader/data/conformance_notwf_reasons.txt")
}

/// Audit the *cause* of every well-formedness rejection.
///
/// The main `w3c_xml_conformance` test only checks that each `not-wf` case is rejected; this test
/// additionally records **why** — the [`ErrorKind`] the reader reports — and enforces two
/// invariants so a refactor cannot silently reject a negative for the wrong reason:
///
/// 1. No `not-wf` case may be rejected for an *incidental* cause. The harness raises every `DoS`
///    guard to `usize::MAX`, so a resource-limit rejection (`EntityLimitExceeded`/
///    `DepthLimitExceeded`) — or a panic — means the reader failed for a reason unrelated to the
///    well-formedness violation under test.
/// 2. The per-case reason must match the blessed snapshot (`conformance_notwf_reasons.txt`), so a
///    change that flips a rejection to a different `ErrorKind` is surfaced for review. Re-bless with
///    `EXEMEL_CONFORMANCE_BLESS=1`.
#[test]
fn w3c_xml_notwf_reasons() {
    let Some(root) = suite_root() else {
        return; // suite not vendored/unpacked; skip cleanly (mirrors the other harnesses)
    };
    let mut cases = Vec::new();
    for catalog in CATALOGS {
        parse_catalog(&root.join(catalog), &mut cases);
    }

    let mut reasons: BTreeMap<String, String> = BTreeMap::new();
    let mut incidental: Vec<String> = Vec::new();
    for case in &cases {
        if case.kind != "not-wf" {
            continue;
        }
        if case.non_edition5 {
            continue;
        }
        let Ok(bytes) = fs::read(&case.path) else {
            continue;
        };
        let namespaces = case.path.to_string_lossy().contains("namespaces");
        let base_dir = case.path.parent().unwrap_or_else(|| Path::new("."));
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            first_error_kind(&bytes, namespaces, base_dir)
        }));
        match result {
            Ok(Some(kind)) => {
                if matches!(
                    kind,
                    ErrorKind::EntityLimitExceeded | ErrorKind::DepthLimitExceeded
                ) {
                    incidental.push(format!("{} [{kind:?}]", case.id));
                }
                reasons.insert(case.id.clone(), format!("{kind:?}"));
            }
            // A `not-wf` case the reader *accepts* is a well-formedness regression tracked by
            // `w3c_xml_conformance`; it has no rejection reason to record here.
            Ok(None) => {}
            Err(_) => incidental.push(format!("{} [panic]", case.id)),
        }
    }

    if env::var_os("EXEMEL_CONFORMANCE_BLESS").is_some() {
        let mut out = String::from(
            "# ErrorKind reported for each W3C xmlconf `not-wf` case (W-XML-2 negative-reason audit).\n\
         # Generated by `EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features \\\n\
         #   --test reader_conformance conformance::w3c_xml_notwf_reasons`. A diff here means a rejection changed cause.\n",
        );
        for (id, kind) in &reasons {
            out.push_str(id);
            out.push('\t');
            out.push_str(kind);
            out.push('\n');
        }
        fs::write(notwf_reasons_path(), out).unwrap();
        println!("blessed {} not-wf rejection reasons", reasons.len());
        assert!(
            incidental.is_empty(),
            "not-wf cases rejected for an incidental (non-well-formedness) cause: {incidental:?}"
        );
        return;
    }

    assert!(
        incidental.is_empty(),
        "not-wf cases rejected for an incidental (non-well-formedness) cause: {incidental:?}"
    );

    let blessed: BTreeMap<String, String> = fs::read_to_string(notwf_reasons_path())
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, kind)| (id.to_owned(), kind.to_owned()))
        .collect();
    assert!(
        !blessed.is_empty(),
        "no blessed not-wf reasons found at {} — run with EXEMEL_CONFORMANCE_BLESS=1",
        notwf_reasons_path().display()
    );

    let changed: Vec<String> = reasons
        .iter()
        .filter(|(id, kind)| blessed.get(*id).is_some_and(|b| b != *kind))
        .map(|(id, kind)| format!("{id}: {} -> {kind}", blessed[id]))
        .collect();
    println!(
        "W-XML-2 not-wf reason audit: {} cases, 0 incidental causes",
        reasons.len()
    );
    assert!(
        changed.is_empty(),
        "not-wf rejection reasons changed (re-bless if intended): {changed:?}"
    );
}
