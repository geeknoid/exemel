#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::doc_markdown,
    clippy::too_many_lines,
    clippy::assigning_clones,
    reason = "conformance test harness"
)]
//! OASIS XSLT/XPath Conformance Test Suite runner (Committee Draft "04", 2005).
//!
//! The suite (~5 MB, 3 173 catalog cases from the Xalan and Microsoft submissions) is fetched on
//! demand and git-ignored (OASIS IPR grants redistribution to OASIS only — unlike the MIT/W3C
//! material vendored under `crates/exemel_test_corpus/corpus/` — so it is not committed; see
//! `crates/exemel_test_corpus/corpus/oasis/README.md`):
//!
//! ```text
//! crates/exemel_test_corpus/corpus/oasis/fetch.sh
//! cargo test -p exemel --all-features --test xslt_conformance conformance_oasis::
//! ```
//!
//! `catalog.xml` groups `<test-case>`s under a per-submission `<major-path>`. Each case names a
//! principal stylesheet + data file (under `{major-path}/{file-path}/`) and, for `standard`
//! scenarios, a reference output (under `{major-path}/REF_OUT/{file-path}/`). We run every case
//! that supplies a stylesheet and data:
//!
//! * `operation="standard"` with `compare="XML"` — transform, then compare the result and the
//!   reference output by namespace-prefix-independent XML tree equality (falling back to
//!   whitespace-normalized strings only when a side is not parseable XML, e.g. text output).
//! * `operation="execution-error"` — the transform must fail.
//!
//! `HTML`/`manual` comparisons and missing or undecodable fixtures are counted as skipped,
//! not passes. The expected-failure list tracks unresolved mismatches, not accepted
//! deviations. Updating it requires fixture/specification review, never automatic blessing.
//! `EXEMEL_OASIS_REPORT` writes a JSON report containing every catalog occurrence and its
//! skip reason. `EXEMEL_OASIS_DIFF=expected` prints evidence for the pinned mismatches.
//! Principal files use their exact catalog paths first, then the same case-insensitive
//! resolver as supplemental resources. The skip branches explain the remaining CD "04"
//! cases. These are not permanent exclusions by case ID: the checks depend on file
//! availability, comparison mode and strict decoding.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::xslt_collected::CollectedResult;

#[path = "conformance_oasis/constructors.rs"]
mod constructors;
#[path = "conformance_oasis/encoding.rs"]
mod encoding;
#[path = "conformance_oasis/html.rs"]
mod html;
#[path = "conformance_oasis/literal_html.rs"]
mod literal_html;
#[path = "conformance_oasis/numbering.rs"]
mod numbering;
#[path = "conformance_oasis/projections.rs"]
mod projections;
#[path = "conformance_oasis/sorting.rs"]
mod sorting;
#[path = "conformance_oasis/whitespace.rs"]
mod whitespace;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use exemel::Error;
use exemel::ErrorCategory;
use exemel::compile::CompilationStep;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::{Document, DocumentLoadOptions, LoadRequest, NodeHandle};
use exemel::model::NodeKind;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::EventReader;
use exemel::stream::adapters::IoEventReader;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{
    CompilationError, Stylesheet, StylesheetForStreaming, StylesheetOptions, TransformationItem,
    TransformationItems, TransformationOptions,
};
use std::io;
use std::path;

static STREAMABLE_STYLESHEETS: AtomicUsize = AtomicUsize::new(0);
static STREAMED_CASES: AtomicUsize = AtomicUsize::new(0);

fn compile_streaming_case(
    document: Document,
    load: &dyn Fn(&str) -> exemel::Result<Option<Document>>,
) -> Option<StylesheetForStreaming> {
    let mut step = StylesheetForStreaming::compile(document);
    loop {
        step = match step {
            Ok(CompilationStep::Complete(sheet)) => return Some(sheet),
            Ok(CompilationStep::Document(request)) => {
                match load(request.location())
                    .expect("DOM stylesheet resources must remain readable")
                {
                    Some(document) => request.provide(document),
                    None => request.unavailable(),
                }
            }
            Err(CompilationError::Streaming(_)) => return None,
            Err(error) => panic!("a DOM-valid stylesheet failed streaming compilation: {error}"),
        };
    }
}

fn collect_streaming_items(
    items: TransformationItems<'_>,
    output: &mut Vec<u8>,
    messages: &mut Vec<String>,
) -> exemel::Result<()> {
    for item in items {
        match item? {
            TransformationItem::Output(mut bytes) => {
                bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            TransformationItem::Message(message) => messages.push(message),
            TransformationItem::Document(_) => {
                panic!("a streaming stylesheet requested a document")
            }
        }
    }
    Ok(())
}

fn check_streaming_case(
    id: &str,
    plan: &StylesheetForStreaming,
    source: &str,
    encoded: &[u8],
    expected: &CollectedResult,
) -> bool {
    let result = (|| {
        let mut output = Vec::new();
        let mut messages = Vec::new();
        let mut session = plan.transform_events(crate::xslt_collected::memory())?;
        let mut reader = StringEventReader::from_str(source);
        while let Some(event) = reader.next_event() {
            collect_streaming_items(session.push(&event?)?, &mut output, &mut messages)?;
        }
        session.finish()?;
        Ok::<_, Error>(CollectedResult {
            output: String::from_utf8(output).expect("XSLT serializes UTF-8"),
            messages,
        })
    })();
    let actual = match result {
        Ok(actual) => actual,
        Err(error) if error.category() == ErrorCategory::UnsupportedFeature => {
            return false;
        }
        Err(error) => panic!("{id} event transformation failed: {error}"),
    };
    assert_eq!(&actual, expected, "{id} events");
    for size in [7, 4096] {
        let mut output = Vec::new();
        let mut messages = Vec::new();
        let mut session = plan
            .transform_bytes(crate::xslt_collected::memory())
            .unwrap();
        for chunk in encoded.chunks(size) {
            collect_streaming_items(session.push(chunk).unwrap(), &mut output, &mut messages)
                .unwrap();
        }
        collect_streaming_items(session.finish().unwrap(), &mut output, &mut messages).unwrap();
        let actual = CollectedResult {
            output: String::from_utf8(output).expect("XSLT serializes UTF-8"),
            messages,
        };
        assert_eq!(&actual, expected, "{id} bytes={size}");
    }
    true
}

#[test]
fn streaming_parity_driver_accepts_the_record_subset_and_checks_exact_output() {
    let document = parse_case_document(super::support::streaming::SHEET, Path::new(".")).unwrap();
    let plan = compile_streaming_case(document.clone_deep().unwrap(), &|_| {
        panic!("the owned streaming control has no external stylesheet")
    })
    .expect("the record control must compile for streaming");
    let source = "<items><item id='7'><name>A&amp;B</name></item></items>";
    let expected = CollectedResult {
        output: String::from(
            "<results><entry fixed=\"yes\"><id>7</id><label>A&amp;B</label></entry></results>",
        ),
        messages: Vec::new(),
    };
    assert_eq!(
        super::support::transform_str(super::support::streaming::SHEET, source).unwrap(),
        expected.output
    );
    assert!(check_streaming_case(
        "owned-record-control",
        &plan,
        source,
        source.as_bytes(),
        &expected
    ));
}

fn oasis_root() -> PathBuf {
    // OASIS is fetched, not vendored (IPR; see crates/exemel_test_corpus/corpus/oasis/README.md). `ensure` returns the
    // fetched tree when present; otherwise a sentinel path so the harness skips cleanly.
    exemel_test_corpus::ensure(exemel_test_corpus::Suite::Oasis).map_or_else(
        || PathBuf::from("/nonexistent-test-corpus/oasis/testsuite/TESTS"),
        |p| p.join("testsuite/TESTS"),
    )
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/xslt/data/conformance_oasis_expected_failures.txt")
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

/// One catalog test case, with paths resolved relative to `oasis_root()`.
struct Case {
    id: String,
    dir: PathBuf,
    ref_dir: PathBuf,
    operation: String,
    stylesheet: Option<String>,
    data: Option<String>,
    output: Option<String>,
    compare: String,
}

/// Parse `catalog.xml` into the runnable cases.
fn collect_cases(root: &Path) -> Vec<Case> {
    let catalog = fs::read_to_string(root.join("catalog.xml")).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&catalog)).expect("parse catalog.xml");
    let suite = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .expect("test-suite root");

    let mut cases = Vec::new();
    for catalog_node in doc
        .child_elements(suite)
        .map(|element| element.as_node().handle())
    {
        if doc.local_name(catalog_node) != Some("test-catalog") {
            continue;
        }
        let mut major = String::new();
        for child in doc
            .child_elements(catalog_node)
            .map(|element| element.as_node().handle())
        {
            match doc.local_name(child) {
                Some("major-path") => major = doc.string_value(child).trim().to_owned(),
                Some("test-case") => {
                    if let Some(case) = parse_case(&doc, child, root, &major) {
                        cases.push(case);
                    }
                }
                _ => {}
            }
        }
    }
    cases
}

fn parse_case(doc: &Document, tc: NodeHandle, root: &Path, major: &str) -> Option<Case> {
    let id = doc
        .resolve(tc)
        .unwrap()
        .as_element()
        .unwrap()
        .attribute("id")
        .as_deref()?
        .to_owned();
    let mut file_path = String::new();
    let mut scenario = None;
    for child in doc
        .child_elements(tc)
        .map(|element| element.as_node().handle())
    {
        match doc.local_name(child) {
            Some("file-path") => file_path = doc.string_value(child).trim().to_owned(),
            Some("scenario") => scenario = Some(child),
            _ => {}
        }
    }
    let scenario = scenario?;
    let operation = doc
        .resolve(scenario)
        .unwrap()
        .as_element()
        .unwrap()
        .attribute("operation")
        .as_deref()
        .unwrap_or("standard")
        .to_owned();

    let mut stylesheet = None;
    let mut data = None;
    let mut output = None;
    let mut compare = String::from("XML");
    for f in doc
        .child_elements(scenario)
        .map(|element| element.as_node().handle())
    {
        match doc.local_name(f) {
            Some("input-file") => match doc
                .resolve(f)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute("role")
                .as_deref()
            {
                Some("principal-stylesheet") => {
                    stylesheet = Some(doc.string_value(f).trim().to_owned());
                }
                Some("principal-data") => data = Some(doc.string_value(f).trim().to_owned()),
                _ => {}
            },
            Some("output-file") => {
                output = Some(doc.string_value(f).trim().to_owned());
                if let Some(c) = doc
                    .resolve(f)
                    .unwrap()
                    .as_element()
                    .unwrap()
                    .attribute("compare")
                    .as_deref()
                {
                    compare = c.to_owned();
                }
            }
            _ => {}
        }
    }

    let base = root.join(major);
    Some(Case {
        id,
        dir: base.join(&file_path),
        ref_dir: base.join("REF_OUT").join(&file_path),
        operation,
        stylesheet,
        data,
        output,
        compare,
    })
}

/// Read a file as UTF-8, stripping a leading byte-order mark.
fn read_utf8(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let mut text = String::from_utf8(bytes).ok()?;
    if text.starts_with('\u{feff}') {
        text.remove(0);
    }
    Some(text)
}

/// Strip a `file:` URI scheme from an href, handling both the `file://host/path` authority form and
/// the opaque `file:relative/path` form (RFC 3986) the corpus uses (e.g. `file:fragments/imp27b.xsl`).
fn strip_file_scheme(href: &str) -> &str {
    href.strip_prefix("file://")
        .or_else(|| href.strip_prefix("file:"))
        .unwrap_or(href)
}

/// Resolve an `xsl:include`/`import`/`document()` href against a case directory.
fn resolve_href(dir: &Path, href: &str) -> PathBuf {
    dir.join(strip_file_scheme(href))
}

/// Resolve `rel` (a `/`-separated relative path) beneath `dir`, matching each path component
/// case-insensitively. The OASIS/MSFT corpus was authored on a case-insensitive filesystem, so a
/// few hrefs differ in case from the on-disk names (e.g. `TestInc/` vs `testinc/`); this recovers
/// them without weakening the offline retrieval-failure signal for genuinely absent targets.
fn resolve_ci(dir: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = dir.to_path_buf();
    for part in rel
        .split(['/', '\\'])
        .filter(|p| !p.is_empty() && *p != ".")
    {
        let mut found = None;
        for entry in fs::read_dir(&cur).ok()? {
            let entry = entry.ok()?;
            if entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(part)
            {
                found = Some(entry.path());
                break;
            }
        }
        cur = found?;
    }
    Some(cur)
}

fn principal_path(dir: &Path, rel: &str) -> PathBuf {
    let exact = dir.join(rel);
    if exact.try_exists().unwrap_or_else(|error| {
        panic!("cannot inspect principal file {}: {error}", exact.display())
    }) {
        exact
    } else {
        resolve_ci(dir, rel).unwrap_or(exact)
    }
}

#[test]
fn principal_paths_resolve_case_without_inventing_missing_files() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let expected = dir.join("xslt/conformance_oasis.rs");
    assert_eq!(principal_path(&dir, "xslt/conformance_oasis.rs"), expected);
    assert_eq!(
        fs::canonicalize(principal_path(&dir, "XSLT/CONFORMANCE_OASIS.RS")).unwrap(),
        fs::canonicalize(expected).unwrap()
    );
    let missing = "xslt/__missing_oasis_principal__.xsl";
    assert_eq!(principal_path(&dir, missing), dir.join(missing));
}

/// Whitespace comparison for non-document output (HTML / `method="text"`): ignore inter-tag
/// indentation whitespace (impl-defined for the HTML output method, XSLT 1.0 §16.2) and trailing
/// whitespace, but keep whitespace inside text (e.g. script/style bodies, text output).
fn ws_equal(a: &str, b: &str) -> bool {
    let norm = |s: &str| collapse_indent(&s.replace("\r\n", "\n")).trim().to_owned();
    norm(a) == norm(b)
}

/// Strip a leading BOM, a leading XML declaration, and surrounding whitespace.
fn prep(s: &str) -> String {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s).trim_start();
    without_xml_declaration(s).trim().to_owned()
}

fn local_file_uri(path: &Path) -> String {
    let path = path::absolute(path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/");
    let escaped: String = path
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect();
    format!(
        "file://{}{escaped}",
        if escaped.starts_with('/') { "" } else { "/" }
    )
}

fn without_xml_declaration(s: &str) -> &str {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    s.strip_prefix("<?xml")
        .filter(|declaration| declaration.starts_with([' ', '\t', '\r', '\n']))
        .and_then(|declaration| declaration.split_once("?>"))
        .map_or(s, |(_, content)| content)
}

/// Collapse whitespace-only runs *between* tags (`>` … `<`) to nothing. XSLT 1.0 §16.1 makes the
/// whitespace added by `indent="yes"` implementation-defined, so it must not count as a difference.
/// Whitespace inside mixed text (e.g. `>Hello <b`) is untouched because such a run is not bounded
/// by `>` on its left.
fn collapse_indent(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        out.push(c);
        if c == '>' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && chars[j] == '<' {
                i = j; // drop the whitespace run; the next iteration pushes '<'
                continue;
            }
        }
        i += 1;
    }
    out
}

fn same_node(a: roxmltree::Node<'_, '_>, b: roxmltree::Node<'_, '_>) -> bool {
    if a.node_type() != b.node_type() {
        return false;
    }
    if a.is_element() && a.tag_name() != b.tag_name() {
        return false;
    }
    if (a.is_text() || a.is_comment()) && a.text() != b.text() {
        return false;
    }
    if a.pi().map(|pi| (pi.target, pi.value)) != b.pi().map(|pi| (pi.target, pi.value)) {
        return false;
    }
    if a.is_element() {
        let an: BTreeSet<_> = a
            .namespaces()
            .map(roxmltree::Namespace::uri)
            .filter(|uri| !uri.is_empty())
            .collect();
        let bn: BTreeSet<_> = b
            .namespaces()
            .map(roxmltree::Namespace::uri)
            .filter(|uri| !uri.is_empty())
            .collect();
        if an != bn {
            return false;
        }
        let mut aa: Vec<_> = a
            .attributes()
            .map(|attribute| (attribute.namespace(), attribute.name(), attribute.value()))
            .collect();
        let mut ba: Vec<_> = b
            .attributes()
            .map(|attribute| (attribute.namespace(), attribute.name(), attribute.value()))
            .collect();
        aa.sort_unstable();
        ba.sort_unstable();
        if aa != ba {
            return false;
        }
    }
    true
}

fn same_infoset(a: roxmltree::Node<'_, '_>, b: roxmltree::Node<'_, '_>) -> bool {
    let ac: Vec<_> = a.children().collect();
    let bc: Vec<_> = b.children().collect();
    same_node(a, b)
        && ac.len() == bc.len()
        && ac.into_iter().zip(bc).all(|(an, bn)| same_infoset(an, bn))
}

fn same_output_infoset(
    a: roxmltree::Node<'_, '_>,
    b: roxmltree::Node<'_, '_>,
    indent: bool,
) -> bool {
    fn children<'a, 'input>(
        node: roxmltree::Node<'a, 'input>,
        indent: bool,
    ) -> Vec<roxmltree::Node<'a, 'input>> {
        let preserve = node.ancestors().find_map(|ancestor| {
            ancestor.attribute(("http://www.w3.org/XML/1998/namespace", "space"))
        }) == Some("preserve");
        let element_only = node.children().any(|child| child.is_element())
            && node
                .children()
                .all(|child| !child.is_text() || child.text().unwrap_or("").trim().is_empty());
        node.children()
            .filter(|child| {
                preserve
                    || !(indent || element_only)
                    || !child.is_text()
                    || !child.text().unwrap_or("").trim().is_empty()
            })
            .collect()
    }
    let ac = children(a, indent);
    let bc = children(b, indent);
    same_node(a, b)
        && ac.len() == bc.len()
        && ac
            .into_iter()
            .zip(bc)
            .all(|(an, bn)| same_output_infoset(an, bn, indent))
}

type DoctypeTokens = Vec<(bool, String)>;

fn doctype_tokens(text: &str) -> Option<DoctypeTokens> {
    let mut tokens = Vec::new();
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character.is_whitespace() {
            continue;
        }
        let quoted = matches!(character, '\'' | '"');
        let mut token = String::new();
        if quoted {
            loop {
                let next = characters.next()?;
                if next == character {
                    break;
                }
                token.push(next);
            }
        } else {
            token.push(character);
            while characters
                .peek()
                .is_some_and(|next| !next.is_whitespace() && !matches!(next, '\'' | '"'))
            {
                token.push(characters.next()?);
            }
        }
        tokens.push((quoted, token));
    }
    Some(tokens)
}

fn doctypes(text: &str) -> Option<Vec<DoctypeTokens>> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut doctypes = Vec::new();
    loop {
        match reader.read_event().ok()? {
            quick_xml::events::Event::DocType(declaration) => {
                doctypes.push(doctype_tokens(declaration.as_ref())?);
            }
            quick_xml::events::Event::Eof => return Some(doctypes),
            _ => {}
        }
    }
}

fn parse_independent(text: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..roxmltree::ParsingOptions::default()
        },
    )
}

#[derive(Debug, PartialEq, Eq)]
enum ReferenceToken {
    Start {
        name: (String, String),
        attributes: Vec<(String, String, String)>,
        namespaces: BTreeSet<String>,
    },
    End,
    Text(String),
    Comment(String),
    Instruction(String, Option<String>),
}

fn xml_reference_tokens(input: &str) -> Option<Vec<ReferenceToken>> {
    use quick_xml::{events::Event, name::ResolveResult};

    fn namespace(result: &ResolveResult<'_>) -> Option<String> {
        match result {
            ResolveResult::Unbound => Some(String::new()),
            ResolveResult::Bound(uri) => quick_xml::escape::unescape(uri.as_ref())
                .ok()
                .map(Cow::into_owned),
            ResolveResult::Unknown(_) => None,
        }
    }

    let mut parser = quick_xml::NsReader::from_str(input);
    parser.config_mut().expand_empty_elements = true;
    let mut tokens = Vec::new();
    loop {
        let token = match parser.read_event().ok()? {
            Event::Start(start) => {
                let resolver = parser.resolver();
                let (uri, local) = resolver.resolve_element(start.name());
                let name = (namespace(&uri)?, local.as_ref().to_string());
                let mut attributes = Vec::new();
                for attribute in start.attributes() {
                    let attribute = attribute.ok()?;
                    if attribute.key.as_namespace_binding().is_some() {
                        continue;
                    }
                    let (uri, local) = resolver.resolve_attribute(attribute.key);
                    attributes.push((
                        namespace(&uri)?,
                        local.as_ref().to_string(),
                        attribute
                            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                            .ok()?
                            .into_owned(),
                    ));
                }
                attributes.sort_unstable();
                ReferenceToken::Start {
                    name,
                    attributes,
                    namespaces: resolver
                        .bindings()
                        .map(|(_, uri)| {
                            quick_xml::escape::unescape(uri.as_ref())
                                .ok()
                                .map(Cow::into_owned)
                        })
                        .collect::<Option<_>>()?,
                }
            }
            Event::End(_) => ReferenceToken::End,
            Event::Text(text) => ReferenceToken::Text(
                quick_xml::escape::unescape(text.as_ref())
                    .ok()?
                    .into_owned(),
            ),
            Event::CData(text) => ReferenceToken::Text(text.as_ref().to_string()),
            Event::GeneralRef(reference) => ReferenceToken::Text(
                quick_xml::escape::unescape(&format!("&{};", reference.as_ref()))
                    .ok()?
                    .into_owned(),
            ),
            Event::Comment(text) => ReferenceToken::Comment(text.as_ref().to_string()),
            Event::PI(instruction) => {
                let data = instruction.content().trim_start();
                ReferenceToken::Instruction(
                    instruction.target().to_string(),
                    (!data.is_empty()).then(|| data.to_string()),
                )
            }
            Event::Eof => break,
            Event::Decl(_) | Event::DocType(_) => continue,
            Event::Empty(_) => unreachable!("empty elements are expanded"),
        };
        if let ReferenceToken::Text(text) = &token
            && let Some(ReferenceToken::Text(previous)) = tokens.last_mut()
        {
            previous.push_str(text);
        } else {
            tokens.push(token);
        }
    }
    Some(tokens)
}

/// Compare a transform result against a reference output.
///
/// Compare XML trees by expanded names so serializer-chosen namespace prefixes do not affect
/// results. Fall back to whitespace-normalized strings only for non-XML output.
fn output_equal(actual: &str, expected: &str) -> bool {
    output_equal_with_indentation(actual, expected, false)
}

fn output_equal_with_indentation(actual: &str, expected: &str, indent: bool) -> bool {
    let a = prep(actual).replace("\r\n", "\n").replace('\r', "\n");
    let e = prep(expected).replace("\r\n", "\n").replace('\r', "\n");
    if a.contains('<') && e.contains('<') {
        let declarations = doctypes(&a);
        if declarations != doctypes(&e) {
            return false;
        }
        let wrapped_a = format!("<exemel-oasis-wrap>{a}</exemel-oasis-wrap>");
        let wrapped_e = format!("<exemel-oasis-wrap>{e}</exemel-oasis-wrap>");
        let has_doctype = declarations.as_ref().is_some_and(|items| !items.is_empty());
        let ad = parse_independent(if has_doctype { &a } else { &wrapped_a });
        let ed = parse_independent(if has_doctype { &e } else { &wrapped_e });
        if let (Ok(ad), Ok(ed)) = (ad, ed) {
            return same_output_infoset(ad.root(), ed.root(), indent);
        }
        // roxmltree rejects xml-prefixed element names even with an explicit xml binding.
        if let (Some(actual), Some(expected)) = (xml_reference_tokens(&a), xml_reference_tokens(&e))
        {
            return actual == expected;
        }
    }
    ws_equal(&a, &e)
}

#[test]
fn output_comparison_uses_expanded_names_and_attribute_values() {
    assert!(output_equal(
        r#"<a xmlns:p="urn:test" p:key="one"><p:b/></a>"#,
        r#"<a xmlns:q="urn:test" q:key="one"><q:b/></a>"#
    ));
    assert!(!output_equal(
        r#"<a xmlns:p="urn:test" p:key="one"/>"#,
        r#"<a xmlns:q="urn:test" q:key="two"/>"#
    ));
    assert!(!output_equal(
        r#"<a xmlns:p="urn:a"><p:b/></a>"#,
        r#"<a xmlns:p="urn:b"><p:b/></a>"#
    ));
    assert!(!output_equal(
        r#"<a xmlns:p="urn:a"><p:b/></a>"#,
        r#"<a xmlns:p="urn:a" xmlns:extra="urn:extra"><p:b/></a>"#
    ));
    assert!(!output_equal("<a><?one x?></a>", "<a><?two x?></a>"));
    assert!(output_equal(
        r#"<!DOCTYPE out SYSTEM "unavailable.dtd"><out/>"#,
        "<!DOCTYPE out SYSTEM \"unavailable.dtd\">\n<out></out>"
    ));
    assert!(!output_equal("<!DOCTYPE a><a/>", "<a/>"));
    assert!(!output_equal(
        "<!DOCTYPE a SYSTEM 'one'><a/>",
        "<!DOCTYPE a SYSTEM 'two'><a/>"
    ));
    assert!(!output_equal("<a><!--one--></a>", "<a><!--two--></a>"));
    assert!(!output_equal(
        "<?xml-stylesheet href='one'?><a/>",
        "<?xml-stylesheet href='two'?><a/>"
    ));
    assert!(!output_equal("<a> </a>", "<a/>"));
    assert!(!output_equal("<a>\n</a>", "<a/>"));
    assert!(output_equal_with_indentation("<a>\n</a>", "<a/>", true));
    assert!(!output_equal_with_indentation(
        "<a xml:space=\"preserve\">\n</a>",
        "<a xml:space=\"preserve\"/>",
        true
    ));
    assert!(output_equal("<a><b/></a>", "<a>\n  <b/>\n</a>"));
    assert!(output_equal(
        "<a><?pi one\ntwo?></a>",
        "<a><?pi one\r\ntwo?></a>"
    ));
    assert!(!output_equal(
        r#"<a xml:space="preserve"><b/></a>"#,
        "<a xml:space=\"preserve\"> <b/></a>"
    ));
    assert!(
        output_equal(
            "<html><xml:space></xml:space></html>",
            "<html><xml:space/></html>"
        ),
        "reference tokens: {:?}; {:?}",
        xml_reference_tokens("<html><xml:space></xml:space></html>"),
        xml_reference_tokens("<html><xml:space/></html>")
    );
    assert!(!output_equal(
        "<html><xml:space> </xml:space></html>",
        "<html><xml:space/></html>"
    ));
}

fn load_case_resource(dir: &Path, system_id: &str) -> Option<String> {
    if let Some(text) = read_utf8(&resolve_href(dir, system_id)) {
        return Some(text);
    }
    if (system_id.contains("://") || system_id.starts_with("\\\\"))
        && let Some(base) = system_id.rsplit(['/', '\\']).next()
        && !base.is_empty()
        && let Some(text) = read_utf8(&dir.join(base))
    {
        return Some(text);
    }
    resolve_ci(dir, strip_file_scheme(system_id))
        .as_deref()
        .and_then(read_utf8)
}

fn parse_case_document(input: &str, dir: &Path) -> exemel::Result<Document> {
    let options = DocumentLoadOptions::default();
    parse_case_reader(
        StringEventReader::from_str_with_options(
            input,
            options.document_options().reader_options(),
        ),
        &options,
        dir,
    )
}

fn output_attribute(document: &Document, name: &str) -> Option<String> {
    let root = document.document_element_handle()?.as_node();
    document
        .child_elements(root)
        .filter_map(|child| {
            let handle = child.as_node().handle();
            if document.local_name(handle) != Some("output")
                || document.namespace_uri(handle) != Some("http://www.w3.org/1999/XSL/Transform")
            {
                return None;
            }
            document
                .resolve(handle)
                .expect("stylesheet child")
                .as_element()?
                .attribute(name)
                .map(Cow::into_owned)
        })
        .last()
}

fn parse_case_file(path: &Path, dir: &Path) -> exemel::Result<Document> {
    // The trusted include corpus contains long tokens replayed across I/O buffers.
    let options = DocumentLoadOptions::default().with_document_options(
        DocumentOptions::default().with_reader_options(
            ReaderOptions::default().with_max_incremental_work(512 * 1024 * 1024),
        ),
    );
    parse_case_reader(
        IoEventReader::from_file_with_options(path, options.document_options().reader_options())?,
        &options,
        dir,
    )
}

fn parse_case_reader<'input>(
    reader: impl EventReader<'input>,
    options: &DocumentLoadOptions,
    dir: &Path,
) -> exemel::Result<Document> {
    let mut handler = |request: LoadRequest<'_>| {
        match request {
            LoadRequest::Resource(request) => match load_case_resource(dir, request.system_id()) {
                Some(text) => request.provide(text),
                None => request.unavailable(),
            },
            #[cfg(feature = "xinclude")]
            LoadRequest::Include(_) => panic!("unexpected inclusion"),
            _ => panic!("unexpected document load request"),
        }
        Ok(())
    };
    Document::parse_with_options(reader, options, Some(&mut handler))
}

enum Verdict {
    Pass,
    Fail,
    Skip(&'static str),
}

fn show_diff(case: &Case) -> bool {
    env::var("EXEMEL_OASIS_DIFF").is_ok_and(|filter| {
        if filter == "expected" {
            load_expected_failures().contains(&case.id)
        } else {
            !filter.is_empty() && case.id.contains(&filter)
        }
    })
}

fn run_case(case: &Case) -> Verdict {
    let (Some(sh), Some(dt)) = (&case.stylesheet, &case.data) else {
        return Verdict::Skip("catalog lacks principal stylesheet or data");
    };
    let sheet_path = principal_path(&case.dir, sh);
    let sheet_bytes = match fs::read(&sheet_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Both exact and case-insensitive lookup failed. A genuinely absent
            // principal stylesheet remains a skip, not an expected XSLT error.
            return Verdict::Skip("principal stylesheet file is missing");
        }
        Err(error) => panic!("{}: cannot read principal stylesheet: {error}", case.id),
    };
    let data_path = principal_path(&case.dir, dt);
    let data_bytes = match fs::read(&data_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // Template_ApplyTemplateWithDuplicateParameter and
            // Template_CallTemplateWithDuplicateParameter instead name IDontExist.xml;
            // no source is supplied under that name. Their catalog expects duplicate
            // xsl:with-param errors, but this data-file gate precedes compilation.
            // A missing placeholder must not count as the specified parameter error.
            return Verdict::Skip("principal data file is missing");
        }
        Err(error) => panic!("{}: cannot read principal data: {error}", case.id),
    };

    let dir = &case.dir;
    // The MSFT cases reference their supplemental stylesheets through the original test-server
    // URLs (e.g. `http://webxtest/testcases/91150a.xsl`); the suite ships those targets locally in
    // the case directory. For an absolute-URL href whose literal join does not exist, fall back to
    // the basename in the case directory so the offline mirror resolves (relative hrefs are
    // unaffected, so genuinely missing/self-including targets still fail to retrieve).
    let resolve_file = |href: &str| -> Option<PathBuf> {
        if case.id == "Import__91166"
            && href == "https://roswell.dns.microsoft.com/security/xslt/91165a.xsl"
        {
            // This execution-error fixture must not bind its secure URI to
            // the unrelated same-basename offline stylesheet.
            return None;
        }
        if case.id == "Variables_UseDocumentFnToReturnRootNode"
            && href
                == r"\\\\webxtest\\managedshadow\\managed_b2\\testdata\\xslt\\element\\xslt_element_NSShared.xml"
        {
            let path = dir.parent()?.join("Elements/xslt_element_NSShared.xml");
            return path.is_file().then_some(path);
        }
        if case.id == "Import__91158"
            && href == "http://webxtest/msxml/msxml40/tests/xslt/import/91158.asp"
        {
            // The shipped ASP fixture supplies this redirect. Reproduce its
            // resource binding offline; do not parse executable ASP as XML.
            let redirect = read_utf8(&dir.join("91158.asp"))?;
            assert_eq!(
                redirect.split_whitespace().collect::<Vec<_>>(),
                ["<%", "Response.Redirect", "\"91158a.xsl\"", "%>"]
            );
            return Some(dir.join("91158a.xsl"));
        }
        let path = resolve_href(dir, href);
        if path.is_file() {
            return Some(path);
        }
        if (href.contains("://") || href.starts_with("\\\\"))
            && let Some(base) = href.rsplit(['/', '\\']).next()
            && !base.is_empty()
            && dir.join(base).is_file()
        {
            return Some(dir.join(base));
        }
        // Final fallback: case-insensitive component match for the Windows-authored corpus.
        let rel = strip_file_scheme(href);
        resolve_ci(dir, rel)
    };
    let resolver = |href: &str| resolve_file(href).as_deref().and_then(read_utf8);
    let stylesheet_options = StylesheetOptions::new();
    let stylesheet_document = parse_case_file(&sheet_path, dir);
    let reference_encoding = match &stylesheet_document {
        Ok(document) => output_attribute(document, "encoding"),
        Err(_) => None,
    };
    let reference_indent = stylesheet_document
        .as_ref()
        .ok()
        .and_then(|document| output_attribute(document, "indent"));
    let reference_method = stylesheet_document
        .as_ref()
        .ok()
        .and_then(|document| output_attribute(document, "method"));
    let options = TransformationOptions::new().without_work_limit();
    let load_document = |location: &str| {
        resolve_file(location)
            .map(|path| parse_case_file(&path, dir))
            .transpose()
    };
    let transform_document = |document| {
        let compiled = super::support::finish_parsed_compilation(
            Stylesheet::compile_with_options(document, stylesheet_options.clone())
                .map_err(super::support::compilation_error)?,
            &load_document,
        )?;
        let source = parse_case_file(&data_path, dir)?;
        super::support::finish_parsed_documents(
            compiled.transform_with_options(
                &source,
                options.clone(),
                crate::xslt_collected::memory(),
            ),
            &load_document,
        )
    };
    let streaming_document = stylesheet_document.as_ref().ok().map(|document| {
        document
            .clone_deep()
            .expect("copy stylesheet for streaming compilation")
    });
    let result = stylesheet_document.and_then(transform_document);
    if let Some(directory) = env::var_os("EXEMEL_OASIS_CAPTURE")
        && (load_expected_failures().contains(&case.id)
            || env::var("EXEMEL_OASIS_CASE")
                .is_ok_and(|ids| ids.split(',').any(|id| id == case.id)))
    {
        let directory = PathBuf::from(directory);
        fs::create_dir_all(&directory).expect("create OASIS diagnostic directory");
        fs::write(
            directory.join(format!("{}.json", case.id)),
            serde_json::to_vec(&serde_json::json!({
                "id": case.id,
                "output": result.as_ref().ok().map(CollectedResult::output),
                "error": result.as_ref().err().map(ToString::to_string),
            }))
            .expect("encode OASIS diagnostics"),
        )
        .expect("write OASIS diagnostics");
    }
    let (sheet_xml, data_xml) = match (
        encoding::decode(&sheet_bytes, None),
        encoding::decode(&data_bytes, None),
    ) {
        (Ok(sheet), Ok(data)) => (sheet, data),
        (Err(error), _) | (_, Err(error)) => {
            eprintln!(
                "{}: fixture inspection failed: {error}; engine result: {result:?}",
                case.id
            );
            return if case.operation == "execution-error" && result.is_err() {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
    };
    let transform_fixture = |xml: &str| parse_case_document(xml, dir).and_then(transform_document);
    if case.operation == "standard"
        && let Ok(expected) = &result
        && let Some(document) = streaming_document
        && let Some(plan) = compile_streaming_case(document, &load_document)
    {
        STREAMABLE_STYLESHEETS.fetch_add(1, Ordering::Relaxed);
        if check_streaming_case(&case.id, &plan, &data_xml, &data_bytes, expected) {
            STREAMED_CASES.fetch_add(1, Ordering::Relaxed);
        }
    }

    let invalid_media_type = match case.id.as_str() {
        "BVTs_bvt063" => Some("a little of this, a little of that"),
        "BVTs_bvt067" => Some("text and html"),
        "Output__84018" => Some(""),
        _ => None,
    };
    if let Some(media_type) = invalid_media_type {
        // XSLT 1.0 section 16 requires a MIME media type, not these legacy fixture values.
        assert!(sheet_xml.contains(&format!("media-type=\"{media_type}\"")));
        return if result.as_ref().is_err_and(|error| {
            error.context() == Some("xsl:output media-type must be a valid MIME type/subtype")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }

    if case.id == "Import__91166" {
        assert_eq!(case.operation, "execution-error");
        assert!(
            sheet_xml
                .contains(r#"href = "https://roswell.dns.microsoft.com/security/xslt/91165a.xsl""#)
        );
        return if result.as_ref().is_err_and(|error| {
            error.context()
                == Some("xsl:import/include target could not be retrieved: https://roswell.dns.microsoft.com/security/xslt/91165a.xsl")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Number__91026" {
        // §7.7 declares grouping-separator as char, including computed values.
        assert!(sheet_xml.contains("grouping-separator=\"{concat($grouping-separator, '.')}\""));
        return if result.as_ref().is_err_and(|error| {
            error
                .to_string()
                .contains("xsl:number grouping-separator must be a single character")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }

    if case.id == "XSLTFunctions_DocumentFunctionWithAbsoluteArgument" {
        // Erratum E14 to §12.1: the URI has no scheme and the second
        // argument selects no node. Required recovery returns an empty
        // node-set; a Windows share is not an absolute URI with a scheme.
        assert!(sheet_xml.contains(", unk)"));
        assert!(!data_xml.contains("<unk"));
        return if result
            .as_ref()
            .is_ok_and(|tr| output_equal(tr.output(), "<abs-url/>"))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "idkey_idkey43" | "match_match14") {
        // §5.3 prohibits VariableReference in match, despite these Xalan
        // fixtures' comments and positive reference outputs.
        assert!(sheet_xml.contains("$major") || sheet_xml.contains("$screen"));
        return if result.as_ref().is_err_and(|error| {
            error.context() == Some("xsl:template match must not contain a variable reference")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    let number_format_reference = match case.id.as_str() {
        "FormatNumber_DecimalFormatSameCharForDecimalAndGrpSep" | "numberformat_numberformat25" => {
            Some((
                "format-number(931.4857,'###!###!###')",
                Some(r#"decimal-separator="!" grouping-separator="!""#),
                "<out>931!4857</out>",
            ))
        }
        "FormatNumber_DecimalFormatZeroDigit" => Some((
            "format-number(0,'0000')",
            Some(r#"zero-digit="a""#),
            "<out>0000a</out>",
        )),
        "FormatNumber_DecimalFormatZeroDigit1" => Some((
            "format-number(0123,'0000')",
            Some(r#"zero-digit="a""#),
            "<out>0000bcd</out>",
        )),
        "FormatNumber_DecimalFormatZeroDigit2" => Some((
            "format-number(0123456789,'0000000000')",
            Some(r#"zero-digit="a""#),
            "<out>0000000000bcdefghij</out>",
        )),
        "FormatNumber_FormatNumber_SemiColonDelimitsToWhitespace"
        | "FormatNumber_ValueOf_FormatNumberWithoutPositiveNumberFormatPattern" => {
            Some(("format-number(123456, '#0;')", None, "<test>123456</test>"))
        }
        _ => None,
    };
    if let Some((expression, declaration, expected)) = number_format_reference {
        // Case-specific libxslt 1.1.45 results, not a blanket acceptance of successful output.
        // Versions, fixture hashes and diagnostics are in conformance_oasis_adjudication.json.
        assert!(sheet_xml.contains(expression));
        if let Some(declaration) = declaration {
            assert!(sheet_xml.contains(declaration));
        }
        return if result
            .as_ref()
            .is_ok_and(|tr| output_equal(tr.output(), expected))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    let exact_content = match case.id.as_str() {
        // §5.2 expanded names differ: {http://test}a cannot match {test}a.
        // §5.8 therefore emits only the source element's single LF text node.
        "namespace_namespace32" | "namespace_namespace34" => {
            assert!(sheet_xml.contains("xmlns:tst=\"http://test\""));
            assert!(data_xml.contains("xmlns=\"test\""));
            Some("\n")
        }
        // Erratum E24 to §7.7 requires string(number), not the original
        // nonnumeric lexical value, and bypasses numbering-format affixes.
        "Number_NaNOrInvalidValue" => Some("<foo>NaN ; \n\t    0.42</foo>"),
        "Number_ValueAsNodesetTest1" | "Number_ValueAsEmptyNodeset" => {
            Some("<out>\n  NaNaaaNaNbbbNaNcccNaNdddNaNeeeNaNfffNaNggg\n</out>")
        }
        _ => None,
    };
    if let Some(expected) = exact_content {
        return if result
            .as_ref()
            .is_ok_and(|tr| without_xml_declaration(tr.output()) == expected)
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "XSLTFunctions__minimalValue" | "XSLTFunctions__minimumValue"
    ) {
        // XPath §4.2 forbids exponent notation. These binary64 values have
        // bits 0x4 and 0xff6a8ebe79958. At the picture's 324 fractional
        // places, exact decimal rounding yields the digits below (§12.3).
        let (zeros, shortest, rounded) = if case.id == "XSLTFunctions__minimalValue" {
            (322, "2", "2")
        } else {
            (307, "222", "22200000000000001")
        };
        let zeros = "0".repeat(zeros);
        let pattern = format!("#0.{}", "#".repeat(324));
        assert!(sheet_xml.contains(&pattern));
        assert!(sheet_xml.contains(&format!("0.{zeros}222")));
        let expected = format!("<test>0.{zeros}{shortest}***{pattern}***0.{zeros}{rounded}</test>");
        return if result
            .as_ref()
            .is_ok_and(|tr| without_xml_declaration(tr.output()) == expected)
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "numberformat_numberformat07" {
        // §12.3 forbids U+00A4 in the pattern. The fixture's own purpose
        // says it is forbidden, although its catalog scenario is standard.
        assert!(sheet_xml.contains("&#164;"));
        return if result.as_ref().is_err_and(|error| {
            error.context() == Some("currency signs are not allowed in format-number pictures")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Namespace_XPath_Conflict_XPath_XSLT"
            | "Namespace_XPath_DefaultNamespace"
            | "Namespace_XPath_NavigatorMethods"
            | "Namespace_XPath_PredefinedPrefix_XML"
            | "Namespace_XPath_PredefinedPrefix_XMLNS"
            | "Namespace_XPath_SameQuery_DiffNamespace"
            | "Namespace_XPath_ScopingRules"
            | "Sorting__78191"
            | "Text__78245"
            | "Text__78273"
            | "Text__78281"
    ) {
        // Namespaces in XML 1.0 §3, Reserved Prefixes and Namespace Names:
        // only xml may bind http://www.w3.org/XML/1998/namespace.
        // These inputs bind that URI to ws, namespace, or NS<number>.
        return if result.as_ref().is_err_and(|error| {
            error.context() == Some("the XML namespace may only bind to the 'xml' prefix")
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "BVTs_bvt033" {
        // XSLT 1.0 §2.5 does not relax required attributes. This "standard" fixture has an
        // xsl:import with no href; accepting the reference output would be nonconforming.
        return match result {
            Err(error)
                if error.context() == Some("xsl:import/include requires a non-empty href") =>
            {
                Verdict::Pass
            }
            _ => Verdict::Fail,
        };
    }
    if case.id == "BVTs_bvt056"
        && let Ok(tr) = &result
    {
        // The reference drops source whitespace even though this stylesheet defines no
        // templates. The built-in rules (§5.8) must emit the source document's string-value.
        assert!(!sheet_xml.contains("<xsl:template"));
        let oracle = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:value-of select="/"/></xsl:template></xsl:stylesheet>"#;
        let expected = transform_fixture(oracle).expect("OASIS built-in template oracle");
        return if tr.output() == expected.output() {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "Errors_err004" | "Errors_err006") {
        // §7.1.4 prohibits cycles through use-attribute-sets on attribute-set
        // declarations. These unused declarations instead contain dynamic copies;
        // no instruction invokes them, so §5.8 built-in rules produce source text.
        assert!(!sheet_xml.contains("<xsl:template"));
        assert!(sheet_xml.contains("<xsl:copy use-attribute-sets="));
        assert!(
            !sheet_xml
                .lines()
                .any(|line| line.contains("<xsl:attribute-set")
                    && line.contains("use-attribute-sets"))
        );
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::built_in(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Elements_Element_ElementWithNSFromNameFn"
            | "Elements_Element_ElementWithNoNameSpecified"
            | "Elements_Element_ElementWithNoNameSpecifiedButValidNS"
    ) {
        // §7.1.2 permits omission of an unbound computed name. The other two
        // fixtures never invoke their unqualified Item1 template at all (§5.2).
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::computed_wrapper(&case.id, &data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "BVTs_bvt022" | "Namespace-alias__91792") {
        let directive = if case.id == "BVTs_bvt022" {
            "extension-element-prefixes"
        } else {
            "exclude-result-prefixes"
        };
        assert!(sheet_xml.contains(directive));
        assert!(sheet_xml.contains("#default"));
        let diagnostic = format!("undeclared namespace prefix '#default' in {directive}");
        return if result
            .as_ref()
            .is_err_and(|error| error.context() == Some(diagnostic.as_str()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Attributes__78376" {
        assert!(sheet_xml.contains(r#"name="{.//a}"  namespace="a""#));
        assert!(sheet_xml.contains("name='xmlns:c1'"));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::dynamic_attributes(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Attributes__78374" {
        return if result
            .as_ref()
            .is_ok_and(|tr| constructors::matches(&sheet_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Output__78176" {
        // The shipped stylesheet has no xsl:output instruction: its valid, unused
        // variables do not turn the default XML output method into an error (§16).
        assert!(!sheet_xml.contains("<xsl:output"));
        assert!(sheet_xml.contains("select=\"name()\""));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::named_elements(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Text__78282" {
        // XML 1.0 §2.10 permits recovery by ignoring invalid xml:space values.
        // The catalog expects an error, but this stylesheet selects no test child
        // beneath the supplied testcase root. Recovery must produce an empty result.
        assert!(sheet_xml.contains(r#"xml:space="preservedefault""#));
        assert!(sheet_xml.contains(r#"select="test""#));
        let source = parse_case_file(&data_path, dir).unwrap();
        assert_eq!(
            source.local_name(source.document_element_handle().unwrap().as_node()),
            Some("testcase")
        );
        return if result
            .as_ref()
            .is_ok_and(|tr| without_xml_declaration(tr.output()).is_empty())
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.operation == "execution-error" {
        if show_diff(case)
            && let Ok(tr) = &result
        {
            eprintln!(
                "\n### {} returned successfully:\n{}\n",
                case.id,
                tr.output()
            );
        }
        // XSLT 1.0 §12.4: an undeclared unparsed entity returns the empty
        // string, not an error. XPath §3.2 converts the argument to string.
        // These absolute-URI/absent-entity fixtures each select one firstname
        // (or its one pic child); the corpus's doubts.xml disputes their
        // execution-error classification too.
        let relative_entity_uri = match case.id.as_str() {
            "XSLTFunctions__10002" => {
                assert!(data_xml.contains(r#"SYSTEM "somepic.jpg" NDATA"#));
                Some(local_file_uri(&case.dir.join("somepic.jpg")))
            }
            "XSLTFunctions__10009" => {
                assert!(data_xml.contains(r#"SYSTEM "" NDATA"#));
                Some(local_file_uri(&data_path))
            }
            "XSLTFunctions__10010" => {
                assert!(data_xml.contains(r#"SYSTEM "../somepic.jpg" NDATA"#));
                Some(local_file_uri(
                    &case.dir.parent().unwrap().join("somepic.jpg"),
                ))
            }
            _ => None,
        };
        if case.id == "XSLTFunctions__10007" {
            let dtd = read_utf8(&case.dir.join("10007.dtd")).unwrap();
            assert!(dtd.contains(r#"SYSTEM "http://webserver/somepic.jpg" NDATA"#));
        }
        let entity_uri = relative_entity_uri.as_deref().or(match case.id.as_str() {
            "XSLTFunctions__10003" => {
                Some("http://webxtest/msxml/msxml30/tests/xslt/xsltfunctions/somepic.jpg")
            }
            "XSLTFunctions__10006" => Some("http://www.TheFlyingMachine.com/SomePic.jpg"),
            "XSLTFunctions__10004"
            | "XSLTFunctions__10005"
            | "XSLTFunctions__10016"
            | "XSLTFunctions__10018"
            | "XSLTFunctions__10049" => Some(""),
            "XSLTFunctions__10007"
            | "XSLTFunctions__10008"
            | "XSLTFunctions__10011"
            | "XSLTFunctions__10012"
            | "XSLTFunctions__10013"
            | "XSLTFunctions__10014"
            | "XSLTFunctions__10015"
            | "XSLTFunctions__10017"
            | "XSLTFunctions__10019"
            | "XSLTFunctions__10020"
            | "XSLTFunctions__10021"
            | "XSLTFunctions__10022"
            | "XSLTFunctions__10023"
            | "XSLTFunctions__10024"
            | "XSLTFunctions__10025"
            | "XSLTFunctions__10026" => Some("http://webserver/somepic.jpg"),
            _ => None,
        });
        if let Some(expected) = entity_uri {
            assert_eq!(data_xml.matches("<firstname").count(), 1);
            return if result.as_ref().is_ok_and(|tr| tr.output() == expected) {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        if matches!(case.id.as_str(), "Namespace__77665" | "Namespace__77675") {
            // §9.2: no foo child exists, so the valid choose executes otherwise.
            assert!(!data_xml.contains("<foo"));
            return if result
                .as_ref()
                .is_ok_and(|tr| prep(tr.output()) == "NO FOO Element Found")
            {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        let recovered_tree = match case.id.as_str() {
            // §7.1.3 permits ignoring an invalid computed attribute.
            "Attributes__78369" => Some(r#"<html><root xmlns="a"/></html>"#),
            "Attributes__89464" => {
                Some(r#"<foo xmlns="http://www.w3.org/1999/XSL/Transform">xxx</foo>"#)
            }
            "Errors_err003" => Some("<html><foo/></html>"),
            // §7.1.2 permits omitting an invalid wrapper and keeping its content.
            // These particular wrappers have no non-whitespace content.
            "Attributes__89463" => Some(""),
            "Attributes__78378" | "Elements__78358" => Some("<root/>"),
            "Elements__78363" => Some("<html><root/></html>"),
            "Errors_err029" => Some("<html/>"),
            // Namespaces in XML §3 predeclares xml; xml:space is a valid QName.
            "Errors_err031" => Some("<html><xml:space/></html>"),
            // §10 leaves language support implementation-dependent. The sole
            // selected bookstore has no instantiated content besides xsl:sort.
            "Errors_err093" => Some("<x/>"),
            _ => None,
        };
        if let Some(expected) = recovered_tree {
            return if result
                .as_ref()
                .is_ok_and(|tr| output_equal(tr.output(), expected))
            {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        if let Ok(tr) = &result
            && let Some((start, end)) = match case.id.as_str() {
                "AVTs__77562" => Some(("<xsl:element name=\"{@foobar}\">", "</xsl:element>")),
                "Attributes_Attribute_AttributeWithEmptyName" => {
                    Some(("<xsl:attribute name=\"\" />", ""))
                }
                "Attributes_Attribute_EmptyNameAttributeWithNS" => {
                    Some(("<xsl:attribute name=\"\" namespace=\"ns1\" />", ""))
                }
                _ => None,
            }
        {
            // XSLT 1.0 §7.1.2-3 permits recovery by dropping the invalid element wrapper
            // or attribute. Require precisely that recovery rather than accepting any Ok(_).
            let recovered = sheet_xml.replacen(start, "", 1).replacen(end, "", 1);
            assert_ne!(recovered, sheet_xml, "OASIS recovery fixture changed");
            if !end.is_empty() {
                assert!(!recovered.contains(end), "OASIS recovery fixture changed");
            }
            let expected = transform_fixture(&recovered).expect("OASIS recovery stylesheet");
            return if output_equal(tr.output(), expected.output()) {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        if case.id == "AttributeSets__91101"
            && let Ok(tr) = &result
        {
            // Despite the catalog's cycle description, this fixture has no cycle. It has an
            // xsl:use-attribute-sets on xsl:stylesheet, which other cases expect to be ignored.
            // Verify that dropping that misplaced attribute leaves the result unchanged.
            let corrected = sheet_xml.replacen("xsl:use-attribute-sets=\"foo\"", "", 1);
            assert_ne!(corrected, sheet_xml, "OASIS attribute-set fixture changed");
            let expected = transform_fixture(&corrected).expect("OASIS attribute-set stylesheet");
            return if output_equal(tr.output(), expected.output()) {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        if case.id == "Attributes_Attribute_InvalidNamespacePrefix"
            && let Ok(tr) = &result
        {
            // XSLT 1.0 §7.1.3 explicitly allows xmlns:foo with an explicit namespace URI:
            // the output prefix must change, but the expanded attribute name is valid.
            return if output_equal(
                tr.output(),
                r#"<root xmlns:n="my-namespace" n:foo="http://default-namespace"/>"#,
            ) {
                Verdict::Pass
            } else {
                Verdict::Fail
            };
        }
        return if result.is_err() {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }

    // standard scenario
    if case.compare != "XML" {
        // Six catalog comparisons need case-specific expectations:
        // numbering_numbering14 (HTML): discretionary Greek alphabetic xsl:number
        //   labels and HTML output. Review the numbering sequence before enabling it.
        // processorinfo_processorinfo03 (manual): the vendor-url predicate checks
        //   for Xalan's URL. Derive its branch from this processor's property value.
        // Keys__91832 (manual): generated href IDs must identify the first city
        //   returned by key('func', .), not match another processor's ID spelling.
        // Keys__91833 (manual): the empty Seattle lookup gives href="#"; the
        //   Bellevue link must target the first matching bcity's generated anchor.
        // XSLTFunctions__84049, XSLTFunctions__84050 (manual): xsl:vendor and xsl:vendor-url
        //   must match this processor's properties, not the historical vendor strings.
        // The HTML comparator below serves reviewed XML-tagged catalog cases.
        // Its presence does not supply these missing expectations or enable this gate.
        return Verdict::Skip("HTML or manual comparison is not implemented");
    }
    let Some(out_name) = &case.output else {
        return Verdict::Skip("catalog lacks reference output");
    };
    let reference_bytes = match fs::read(case.ref_dir.join(out_name)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            // ProcessingInstruction_InvalidPIName2 is a standard comparison for
            // the invalid PI target xsl:foo. Its catalog names the absent
            // REF_OUT/ProcessingInstruction/xslt_invalid_pi_name.txt.
            // No reference is substituted, and an error alone is not a standard-case pass.
            return Verdict::Skip("reference output file is missing");
        }
        Err(error) => panic!("{}: cannot read reference output: {error}", case.id),
    };
    let mut expected =
        match encoding::decode_reference(&reference_bytes, reference_encoding.as_deref()) {
            Ok(text) => text,
            Err(error) => {
                // output_output22 requests EBCDIC-CP-IT, which encoding_rs cannot decode.
                // Five other references have neither a decoding declaration nor a
                // UTF-16 signature, and contain invalid bytes under explicit/default UTF-8.
                // First invalid bytes in the pinned references (zero-based offsets):
                // BVTs_bvt024: 0x89 at 2308 (explicit UTF-8 output hint).
                // Output__84374: 0xAD at 137 (explicit UTF-8 output hint).
                // Output__84428: 0xA0 at 10 (default UTF-8).
                // Output__84429: 0xA3 at 17 (default UTF-8).
                // Sorting__77977: 0xB7 at 662 (default UTF-8).
                // A legacy-code-page guess or replacement character changes the oracle.
                // Independent encoding or source-derived result evidence is required.
                // Print the decoder's exact error as well as the report's category.
                eprintln!("{}: cannot decode reference output: {error}", case.id);
                return Verdict::Skip("reference output encoding is invalid or unsupported");
            }
        };
    if matches!(case.id.as_str(), "Number__10052" | "Number__10053") {
        // §12.3 uses the XPath binary64 value; nine optional fractional digits
        // expose its exact fraction rather than the reference's single digit.
        assert!(sheet_xml.contains("zero-digit=\"2\""));
        assert!(sheet_xml.contains("format-number(1000111000.1, 'iiiiiiiii2diiiiiiiii', $foo)"));
        let localized: String = format!("{:.9}", 1_000_111_000.1_f64)
            .chars()
            .map(|ch| {
                if ch == '.' {
                    'd'
                } else {
                    char::from_u32(u32::from('2') + ch.to_digit(10).unwrap()).unwrap()
                }
            })
            .collect();
        let old = "grouping-separator =3222333222d3";
        assert_eq!(expected.matches(old).count(), 1);
        expected = expected.replace(old, &format!("grouping-separator ={localized}"));
    }
    if case.id == "Include_RelUriTest5" {
        // §7.2 preserves literal text in the included stylesheet. Its import
        // URI and literal message use ../, but the reference message uses ..\.
        let included = resolver("include1/level1_include3.xsl").expect("included fixture");
        assert!(included.contains("../import1.xsl"));
        assert_eq!(expected.matches("..\\import1.xsl").count(), 1);
        let expected = expected
            .replace("\r\n", "\n")
            .replace("..\\import1.xsl", "../import1.xsl");
        return if result
            .as_ref()
            .is_ok_and(|tr| without_xml_declaration(tr.output()) == expected)
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "ver_ver05" | "ver_ver06") {
        // §7.2 preserves literal text: the fixtures say 17.1/17.2, not the
        // obsolete 1.1/1.2 strings retained in their reference files.
        let (old, new) = if case.id == "ver_ver05" {
            ("1.1", "17.1")
        } else {
            ("1.2", "17.2")
        };
        assert_eq!(expected.matches(old).count(), 2);
        assert!(sheet_xml.contains(new));
        expected = expected.replace(old, new);
    }
    if case.id == "namespace_namespace86" {
        // §7.1.1 copies the literal namespace node; the fixture says xyz,
        // not http://xyz. The nested computed element uses the latter URI.
        let wrong = r#"<out xmlns:p1="http://xyz">"#;
        assert!(sheet_xml.contains(r#"<out xmlns:p1="xyz">"#));
        assert_eq!(expected.matches(wrong).count(), 1);
        expected = expected.replace(wrong, r#"<out xmlns:p1="xyz">"#);
    }
    if matches!(
        case.id.as_str(),
        "Whitespaces__91443" | "Whitespaces__91444"
    ) {
        // §3.4 and XPath §5.7: CDATA is ordinary character data, not a
        // whitespace-preservation override. After stripping, preceding
        // text nodes are 3 in h1/p, 4 in div, 5 in u/b, 3 in table,
        // 4 in tr, and 2 in td. The default-space span contributes zero.
        assert!(sheet_xml.contains("count(html/my:element/preceding::text())"));
        assert!(data_xml.contains("<![CDATA[       ]]>"));
        assert_eq!(expected.matches(">22<").count(), 1);
        expected = expected.replace(">22<", ">21<");
    }
    if matches!(
        case.id.as_str(),
        "Output_DoctypePublicAttribute"
            | "Output_DoctypeSystemAttribute"
            | "Output_DoctypePublicAndSystemAttribute"
    ) {
        // §5.8/§7.6.1: the source doc contains foo, selected by value-of(.).
        // These references incorrectly omit that content.
        assert!(data_xml.contains("<doc>foo</doc>"));
        assert!(sheet_xml.contains("<xsl:value-of select=\".\""));
        assert_eq!(expected.matches("<out>\r\n</out>").count(), 1);
        expected = expected.replace("<out>\r\n</out>", "<out>foo</out>");
    }
    if case.id == "numbering_numbering17" {
        // Erratum E24: the first value is zero and must bypass "(I) ".
        // All positive Roman numeral expectations remain unchanged.
        assert_eq!(expected.matches("(0) ").count(), 1);
        assert!(sheet_xml.contains("(floor(position() div 12)*50)+(position() mod 12)-1"));
        expected = expected.replace("(0) ", "0");
    }
    if case.id == "numbering_numbering79" {
        // Erratum E24: each absent wiseguy node-set converts to NaN,
        // not zero; recovery omits "(1) " affixes entirely.
        assert!(sheet_xml.contains("value=\"wiseguy\""));
        assert!(!data_xml.contains("<wiseguy"));
        assert_eq!(
            expected.matches("(0) ").count(),
            data_xml.matches("<note>").count()
        );
        expected = expected.replace("(0) ", "NaN");
    }
    if case.id == "Output_EmptyElement1" {
        // The OASIS reference is only a UTF-8 BOM; the stylesheet actually constructs this
        // table from its root match, including an empty second cell.
        assert!(expected.is_empty(), "OASIS output fixture changed");
        expected = "<html><table><tr><td>Test</td><td></td></tr></table></html>".to_owned();
    }
    if case.id == "BVTs_bvt045" {
        // The reference is a Windows path error, but the stylesheet's include directives
        // are commented out; its sole active template produces this text.
        assert!(expected.contains("The system cannot find the path specified."));
        expected = "Overriden".to_owned();
    }
    if case.id == "BVTs_bvt047" {
        // HTML indentation is implementation-defined (§16.2), and the sole empty foreign
        // element can equivalently use an explicit closing tag rather than XML shorthand.
        assert_eq!(expected.matches("<foo:x/>").count(), 1);
        expected = expected.replace("<foo:x/>", "<foo:x></foo:x>");
    }
    if case.id == "BVTs_bvt055" {
        // The reference illegally binds the reserved XML namespace URI to xp_1. The same
        // attribute must use the implicit xml prefix in well-formed namespace-aware XML.
        let binding = r#" xmlns:xp_1="http://www.w3.org/XML/1998/namespace""#;
        assert_eq!(expected.matches(binding).count(), 1);
        assert_eq!(expected.matches("xp_1:foo").count(), 1);
        expected = expected.replace(binding, "").replace("xp_1:foo", "xml:foo");
    }
    if case.id == "BVTs_bvt057" {
        // Rebinding foo on the child changes the element's expanded name from urn:foo to
        // urn:foo2. A computed attribute must instead take a different prefix (§7.1.3).
        let invalid = r#"<foo:p foo:attr="" xmlns:foo="urn:foo2"></foo:p>"#;
        assert_eq!(expected.matches(invalid).count(), 1);
        expected = expected.replace(
            invalid,
            r#"<foo:p xmlns:ns0="urn:foo2" ns0:attr=""></foo:p>"#,
        );
    }
    if case.id == "attribset_attribset24" {
        // The literal jam inherits the stylesheet's bdd namespace node (§7.1.1). The
        // reference instead rebinds it for a computed attribute; a distinct prefix
        // preserves both the copied node and the requested attribute namespace.
        assert!(sheet_xml.contains(r#"xmlns:bdd="http://bdd.test.com""#));
        let rebound = r#"xmlns:bdd="http://xyz.com" bdd:attr="jaminben""#;
        assert_eq!(expected.matches(rebound).count(), 1);
        expected = expected.replace(rebound, r#"xmlns:ns0="http://xyz.com" ns0:attr="jaminben""#);
    }
    if matches!(case.id.as_str(), "BVTs_bvt063" | "BVTs_bvt064") {
        // HTML serialization may add a META encoding declaration (§16.2); the reference
        // omits it even though the stylesheet produces a HEAD element.
        let meta = r#"<META http-equiv="Content-Type" content=""#;
        assert_eq!(expected.matches(meta).count(), 1);
        let charset = if case.id == "BVTs_bvt063" {
            "UTF-8"
        } else {
            "utf-8"
        };
        expected = expected.replacen(
            if case.id == "BVTs_bvt063" {
                r#"content="a little of this, a little of that""#
            } else {
                r#"content="text/html""#
            },
            &format!(
                r#"content="{}; charset={charset}""#,
                if case.id == "BVTs_bvt063" {
                    "a little of this, a little of that"
                } else {
                    "text/html"
                }
            ),
            1,
        );
    }
    if case.id == "BVTs_bvt085" {
        // The reference replaces every U+186A0 character with '?' despite declaring
        // UTF-8, which can encode it. The stylesheet constructs exactly 1,000 of them.
        assert!(sheet_xml.contains(r#"encoding="utf-8""#));
        assert!(sheet_xml.contains("&#100000;"));
        assert_eq!(expected.matches('?').count(), 2_000);
        assert!(expected.contains("# surrogates: 1000"));
        expected = expected.replace("??", "\u{186a0}");
    }
    if case.id == "BVTs_bvt075" {
        // Without xsl:strip-space, the whitespace-only source text nodes also match
        // node() (§3.4). The reference omits seven such template applications.
        assert!(!sheet_xml.contains("xsl:strip-space"));
        expected = expected.replace("\r\n", "\n");
        assert_eq!(
            expected
                .matches("/bookstore/my:book  pri 0.5\nmy:title")
                .count(),
            3
        );
        expected = expected.replace(
            "/bookstore/my:book  pri 0.5\nmy:title",
            "/bookstore/my:book  pri 0.5\nnode()  pri -0.5\nmy:title",
        );
        assert_eq!(expected.matches("my:title  pri 0\n").count(), 3);
        expected = expected.replace("my:title  pri 0\n", "my:title  pri 0\nnode()  pri -0.5\n");
        assert_eq!(expected.matches("my:*  pri -0.25\n").count(), 1);
        expected = expected.replace("my:*  pri -0.25\n", "my:*  pri -0.25\nnode()  pri -0.5\n");
    }
    if case.id == "BVTs_bvt083" {
        // self::node()[current() = .] selects each last-name element itself, so
        // the final xsl:sort sorts by its string-value (§10). The reference retains
        // document order for precisely these eight values.
        assert!(sheet_xml.contains(r#"select="self::node()[current() = .]""#));
        let mut names: Vec<&str> = expected
            .split("<last-name>")
            .skip(1)
            .map(|part| {
                part.split_once("</last-name>")
                    .expect("last-name closing tag")
                    .0
            })
            .collect();
        assert_eq!(names.len(), 8);
        let start = expected.find("<last-name>").expect("first last-name");
        let end = expected.rfind("</last-name>").expect("last last-name") + "</last-name>".len();
        names.sort_by_key(|name| name.to_lowercase());
        let sorted = names
            .into_iter()
            .map(|name| format!("<last-name>{name}</last-name>"))
            .collect::<Vec<_>>()
            .join("\n");
        expected.replace_range(start..end, &sorted);
    }
    if case.id == "BVTs_bvt086" {
        // xsl:text preserves all its literal whitespace (§7.2), including the nine
        // spaces in these two nodes. The reference reduces them to one and six.
        assert!(sheet_xml.contains("<x><xsl:text>         </xsl:text></x>"));
        expected = expected.replace("\r\n", "\n");
        let short = "<x> </x>\n<x>This is a test";
        assert_eq!(expected.matches(short).count(), 1);
        expected = expected.replace(short, "<x>         </x>\n<x>This is a test");
        let short = "<x>      Here is some text";
        assert_eq!(expected.matches(short).count(), 1);
        expected = expected.replace(short, "<x>         Here is some text");
    }
    if case.id == "BVTs_bvt089" {
        // §12.4 resolves the entity URI against the loaded document's base.
        // The stylesheet returns its last twenty characters, not the full URI.
        assert!(sheet_xml.contains("document('unparsed-entity.xml')"));
        assert!(case.dir.join("unparsed-entity.xml").is_file());
        let source = read_utf8(&case.dir.join("unparsed-entity.xml")).expect("OASIS DTD fixture");
        assert!(source.contains(r#"<!ENTITY pic SYSTEM "./pic.gif" NDATA gif>"#));
        let remote = "<relative>ts/xslt/bvts/pic.gif</relative>";
        assert_eq!(expected.matches(remote).count(), 1);
        assert!(sheet_xml.contains("string-length(unparsed-entity-uri('pic')) - 19"));
        let path = case.dir.join("pic.gif");
        let reversed_tail = path
            .to_str()
            .unwrap()
            .chars()
            .rev()
            .take(20)
            .collect::<String>();
        let tail = reversed_tail.chars().rev().collect::<String>();
        expected = expected.replace(remote, &format!("<relative>{tail}</relative>"));
    }
    if matches!(
        case.id.as_str(),
        "axes_axes116" | "idkey_idkey22" | "whitespace_whitespace21"
    ) {
        // §3.4 strips whitespace-only stylesheet text nodes separated by comments.
        // The references incorrectly retain these nodes alongside significant text.
        assert!(sheet_xml.contains("<!--"));
        expected = expected.replace("\r\n", "\n");
        let (from, to, count) = match case.id.as_str() {
            "axes_axes116" => ("<out>\n  \nDS", "<out>\nDS", 1),
            "idkey_idkey22" => ("\n  \n  ", "\n  ", 10),
            _ => ("\n    \n    <z", "\n    <z", 1),
        };
        assert_eq!(expected.matches(from).count(), count);
        expected = expected.replace(from, to);
    }
    if matches!(
        case.id.as_str(),
        "Text__78274" | "Text__78275" | "Text__78276"
    ) {
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::text_case(&case.id, &sheet_xml, &data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Whitespaces__91422" | "Whitespaces__91423" | "Whitespaces__91425" | "Whitespaces__91428"
    ) {
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::scalar_fields(&sheet_xml, &data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "BVTs_bvt067"
            | "Output__84452"
            | "Output__84453"
            | "Output__84454"
            | "Output__84455"
            | "Output__84456"
            | "Output__84457"
            | "Output__84458"
            | "Output__84459"
            | "Output__84460"
            | "Output__84461"
            | "Output__84462"
            | "Output__84165"
            | "Output__84260"
            | "Output__84264"
            | "Output__84271"
            | "Output__84273"
            | "Output__84277"
            | "Output__84280"
            | "Output__84282"
            | "Output__84285"
    ) {
        return if result
            .as_ref()
            .is_ok_and(|tr| literal_html::matches(&case.id, &sheet_xml, &data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Output__77939" | "Output__77940" | "Output__78175" | "Output__78177"
    ) {
        assert!(sheet_xml.contains("select=\"name()\""));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::named_elements(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "Output__84010" | "Output__84015") {
        assert!(sheet_xml.contains("match=\"EscapeChars/Char\""));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::escape_characters(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Text__78309" {
        // XSLT §3.4 and §5.8 preserve source whitespace through built-in templates.
        // EscapeChars/Char does not match the source's lowercase char elements.
        assert!(sheet_xml.contains(r#"match="EscapeChars/Char""#));
        return if result.as_ref().is_ok_and(|tr| {
            whitespace::scalar_fragment(tr.output())
                .is_some_and(|text| whitespace::escape_characters(&data_xml, &text))
        }) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Text__91137" {
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::literal_line_endings(&sheet_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Text__78272" {
        assert!(sheet_xml.contains(r#"match="/" xml:space="preserve""#));
        assert!(sheet_xml.contains(r#"match="case"><ws>&#xD;&#xA;"#));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::text_children(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Variables__84439" {
        assert!(sheet_xml.contains("//AAA/CCC/text()"));
        assert!(sheet_xml.contains("//AAA/CCC/DDD"));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::variable_text_nodes(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "Number__84683" | "Number__84694") {
        // §7.7 and erratum E23 produce an empty list when nothing matches.
        // The committee's 84683 doubt identifies the reference's spurious dot.
        assert!(sheet_xml.contains("count=\"section\""));
        let chapters = if case.id == "Number__84683" { 2 } else { 1 };
        for chapter in 1..=chapters {
            let punctuation = format!(".chapter {chapter}");
            assert_eq!(expected.matches(&punctuation).count(), 1);
            expected = expected.replace(&punctuation, &format!("chapter {chapter}"));
        }
    }
    if case.id == "numbering_numbering21" {
        assert!(sheet_xml.contains("level=\"any\""));
        assert!(sheet_xml.contains("count=\"note[@flag='yes']\""));
        assert_eq!(expected.matches("(0) fff").count(), 1);
        expected = expected.replace("(0) fff", "fff");
    }
    let zero_labels = match case.id.as_str() {
        "numbering_numbering29" => 1,
        "numbering_numbering49" => 12,
        "numbering_numbering61" => 6,
        "numbering_numbering68" => 20,
        "numbering_numbering69" => 13,
        "numbering_numbering83" => 23,
        _ => 0,
    };
    if zero_labels != 0 {
        // Erratum E23 replaces a zero count by an empty list. Keep every positive
        // count and source title unchanged, rather than normalizing all numbering.
        assert!(sheet_xml.contains("level=\"any\""));
        assert!(sheet_xml.contains("format=\"1\""));
        expected = expected.replace("\r\n", "\n");
        assert_eq!(
            expected.matches(">0: ").count() + expected.matches("\n0: ").count(),
            zero_labels
        );
        expected = expected.replace(">0: ", ">: ").replace("\n0: ", "\n: ");
    }
    if case.id == "numbering_numbering63" {
        // §7.7 limits the count candidates to descendants of the nearest from
        // ancestor. An a boundary itself cannot number its child title.
        assert!(sheet_xml.contains(r#"from="a" count="a|b|c|d|e""#));
        for number in 1..=3 {
            let numbered = format!("{number}: Level A");
            assert_eq!(expected.matches(&numbered).count(), 1);
            expected = expected.replace(&numbered, ": Level A");
        }
    }
    if matches!(case.id.as_str(), "Attributes__78365" | "Attributes__78372") {
        // §7.1.3 explicitly permits a namespace string that is not legal URI
        // syntax, and requires character references to preserve attribute LF/CR.
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::literal_attribute(&sheet_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Attributes__78374" | "Elements__78362" | "Elements__78347"
    ) {
        return if result
            .as_ref()
            .is_ok_and(|tr| constructors::matches(&sheet_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Sorting__78286"
            | "Sorting__78291"
            | "sort_sort08"
            | "sort_sort27"
            | "Sorting_Sort_TextNodesSpanMultipleLines"
    ) {
        return if result
            .as_ref()
            .is_ok_and(|tr| sorting::matches(&case.id, &sheet_xml, &data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    let projected = match case.id.as_str() {
        "Sorting__91689"
        | "Sorting__91691"
        | "Sorting__91693"
        | "Sorting__91694"
        | "Sorting__91695"
        | "Sorting__91696"
        | "Sorting__91697"
        | "Sorting__91698"
        | "Sorting__91699"
        | "Sorting__91700"
        | "Sorting__91701"
        | "Sorting__91752"
        | "Sorting__91753"
        | "Sorting_TurkishISortingTest" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| sorting::language_cases(&sheet_xml, &data_xml, tr.output())),
        ),
        "Output__78221" => {
            assert!(sheet_xml.contains(r#"<xsl:copy-of select="/CENTRALEURO"/>"#));
            Some(
                result
                    .as_ref()
                    .is_ok_and(|tr| whitespace::copied_root(&data_xml, tr.output())),
            )
        }
        "Output__77936" => {
            assert!(sheet_xml.contains(r#"<xsl:template match="xslTutorial">"#));
            assert!(sheet_xml.contains(r#"<xsl:value-of select="name()">"#));
            Some(
                result
                    .as_ref()
                    .is_ok_and(|tr| whitespace::named_elements(&data_xml, tr.output())),
            )
        }
        "Variables_UseDocumentFnToReturnRootNode" => {
            assert!(sheet_xml.contains(r#"<xsl:value-of select="($original)" />"#));
            let counterpart = read_utf8(
                &dir.parent()
                    .unwrap()
                    .join("Elements/xslt_element_NSShared.xml"),
            )
            .unwrap();
            Some(
                result
                    .as_ref()
                    .is_ok_and(|tr| whitespace::built_in(&counterpart, tr.output())),
            )
        }
        "BVTs_bvt017" | "BVTs_bvt018" | "BVTs_bvt019" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::legacy_rtf(&sheet_xml, tr.output())),
        ),
        "XSLTFunctions__Pattern-separator"
        | "XSLTFunctions__percentPattern"
        | "XSLTFunctions__defaultPattern"
        | "XSLTFunctions__EuropeanPattern"
        | "XSLTFunctions__Non_DigitPattern" => Some(result.as_ref().is_ok_and(|tr| {
            projections::unicode_pictures(&case.id, &data_xml, &expected, tr.output())
        })),
        "ConflictResolution__77879" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::priority(&sheet_xml, &data_xml, tr.output())),
        ),
        "Output__84025" => {
            let root = case.dir.parent().unwrap();
            let included = read_utf8(&case.dir.join("avt.xsl")).unwrap();
            assert_eq!(included, read_utf8(&root.join("BVTs/avt.xsl")).unwrap());
            let reference = read_utf8(&root.join("REF_OUT/BVTs/bvt005.txt")).unwrap();
            Some(result.as_ref().is_ok_and(|tr| {
                projections::included_avts(&sheet_xml, &data_xml, &reference, tr.output())
            }))
        }
        "BVTs_bvt061" | "Number__91022" | "Number__91027" | "Number__91028" | "Number__91029"
        | "Number__84722" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| numbering::bvt(&sheet_xml, &data_xml, tr.output())),
        ),
        "BVTs_bvt044" => {
            // §11.4: this highest-precedence global binding depends on itself, not its import.
            assert!(
                sheet_xml
                    .contains(r#"name="foo1" select="concat('foo1 pri 0 depends on ', $foo1)""#)
            );
            Some(result.as_ref().is_err_and(|error| {
                error
                    .to_string()
                    .contains("circular global variable reference: foo1")
            }))
        }
        "Output__78180" => {
            let included = read_utf8(&resolve_ci(&case.dir, "XSLT29003a.xsl").unwrap()).unwrap();
            Some(result.as_ref().is_ok_and(|tr| {
                projections::included_header(&sheet_xml, &included, &data_xml, tr.output())
            }))
        }
        "output_output75" | "Copying_ResultTreeFragmentWithEscapedText" => {
            Some(result.as_ref().is_ok_and(|tr| {
                projections::escaping(&case.id, &sheet_xml, &data_xml, tr.output())
            }))
        }
        "Output__84008" | "Output__84009" | "Output__84014" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::last_text_output(&sheet_xml, &data_xml, tr.output())),
        ),
        "BVTs_bvt091" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::nested_stories(&data_xml, tr.output())),
        ),
        "Number__84687" | "Number__84692" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::chapter_numbers(&case.id, &data_xml, tr.output())),
        ),
        "Output_MethodEqualsHtmlWithoutIndentSet" | "Output_UseLiteralResultElementHead" => Some(
            result
                .as_ref()
                .is_ok_and(|tr| projections::periodic_table(&data_xml, tr.output())),
        ),
        "Include__77745" => {
            let included = read_utf8(&resolve_ci(&case.dir, "bloated.xsl").unwrap()).unwrap();
            Some(
                result.as_ref().is_ok_and(|tr| {
                    constructors::included_literal(&included, &data_xml, tr.output())
                }),
            )
        }
        "output_output40" => {
            Some(result.as_ref().is_ok_and(|tr| {
                literal_html::matches(&case.id, &sheet_xml, &data_xml, tr.output())
            }))
        }
        _ => None,
    };
    if let Some(matches) = projected {
        return if matches {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "Include__77515" | "Include__77736") {
        // The reference lost Unicode characters from the Shift-JIS module (§2.6.1, §7.2).
        assert!(sheet_xml.contains("XSLT03022a.xsl"));
        let included =
            parse_case_file(&resolve_ci(&case.dir, "XSLT03022a.xsl").unwrap(), &case.dir).unwrap();
        let root = included.document_element_handle().unwrap().as_node();
        let template = included
            .child_elements(root)
            .map(|node| node.as_node().handle())
            .find(|&node| included.local_name(node) == Some("template"))
            .unwrap();
        let span = included
            .child_elements(template)
            .map(|node| node.as_node().handle())
            .find(|&node| included.local_name(node) == Some("span"))
            .unwrap();
        assert!(included.child_elements(span).next().is_none());
        let lost = "Include File encoded as ??? shift-jis";
        assert_eq!(expected.matches(lost).count(), 1);
        expected = expected.replace(lost, included.string_value(span).trim());
    }
    if case.id == "Output_Html_Op_Href_Attr_non_ascii_value" {
        // HTML4 defines A.name as CDATA, not a URI (§16.2 URI escaping applies to href).
        assert!(sheet_xml.contains(r#"<a name="&#x3042;">"#));
        let escaped = r#"<a name="%E3%81%82">"#;
        assert_eq!(expected.matches(escaped).count(), 1);
        expected = expected.replace(escaped, "<a name=\"あ\">");
    }
    if case.id == "BVTs_bvt098" {
        // The reference appends an empty <foo> even though the literal HTML root's
        // only child is xsl:element name="foo-elem".
        assert!(sheet_xml.contains(r#"<xsl:element name="foo-elem">"#));
        assert!(!sheet_xml.contains(r#"name="foo""#));
        assert_eq!(expected.matches("<foo></foo>").count(), 1);
        expected = expected.replace("<foo></foo>", "");
    }
    if matches!(case.id.as_str(), "AVTs__77574" | "AVTs__77591") {
        // These references preserve physical CRLF in source text as character references,
        // contrary to XML 1.0 §2.11, and write source tabs literally in attribute values,
        // where XML 1.0 §3.3.3 would normalize them to spaces on reading the reference.
        assert!(
            data_xml.contains("\r\n"),
            "OASIS source line endings changed"
        );
        expected = expected
            .replace("&#xD;&#xA;", "&#xA;")
            .replace('\t', "&#x9;");
    }
    if case.id == "Sorting_SortExprWithCurrentInsideForEach1" {
        // The reference inserts two tabs before each "type:" line, but the stylesheet's
        // literal text following xsl:sort starts at column zero.
        assert_eq!(expected.matches("\n\t\ttype:").count(), 9);
        expected = expected.replace("\n\t\ttype:", "\ntype:");
    }
    if case.id == "BVTs_bvt029" {
        // The reference drops the indentation text adjacent to the CDATA section, although
        // those character-data runs form one text node in the stylesheet's XML data model.
        assert!(sheet_xml.contains("<![CDATA[ CDATA Text ]]>"));
        assert_eq!(expected.matches("  CDATA Text  ").count(), 1);
        expected = expected.replace("  CDATA Text  ", "\n             CDATA Text \n            ");
    }
    if matches!(case.id.as_str(), "Output__77957" | "Output__77959") {
        // §11.3 copies the complete source tree, including its comments and significant whitespace.
        assert!(sheet_xml.contains("<xsl:copy-of select=\"/\""));
        return if result
            .as_ref()
            .is_ok_and(|tr| whitespace::copied_document(&data_xml, tr.output()))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(
        case.id.as_str(),
        "Output__77927" | "Output__77928" | "Output__78182" | "Output__78183" | "Output__84480"
    ) {
        // §11.3 preserves copied whitespace. These reference snapshots reformat the copied subtree.
        assert!(sheet_xml.contains("copy-of select=\"/xslTutorial\""));
        expected = whitespace::copied_root_reference(&data_xml, &expected);
    }
    if case.id == "Whitespaces__91456" {
        // §3.4 strips whitespace-only text without distinguishing CDATA from ordinary character data.
        assert!(sheet_xml.contains("<xsl:strip-space elements=\"*\""));
        assert!(data_xml.contains("<![CDATA[       ]]>"));
        let retained = "<!-- Always preserve CDATA whitespace -->       </span>";
        assert_eq!(expected.matches(retained).count(), 1);
        expected = expected.replace(retained, "<!-- Always preserve CDATA whitespace --></span>");
    }
    if show_diff(case)
        && let Ok(tr) = &result
    {
        eprintln!(
            "\n### {}\n--- ACTUAL ---\n{}\n--- EXPECTED ---\n{}\n",
            case.id,
            tr.output(),
            expected
        );
    }
    if case.id == "BVTs_bvt054"
        && let Ok(tr) = &result
    {
        // HTML serialization closes PIs with `>` (§16.2), which XML parsers reject. Temporarily
        // make the identical PI in each output XML-parseable to compare expanded names rather
        // than arbitrary prefixes chosen for computed elements and attributes.
        assert!(expected.contains("<?xml-stylesheet>"));
        let actual = tr
            .output()
            .replace("<?xml-stylesheet>", "<?xml-stylesheet?>");
        let reference = expected.replace("<?xml-stylesheet>", "<?xml-stylesheet?>");
        return if output_equal(&actual, &reference) {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Output_EntityRefInAttribHtml" {
        // XML 1.0 §2.11 normalizes the stylesheet CRLF. HTML §16.2 retains the attribute LF.
        // The reference serializer also adds a newline to the otherwise empty element.
        assert!(sheet_xml.contains("<xsl:attribute name=\"a\">x\r\ny</xsl:attribute>"));
        return if result
            .as_ref()
            .is_ok_and(|tr| html::equal(tr.output(), "<out a=\"x\ny\"></out>"))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "Output_HtmlOutputWithLessThanInAttribute" {
        assert!(sheet_xml.contains("<foo bar=\"&lt;bar&gt;\"/>"));
        return if result
            .as_ref()
            .is_ok_and(|tr| html::equal(tr.output(), "<foo bar=\"<bar>\"></foo>"))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if case.id == "output_output74" {
        // §16.4 deliberately creates non-parseable markup. Compare its literal bytes, not a parsed tree.
        assert!(sheet_xml.contains("disable-output-escaping=\"yes\""));
        let source = parse_independent(&data_xml).unwrap();
        assert_eq!(
            source
                .descendants()
                .find(|node| node.has_tag_name("a"))
                .unwrap()
                .text(),
            Some("<<<P>>>")
        );
        return if result
            .as_ref()
            .is_ok_and(|tr| ws_equal(tr.output(), &expected))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if matches!(case.id.as_str(), "Attributes__78386" | "output_output63") {
        // The HTML default permits indentation; namespaced nodes still use expanded XML names (§16.2).
        assert!(sheet_xml.contains("xmlns:xsl="));
        return if result
            .as_ref()
            .is_ok_and(|tr| output_equal_with_indentation(tr.output(), &expected, true))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    if reference_method.as_deref() == Some("html")
        || matches!(
            case.id.as_str(),
            "attribvaltemplate_attribvaltemplate08"
                | "Keys__91726"
                | "Keys__91727"
                | "copy_copy38"
                | "output_output01"
                | "output_output02"
                | "output_output04"
                | "output_output16"
                | "output_output17"
                | "output_output18"
                | "output_output34"
                | "output_output35"
                | "output_output36"
                | "output_output37"
                | "output_output38"
                | "output_output39"
                | "output_output59"
                | "output_output40"
                | "output_output48"
                | "output_output60"
                | "output_output70"
                | "select_select74"
                | "Output_Html_Op_Href_Attr_non_ascii_value"
                | "Output_DoctypePublicAndSystemAttribute"
                | "Output_DoctypePublicAttribute"
                | "Output_DoctypeSystemAttribute"
        )
    {
        // §16.2 permits HTML named entities, case-insensitive HTML names and
        // encoding labels, and render-preserving indentation. Keep raw text,
        // preformatted whitespace, inline spaces, URI values and doctypes.
        return if result
            .as_ref()
            .is_ok_and(|tr| html::equal(tr.output(), &expected))
        {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
    }
    match result {
        Ok(tr)
            if output_equal_with_indentation(
                tr.output(),
                &expected,
                reference_indent.as_deref() == Some("yes"),
            ) =>
        {
            Verdict::Pass
        }
        other => {
            if show_diff(case)
                && let Err(e) = other
            {
                eprintln!("\n### {} ERRORED: {e:?}\n", case.id);
            }
            Verdict::Fail
        }
    }
}

pub(super) fn oasis_xslt_conformance() {
    // The corpus includes stylesheets with deep (and, for a few, unbounded) recursion; run the
    // suite on a thread with a large stack so legitimately deep transforms don't overflow.
    let outcome = thread::Builder::new()
        .stack_size(512 * 1024 * 1024)
        .spawn(run_suite)
        .unwrap()
        .join();
    // Re-raise the worker's own panic rather than unwrapping the `Box<dyn Any>`, which reports the
    // useless `Any { .. }` in place of the assertion message naming the cases that moved.
    if let Err(payload) = outcome {
        panic::resume_unwind(payload);
    }
}

fn run_suite() {
    let root = oasis_root();
    if !root.join("catalog.xml").exists() {
        eprintln!(
            "SKIP: OASIS suite not found — run crates/exemel_test_corpus/corpus/oasis/fetch.sh (fetched, not vendored; see its README)."
        );
        return;
    }

    let cases = collect_cases(&root);
    if let Ok(ids) = env::var("EXEMEL_OASIS_CASE") {
        let mut failed = Vec::new();
        for id in ids.split(',') {
            let case = cases
                .iter()
                .find(|case| case.id == id)
                .unwrap_or_else(|| panic!("OASIS case not found: {id}"));
            let passed = matches!(run_case(case), Verdict::Pass);
            println!("{id}: {}", if passed { "pass" } else { "mismatch" });
            if !passed {
                failed.push(id);
            }
        }
        assert!(
            failed.is_empty(),
            "OASIS selected cases did not pass: {failed:?}"
        );
        return;
    }

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut run = 0usize;
    let mut skipped = 0usize;
    let mut failed_occurrences = 0usize;
    let mut report = Vec::new();
    for case in &cases {
        let verdict = run_case(case);
        report.push(serde_json::json!({
            "id": case.id,
            "operation": case.operation,
            "comparison": case.compare,
            "stylesheet": case.stylesheet.as_ref().map(|name| case.dir.join(name)),
            "data": case.data.as_ref().map(|name| case.dir.join(name)),
            "reference": case.output.as_ref().map(|name| case.ref_dir.join(name)),
            "status": match verdict {
                Verdict::Pass => "pass",
                Verdict::Fail => "mismatch",
                Verdict::Skip(_) => "skip",
            },
            "skip_reason": match verdict {
                Verdict::Skip(reason) => Some(reason),
                _ => None,
            },
        }));
        match verdict {
            Verdict::Pass => run += 1,
            Verdict::Fail => {
                run += 1;
                failed_occurrences += 1;
                mismatches.insert(case.id.clone());
            }
            Verdict::Skip(_) => skipped += 1,
        }
    }
    if let Some(path) = env::var_os("EXEMEL_OASIS_REPORT") {
        fs::write(path, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
    }

    let allowed = load_expected_failures();
    let unexpected_failures: Vec<&String> = mismatches.difference(&allowed).collect();
    let unexpected_passes: Vec<&String> = allowed.difference(&mismatches).collect();

    println!(
        "OASIS XSLT conformance: {}/{run} run occurrences pass ({failed_occurrences} mismatches, {} distinct mismatch IDs, {skipped} skipped); expected mismatches are NOT conformance passes",
        run - failed_occurrences,
        mismatches.len(),
    );
    let streamed = STREAMED_CASES.load(Ordering::Relaxed);
    println!(
        "OASIS streaming/DOM parity: {streamed} cases from {} streamable stylesheets",
        STREAMABLE_STYLESHEETS.load(Ordering::Relaxed)
    );
    assert!(
        unexpected_failures.is_empty(),
        "OASIS XSLT conformance regressions ({} not in expected-failures list): {:?}",
        unexpected_failures.len(),
        unexpected_failures.iter().take(50).collect::<Vec<_>>(),
    );
    // Exact expected-failure lists cannot mask a later regression.
    assert!(
        unexpected_passes.is_empty(),
        "expected-failures list is stale: {} case(s) now pass; review their normative oracles before pruning: {:?}",
        unexpected_passes.len(),
        unexpected_passes.iter().take(50).collect::<Vec<_>>(),
    );
}
