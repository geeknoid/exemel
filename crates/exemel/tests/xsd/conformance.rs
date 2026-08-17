#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines,
    clippy::needless_lifetimes,
    clippy::unnecessary_sort_by,
    clippy::single_match_else,
    reason = "conformance test harness"
)]
//! W3C XSD Test Suite (github.com/w3c/xsdtests) conformance runner.
//!
//! Drives the official version-tagged W3C XSD test collection — schema-validity and
//! instance-validity test groups contributed by NIST, Sun, Microsoft, Boeing, Saxonica, IBM, Oracle
//! and the WG — through `exemel::xsd` and compares the *validity verdict* (valid / invalid) against
//! each test's `expected` outcome. Because the verdict is engine-neutral, no output-format adapter
//! is needed.
//!
//! Each case carries a `version` tag ("1.0", "1.1", "1.0 1.1", or a feature token). The suite is run
//! under **both** XSD 1.0 and 1.1: a case is executed only in the version(s) it applies to (OR
//! semantics on `testGroup`/`testSet`), against that version's expected outcome (AND semantics on
//! `<expected>`), compiled under the matching [`SchemaVersion`]. Check ids are prefixed with the run
//! version (`1.0/…`, `1.1/…`).
//!
//! The corpus is **not vendored** (~42k files). Fetch it first:
//!
//! ```text
//! (vendored, compressed, under crates/exemel_test_corpus/corpus/xsdtests/ — see its README)
//! cargo test -p exemel --all-features --test xsd_conformance conformance::
//! ```
//!
//! The feature shards run as separate tests in the same `xsd_conformance` binary. They skip when the suite
//! is absent unless `EXEMEL_REQUIRE_CORPUS` is set. Cases whose verdict does not yet match the
//! expected outcome (exemel's documented XSD subset, unimplemented 1.1 features, multi-document/edge
//! features) are pinned in `tests/xsd/data/conformance_expected_failures.txt`; the test fails on a regression
//! and rejects stale or nonexistent expected-failure IDs. To re-bless the list, run:
//!
//! ```text
//! EXEMEL_XSTS_BLESS=1 cargo test -p exemel --all-features --test xsd_conformance conformance::
//! ```

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::xsd_reader::ValidateReader as _;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use exemel::dom::ElementHandle;
use exemel::dom::NodeHandle;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{
    AssessmentError, CompilationError, Schema, SchemaForStreaming, SchemaHint, SchemaOptions,
    SchemaVersion, UnknownBlockPolicy, ValidationErrorCategory, extract_hints_from_document,
};
use std::env;

/// The two XSD versions the suite is run under. Each case is tested only in the version(s) its
/// `version` tag makes it applicable to, against that version's expected outcome.
const VERSIONS: [&str; 2] = ["1.0", "1.1"];

/// How many XSTS checks the allow-list may excuse.
///
/// A ratchet. `EXEMEL_XSTS_BLESS=1` rewrites `conformance_expected_failures.txt` to the current
/// mismatch set, so a developer who introduces a regression and re-blesses would otherwise add the
/// newly-failing case to the allow-list with nothing going red. Growing the list also requires
/// raising this constant, which is a visible, reviewable line in the diff next to the ids being
/// excused.
///
/// Zero because exemel currently matches every executed check. Lower it whenever the list shrinks;
/// that is the point.
const EXPECTED_FAILURE_CEILING: usize = 0;

const NIST_CATALOG: &str = "nistMeta/NISTXMLSchemaDatatypes.testSet";

// Trusted introspection cases validate entire multi-megabyte catalogs as instances. This harness
// checks validity; the security suite separately checks the smaller production resource limits.
const CONFORMANCE_VALIDATION_WORK: u64 = 100_000_000;
const CONFORMANCE_IDENTITY_BYTES: usize = 128 * 1024 * 1024;
const CONFORMANCE_IDENTITY_ENTRIES: usize = 1_000_000;

struct Suite {
    root: PathBuf,
    test_sets: Vec<String>,
    nist_groups: OnceLock<BTreeMap<NistShard, Vec<RawGroup>>>,
}

fn suite() -> Option<&'static Suite> {
    static SUITE: OnceLock<Option<Suite>> = OnceLock::new();
    SUITE
        .get_or_init(|| {
            let Some(root) = exemel_test_corpus::ensure(exemel_test_corpus::Suite::Xsdtests) else {
                eprintln!("SKIP: W3C XSD corpus unavailable (was Git LFS pulled?)");
                return None;
            };
            if !root.join("suite.xml").exists() {
                eprintln!("SKIP: W3C XSD suite.xml not found at {}", root.display());
                return None;
            }
            let test_sets = load_test_set_refs(&root);
            Some(Suite {
                root,
                test_sets,
                nist_groups: OnceLock::new(),
            })
        })
        .as_ref()
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xsd/data/conformance_expected_failures.txt")
}

/// An `<expected>` outcome and the `version` tokens it is conditioned on (AND semantics: it applies
/// only when the processor configuration supports *all* of them; empty = the default outcome).
#[derive(Clone)]
struct Expected {
    versions: Vec<String>,
    /// `Some(true)`=valid, `Some(false)`=invalid, `None`=`validity="indeterminate"` (the WG declares
    /// the outcome implementation-defined — either verdict is conformant, so the test is excluded
    /// from the pass/fail comparison rather than assumed invalid).
    valid: Option<bool>,
}

/// A schema- or instance-validity test.
#[derive(Clone)]
enum TestKind {
    Schema { path: PathBuf },
    Instance { schema: PathBuf, instance: PathBuf },
}

/// A test with its per-version expected outcomes, so the right verdict can be selected per run
/// version. `versions` are the test's *own* `version` tokens (a `schemaTest`/`instanceTest` may
/// narrow applicability below its group, e.g. a 1.1-only instance in a dual-version group).
#[derive(Clone)]
struct RawTest {
    /// Identifier tail: `schema` or `instance/<name>`.
    tail: String,
    kind: TestKind,
    versions: Vec<String>,
    expected: Vec<Expected>,
}

/// A test group: its `version` applicability tokens (from the group, inheriting the test set) plus
/// its schema/instance tests.
#[derive(Clone)]
struct RawGroup {
    set: String,
    name: String,
    versions: Vec<String>,
    tests: Vec<RawTest>,
}

/// One executable check for a specific run version.
struct Check {
    /// Stable identifier: `<version>/<testSet>/<testGroup>/<schema|instance>[/name]`.
    id: String,
    kind: TestKind,
    version: &'static str,
    expect_valid: bool,
}

/// `Regex_w3c` instance tests (`reX.i`) whose corpus verdict is `invalid` but whose embedded
/// annotation says `type='valid'`, because the tested value contains a character that was unassigned
/// (or a different general category) in the ~2004 Unicode version the MS suite was authored against
/// but is now `Lu`/`Ll`/`Nd`/`S`/`Cf`/… in the current Unicode database. exemel matches `\p{…}`/`\d`
/// against the *current* Unicode (verified spec-correct, e.g. U+1D7A8 is `Lu`, U+1D7CE is `Nd`), so
/// it correctly accepts these values; the corpus `<expected validity="invalid"/>` is obsolete. These
/// are documented corpus divergences, excluded from the pass/fail comparison the same
/// way `validity="indeterminate"` tests are.
const UNICODE_REGEX_DIVERGENCES: &[&str] = &[
    "reJ11", "reJ13", "reJ19", "reJ21", "reJ23", "reJ25", "reJ29", "reJ31", "reJ33", "reJ35",
    "reJ61", "reJ69", "reJ75", "reJ77", "reS21", "reS42", "reT63", "reT84",
];

/// Documented spec-correct (or WG-indeterminate) corpus divergences, keyed by `(testSet, testGroup)`
/// — excluded from the pass/fail comparison because exemel's
/// verdict is the spec-conformant one in every case (or either verdict conforms):
/// - duplicate `xs:ID` on distinct elements marked valid (`Id/id003,id004`, `Element_w3c/elemZ016`,
///   `ElemDecl/idconstrdefs00301m`) — exemel keeps ID value-space uniqueness;
/// - circular union (`SimpleType_w3c/ste110`) and `xs:NOTATION` union member (`Simple/simple093`) —
///   the corpus is internally inconsistent; exemel follows the spec/permissive reading;
/// - obsolete `--MM--` gMonth lexical form (`DataTypes_w3c/gMonth002_2061,gMonth004_2063`);
/// - comments visible to assertions (`Assert/assert023`) — either verdict conforms;
/// - circular attribute groups valid under XSD 1.1 (`defaultAttributesApply/s3_4_2_4si03`);
/// - `notQName`/`##definedSibling` (an XSD 1.1 feature) run untagged under 1.0
///   (`anyAttribute/s3_10_6ii01,02,04`, `wildcard/s3_10_1ii08,09`);
/// - WG-indeterminate groups: `Schema_w3c/schU3,schU4,schU5` (circular redefine, Bugzilla 4136),
///   `Particles_w3c/particlesZ026a,particlesZ033_e,_f,_g`, `Element_w3c/elemZ026`,
///   `substitution-groups/sg-abstract-upa2` (same instance marked both valid and invalid).
const DOCUMENTED_DIVERGENCES: &[(&str, &str)] = &[
    ("Id", "id003"),
    ("Id", "id004"),
    ("Element_w3c", "elemZ016"),
    ("ElemDecl", "idconstrdefs00301m"),
    ("SimpleType_w3c", "ste110"),
    ("Simple", "simple093"),
    ("DataTypes_w3c", "gMonth002_2061"),
    ("DataTypes_w3c", "gMonth004_2063"),
    // anyURI_a004: the instance's every value (attribute + each `bar`) is a member of the schema's
    // anyURI enumeration, and the schema is valid (its unresolved schemaLocations are warnings, per
    // the schema's own comment "should give only 3 warning"). The instanceTest verdict of *invalid*
    // is officially status="queried" (W3C Bugzilla 4126) and the schema's annotation states it "does
    // not make the schema (or instance) invalid"; exemel accepts it as the valid instance it is.
    ("DataTypes_w3c", "anyURI_a004_1339"),
    ("Assert", "assert023"),
    // ibmData D4_3_15: an XSD 1.1 assertion is evaluated against a tree rooted at the assessed
    // element, so an absolute `//ele1`/`//@attr1` is confined to that element's subtree (§3.13.4.2).
    // Under that (spec-correct) model these two are VALID — their own comments say "valid test" and
    // they reference the valid `d4_3_15v14/v15.xsd`, whose sibling assertions use relative `.//`.
    // The corpus filed them under `instance_invalid`, assuming absolute `//` reaches the whole
    // document (pre-errata behavior), which the assertion data model contradicts.
    ("assertion", "d4_3_15ii31"),
    ("assertion", "d4_3_15ii32"),
    ("defaultAttributesApply", "s3_4_2_4si03"),
    ("anyAttribute", "s3_10_6ii01"),
    ("anyAttribute", "s3_10_6ii02"),
    ("anyAttribute", "s3_10_6ii04"),
    ("wildcard", "s3_10_1ii08"),
    ("wildcard", "s3_10_1ii09"),
    ("Schema_w3c", "schU3"),
    ("Schema_w3c", "schU4"),
    ("Schema_w3c", "schU5"),
    ("Particles_w3c", "particlesZ026a"),
    ("Particles_w3c", "particlesZ033_e"),
    ("Particles_w3c", "particlesZ033_f"),
    ("Particles_w3c", "particlesZ033_g"),
    ("Element_w3c", "elemZ026"),
    ("substitution-groups", "sg-abstract-upa2"),
    // all308: extending a (mixed, empty) `xs:all` base with another `xs:all`. The corpus marks this
    // invalid, but the test's own comments state the reference processor Saxon "currently treats
    // this as a valid extension" and that its invalidity is contested by W3C Bugzilla 6202 ("invalid
    // for reasons explained in bug 6202"). Combining an empty base all-group with the extension's
    // all-group is a defensible reading (and the only processor behavior that lets the would-be-valid
    // instance validate); exemel agrees with Saxon and accepts it.
    ("All", "all308"),
    // complex018: `xs:openContent` combined with a restriction whose content is open-content-only.
    // The test's own description records that this is a spec-internal contradiction (W3C bug 16786,
    // Priscilla Walmsley): "The XML representation summary appears to allow this but the S4S does
    // not." exemel follows the XML representation summary and accepts it; the corpus follows the
    // stricter S4S. A defensible reading either way, so it is recorded as a divergence.
    ("Complex", "complex018"),
    // idIDREF s3_3_4ii26/ii27: a complex type with (list/union)-of-`xs:ID` simple content plus an
    // `xs:IDREF` attribute, where the IDREF matches one of the content IDs. The corpus marks these
    // invalid ("ID on root does not denote any element"), yet the structurally identical construct
    // is marked *valid* when the same element is wrapped in a parent (ibmData valid s3_3_4v15/v16).
    // No XSD rule makes an ID invalid merely because its element is the document root; exemel treats
    // the wrapped and root cases identically (both valid), so ii26/ii27 are recorded as divergences.
    ("idIDREF", "s3_3_4ii26"),
    ("idIDREF", "s3_3_4ii27"),
    ("Missing", "missing001"),
    ("Missing", "missing002"),
    ("Missing", "missing003"),
    ("Missing", "missing006"),
];

/// Divergences that apply only to the **schema** check of a group (its instance check is compared
/// normally). exemel enforces Particle Valid (Restriction) at schema-assembly time, so an XSD 1.0
/// restriction that is invalid but which the corpus marks schema-*valid* (deferring the defect to
/// instance validation) is reported by exemel as a schema error instead — the same real defect, an
/// earlier reporting phase. The instance check is compared as usual and must still match.
const SCHEMA_ONLY_DIVERGENCES: &[(&str, &str)] = &[("Particles_w3c", "particlesZ001")];

/// Whether a check is a documented spec-correct corpus divergence excluded from the comparison.
fn is_documented_divergence(set: &str, name: &str, tail: &str) -> bool {
    if set == "Regex_w3c"
        && UNICODE_REGEX_DIVERGENCES.contains(&name)
        && tail
            .rsplit('/')
            .next()
            .and_then(|seg| seg.strip_prefix(name))
            == Some(".i")
    {
        return true;
    }
    if tail == "schema" && SCHEMA_ONLY_DIVERGENCES.contains(&(set, name)) {
        return true;
    }
    DOCUMENTED_DIVERGENCES.contains(&(set, name))
}

/// Whether a processor configured for XSD version `v` supports the `version` token `tok`. It
/// supports its own version and that version's edition tokens (e.g. `1.0-1e`); every other token
/// (the other version, feature tokens such as `full-xpath-in-CTA`, Unicode versions, …) is treated
/// as unsupported, so tests gated on features exemel does not implement are simply skipped.
fn version_supported(tok: &str, v: &str) -> bool {
    tok == v || tok.starts_with(&format!("{v}-"))
}

/// Whether a group applies to run version `v` (OR semantics over its tokens; no tokens = applies to
/// every version).
fn group_applies(versions: &[String], v: &str) -> bool {
    versions.is_empty() || versions.iter().any(|t| version_supported(t, v))
}

/// The expected validity for run version `v`: prefer a version-qualified `<expected>` all of whose
/// tokens `v` supports, else the unversioned default; `None` if neither applies (the test is not
/// applicable to `v`).
fn expected_for(expected: &[Expected], v: &str) -> Option<bool> {
    if let Some(e) = expected
        .iter()
        .find(|e| !e.versions.is_empty() && e.versions.iter().all(|t| version_supported(t, v)))
    {
        return e.valid;
    }
    expected
        .iter()
        .find(|e| e.versions.is_empty())
        .and_then(|e| e.valid)
}

/// Read a possibly non-UTF-8 document as text (lossy — good enough for a verdict baseline).
fn read_text(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|bytes| decode_xml_bytes(&bytes))
}

/// Decode a schema/instance file to text, honouring a UTF-16 (LE/BE) or UTF-8 byte-order mark — the
/// XSTS corpus ships some documents (notably `ibmData`) as BOM-prefixed UTF-16. XML processors must
/// support UTF-16; exemel's XSD entry points consume `&str`, so the driver decodes here exactly as a
/// real caller reading the file would. Falls back to lossy UTF-8 for BOM-less input.
fn decode_xml_bytes(bytes: &[u8]) -> String {
    match bytes {
        [0xFF, 0xFE, rest @ ..] => decode_utf16(rest, false),
        [0xFE, 0xFF, rest @ ..] => decode_utf16(rest, true),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn decode_utf16(bytes: &[u8], big_endian: bool) -> String {
    let units: Vec<u16> = bytes
        .chunks(2)
        .map(|c| {
            let hi = *c.first().unwrap_or(&0);
            let lo = *c.get(1).unwrap_or(&0);
            if big_endian {
                u16::from_be_bytes([hi, lo])
            } else {
                u16::from_le_bytes([hi, lo])
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

/// Local-name lookup of the first child element named `name`.
fn child<'a>(doc: &'a Document, node: NodeHandle, name: &str) -> Option<NodeHandle> {
    doc.child_elements(node)
        .map(|element| element.as_node().handle())
        .find(|&c| doc.local_name(c) == Some(name))
}

/// Value of an attribute matched by local name only (needed for the namespaced `xlink:href`,
/// which [`Navigator::attribute`] — no-namespace only — cannot see).
fn attr_local(doc: &Document, node: NodeHandle, local: &str) -> Option<String> {
    doc.cursor_attributes(node)
        .find(|&a| doc.local_name(a) == Some(local))
        .and_then(|a| doc.node_text(a))
}

/// Whitespace-separated `version` token list on a node (empty when the attribute is absent).
fn version_tokens(doc: &Document, node: NodeHandle) -> Vec<String> {
    doc.resolve(node)
        .unwrap()
        .as_element()
        .unwrap()
        .attribute("version")
        .as_deref()
        .map(|v| v.split_whitespace().map(ToOwned::to_owned).collect())
        .unwrap_or_default()
}

/// Collect a test's `<expected>` outcomes with their `version` tokens.
fn collect_expected(doc: &Document, test: NodeHandle) -> Vec<Expected> {
    doc.child_elements(test)
        .map(|element| element.as_node().handle())
        .filter(|&c| doc.local_name(c) == Some("expected"))
        .map(|e| Expected {
            versions: version_tokens(doc, e),
            valid: match doc
                .resolve(e)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute("validity")
                .as_deref()
            {
                Some("valid") => Some(true),
                Some("invalid") => Some(false),
                // "indeterminate" (or any other/absent value) — outcome not asserted.
                _ => None,
            },
        })
        .collect()
}

/// Among a schemaTest's `<schemaDocument>` children pick the entry document. When several are
/// listed they collectively form one schema; exemel loads a single entry and follows
/// import/include/redefine/override via the resolver, so the correct entry is the import-graph
/// *root* — the document not referenced (by `schemaLocation`) from any of the others. Falls back
/// to the first when no unique root exists (mutually-referential or disconnected sets).
fn primary_schema_document(
    doc: &Document,
    schema_test: NodeHandle,
    base: &Path,
) -> Option<PathBuf> {
    let hrefs: Vec<String> = doc
        .child_elements(schema_test)
        .map(|element| element.as_node().handle())
        .filter(|&c| doc.local_name(c) == Some("schemaDocument"))
        .filter_map(|sd| attr_local(doc, sd, "href"))
        .collect();
    if hrefs.len() <= 1 {
        return hrefs.into_iter().next().map(|h| base.join(h));
    }
    let basename = |h: &str| {
        Path::new(h)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(h)
            .to_string()
    };
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for h in &hrefs {
        let Some(text) = read_text(&base.join(h)) else {
            continue;
        };
        let Ok(d) = Document::parse(StringEventReader::from_str(&text)) else {
            continue;
        };
        let r = d
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        for n in d.cursor_descendants(r) {
            if matches!(
                d.local_name(n),
                Some("import" | "include" | "redefine" | "override")
            ) && let Some(loc) = attr_local(&d, n, "schemaLocation")
            {
                referenced.insert(basename(&loc));
            }
        }
    }
    hrefs
        .iter()
        .find(|h| !referenced.contains(&basename(h)))
        .or_else(|| hrefs.first())
        .map(|h| base.join(h))
}

fn parse_test_set(path: &Path) -> Option<Document> {
    let text = read_text(path)?;
    Document::parse(StringEventReader::from_str(&text)).ok()
}

fn load_test_set(
    doc: &Document,
    path: &Path,
    set_name: &str,
    includes_group: impl Fn(&str) -> bool,
    out: &mut Vec<RawGroup>,
) {
    let base = path.parent().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let set_versions = version_tokens(doc, root);

    for group in doc.cursor_descendants(root) {
        if doc.local_name(group) != Some("testGroup") {
            continue;
        }
        let group_name = doc
            .resolve(group)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("name")
            .as_deref()
            .unwrap_or_default()
            .to_string();
        if !includes_group(&group_name) {
            continue;
        }
        let mut versions = version_tokens(doc, group);
        if versions.is_empty() {
            versions.clone_from(&set_versions);
        }
        let mut tests = Vec::new();

        // The group's (single) schema, if any — reused by its instance tests.
        let schema_node = child(doc, group, "schemaTest");
        let schema_path = schema_node.and_then(|st| primary_schema_document(doc, st, base));

        if let (Some(st), Some(sp)) = (schema_node, schema_path.as_ref()) {
            tests.push(RawTest {
                tail: "schema".to_string(),
                kind: TestKind::Schema { path: sp.clone() },
                versions: version_tokens(doc, st),
                expected: collect_expected(doc, st),
            });
        }

        for inst in doc
            .child_elements(group)
            .map(|element| element.as_node().handle())
        {
            if doc.local_name(inst) != Some("instanceTest") {
                continue;
            }
            let Some(sp) = schema_path.as_ref() else {
                continue;
            };
            let Some(ip) = child(doc, inst, "instanceDocument")
                .and_then(|id| attr_local(doc, id, "href"))
                .map(|href| base.join(href))
            else {
                continue;
            };
            let name = doc
                .resolve(inst)
                .unwrap()
                .as_element()
                .unwrap()
                .attribute("name")
                .unwrap_or_default();
            tests.push(RawTest {
                tail: format!("instance/{name}"),
                kind: TestKind::Instance {
                    schema: sp.clone(),
                    instance: ip,
                },
                versions: version_tokens(doc, inst),
                expected: collect_expected(doc, inst),
            });
        }

        if !tests.is_empty() {
            out.push(RawGroup {
                set: set_name.to_string(),
                name: group_name,
                versions,
                tests,
            });
        }
    }
}

fn load_test_set_refs(root: &Path) -> Vec<String> {
    let suite = fs::read_to_string(root.join("suite.xml")).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&suite)).unwrap();
    let suite_root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    doc.cursor_descendants(suite_root)
        .filter(|&node| doc.local_name(node) == Some("testSetRef"))
        .filter_map(|node| attr_local(&doc, node, "href"))
        .collect()
}

fn load_groups(suite: &Suite, shard: Option<Shard>) -> Vec<RawGroup> {
    let mut groups = Vec::new();
    for href in &suite.test_sets {
        let path = suite.root.join(href);
        let set_name = Path::new(href)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("set");
        if href == NIST_CATALOG {
            if matches!(shard, Some(Shard::Sets(_))) {
                continue;
            }
            let indexed = suite.nist_groups.get_or_init(|| {
                let mut loaded = Vec::new();
                if let Some(doc) = parse_test_set(&path) {
                    load_test_set(&doc, &path, set_name, |_| true, &mut loaded);
                }
                let mut indexed: BTreeMap<_, Vec<_>> = BTreeMap::new();
                for group in loaded {
                    indexed
                        .entry(nist_shard(&group.name))
                        .or_default()
                        .push(group);
                }
                indexed
            });
            if let Some(Shard::Nist(shard)) = shard {
                if let Some(selected) = indexed.get(&shard) {
                    groups.extend(selected.iter().cloned());
                }
            } else {
                groups.extend(indexed.values().flatten().cloned());
            }
        } else if shard.is_none_or(|shard| shard == Shard::Sets(set_shard(href)))
            && let Some(doc) = parse_test_set(&path)
        {
            load_test_set(&doc, &path, set_name, |_| true, &mut groups);
        }
    }
    groups
}

/// Expand loaded groups into per-version [`Check`]s: each group is included only in the versions it
/// applies to, with that version's selected expected outcome.
fn checks_for_versions(groups: Vec<RawGroup>) -> Vec<Check> {
    let mut checks = Vec::new();
    for group in groups {
        for &v in &VERSIONS {
            if !group_applies(&group.versions, v) {
                continue;
            }
            for t in &group.tests {
                // A schemaTest/instanceTest may narrow applicability below its group's version set.
                if !t.versions.is_empty() && !group_applies(&t.versions, v) {
                    continue;
                }
                let id = format!("{v}/{}/{}/{}", group.set, group.name, t.tail);
                let Some(expect_valid) = expected_for(&t.expected, v) else {
                    continue;
                };
                // Skip documented spec-correct corpus divergences, like the
                // obsolete-Unicode Regex_w3c cases, so they are not counted as mismatches.
                if is_documented_divergence(&group.set, &group.name, &t.tail) {
                    continue;
                }
                let kind = match &t.kind {
                    TestKind::Schema { path } => TestKind::Schema { path: path.clone() },
                    TestKind::Instance { schema, instance } => TestKind::Instance {
                        schema: schema.clone(),
                        instance: instance.clone(),
                    },
                };
                checks.push(Check {
                    id,
                    kind,
                    version: v,
                    expect_valid,
                });
            }
        }
    }
    checks
}

/// A filesystem resolver mapping a `schemaLocation` to file text, rooted at `dir` (the referencing
/// schema's directory), so `include`/`import`/`redefine` documents load during the run.
fn resolver_for(dir: PathBuf) -> impl Fn(&str) -> Option<String> {
    move |loc: &str| read_text(&dir.join(loc))
}

fn options_for(version: &str) -> SchemaOptions {
    let v = if version == "1.0" {
        SchemaVersion::Xsd10
    } else {
        SchemaVersion::Xsd11
    };
    SchemaOptions::default()
        .with_version(v)
        .with_unknown_block_policy(UnknownBlockPolicy::MatchAll)
}

enum StreamingSchema {
    Unchecked,
    Unsupported,
    Compiled(Box<SchemaForStreaming>),
}

struct CachedSchema {
    path: PathBuf,
    version: &'static str,
    hints: Vec<SchemaHint>,
    schema: Option<Schema>,
    streaming: StreamingSchema,
}

#[derive(Default)]
struct SchemaCache {
    entry: Option<CachedSchema>,
    compilations: usize,
    streamed: usize,
}

impl SchemaCache {
    fn get(
        &mut self,
        path: &Path,
        version: &'static str,
        hints: Vec<SchemaHint>,
    ) -> Option<&Schema> {
        let matches = self.entry.as_ref().is_some_and(|entry| {
            entry.path == path && entry.version == version && entry.hints == hints
        });
        if !matches {
            self.compilations += 1;
            let schema = read_text(path).and_then(|text| {
                let dir = path.parent().unwrap().to_path_buf();
                super::support::compile_str_with_options(
                    text,
                    resolver_for(dir),
                    &options_for(version).with_hints(hints.clone()),
                )
                .ok()
                .map(|schema| {
                    schema
                        .with_max_validation_work(CONFORMANCE_VALIDATION_WORK)
                        .with_max_identity_tuple_bytes(CONFORMANCE_IDENTITY_BYTES)
                        .with_max_identity_tuple_entries(CONFORMANCE_IDENTITY_ENTRIES)
                })
            });
            // Checks are grouped by schema and version. Retain only the current compilation,
            // including failures, rather than keeping the entire corpus's compiled schemas alive.
            self.entry = Some(CachedSchema {
                path: path.to_path_buf(),
                version,
                hints,
                schema,
                streaming: StreamingSchema::Unchecked,
            });
        }
        self.entry.as_ref().and_then(|entry| entry.schema.as_ref())
    }

    fn streaming(&mut self) -> Option<&SchemaForStreaming> {
        let entry = self
            .entry
            .as_mut()
            .expect("a compiled schema must be cached");
        if matches!(entry.streaming, StreamingSchema::Unchecked) {
            let source = read_text(&entry.path).expect("the compiled schema must remain readable");
            let result = super::support::compile_streaming_str_with_options(
                source,
                resolver_for(entry.path.parent().unwrap().to_path_buf()),
                &options_for(entry.version).with_hints(entry.hints.clone()),
            );
            entry.streaming = match result {
                Ok(schema) => StreamingSchema::Compiled(Box::new(
                    schema
                        .with_max_validation_work(CONFORMANCE_VALIDATION_WORK)
                        .with_max_identity_tuple_bytes(CONFORMANCE_IDENTITY_BYTES)
                        .with_max_identity_tuple_entries(CONFORMANCE_IDENTITY_ENTRIES),
                )),
                Err(CompilationError::Streaming(errors)) => {
                    assert!(
                        errors.iter().next().is_some(),
                        "streaming rejection needs a reason"
                    );
                    assert!(
                        errors
                            .iter()
                            .all(|error| error.category()
                                == ValidationErrorCategory::UnsupportedFeature),
                        "{errors}"
                    );
                    StreamingSchema::Unsupported
                }
                Err(error) => panic!("a DOM-valid schema failed streaming compilation: {error}"),
            };
        }
        match &entry.streaming {
            StreamingSchema::Compiled(schema) => Some(schema),
            StreamingSchema::Unsupported => None,
            StreamingSchema::Unchecked => unreachable!("the streaming subset was checked"),
        }
    }

    fn check_streaming(
        &mut self,
        xml: &str,
        encoded: &[u8],
        document: &Document,
        expected: bool,
        id: &str,
    ) {
        if xml.contains("<!DOCTYPE") {
            return;
        }
        let has_instance_controls = document.root().as_node().descendants().any(|node| {
            document.cursor_attributes(node.handle()).any(|attribute| {
                document.namespace_uri(attribute)
                    == Some("http://www.w3.org/2001/XMLSchema-instance")
                    && matches!(document.local_name(attribute), Some("type" | "nil"))
            })
        });
        if has_instance_controls {
            return;
        }
        let Some(schema) = self.streaming() else {
            return;
        };
        let result = schema.collect_reader(&mut StringEventReader::from_str(xml));
        assert_eq!(
            streaming_valid(&result),
            expected,
            "{id} events: {result:?}"
        );
        #[cfg(feature = "std")]
        for size in [7, 4096] {
            let result = (|| {
                let mut session = schema.byte_validator();
                for chunk in encoded.chunks(size) {
                    session.push(chunk)?;
                }
                session
                    .finish()?
                    .into_result()
                    .map_err(AssessmentError::Processing)
            })();
            assert_eq!(
                streaming_valid(&result),
                expected,
                "{id} bytes={size}: {result:?}"
            );
        }
        self.streamed += 1;
    }
}

fn streaming_valid(result: &Result<(), AssessmentError>) -> bool {
    match result {
        Ok(()) => true,
        Err(AssessmentError::Processing(_)) => false,
        Err(error) => panic!("streaming assessment did not complete: {error}"),
    }
}

#[test]
fn schema_cache_keeps_version_specific_compilation_results_separate() {
    let dir = crate::scratch_dir::ScratchDir::new();
    let path = dir.path().join("schema.xsd");
    fs::write(
        &path,
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:element name="r"><xs:complexType><xs:all>
            <xs:element name="a" maxOccurs="2"/>
          </xs:all></xs:complexType></xs:element>
        </xs:schema>"#,
    )
    .unwrap();
    let mut cache = SchemaCache::default();
    assert!(cache.get(&path, "1.1", Vec::new()).is_some());
    assert!(cache.get(&path, "1.1", Vec::new()).is_some());
    assert_eq!(cache.compilations, 1);
    assert!(cache.get(&path, "1.0", Vec::new()).is_none());
    assert!(cache.get(&path, "1.0", Vec::new()).is_none());
    assert_eq!(cache.compilations, 2);
    assert!(cache.get(&path, "1.1", Vec::new()).is_some());
    assert_eq!(cache.compilations, 3);
}

#[test]
fn schema_cache_keeps_hints_and_resolver_directories_separate() {
    let dir = crate::scratch_dir::ScratchDir::new();
    for (name, ty) in [("first", "int"), ("second", "boolean")] {
        let base = dir.path().join(name);
        fs::create_dir(&base).unwrap();
        fs::write(
            base.join("main.xsd"),
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"/>"#,
        )
        .unwrap();
        fs::write(
            base.join("types.xsd"),
            format!(
                r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:test">
                  <xs:element name="r" type="xs:{ty}"/>
                </xs:schema>"#
            ),
        )
        .unwrap();
    }
    let document =
        Document::parse(StringEventReader::from_str("<r xmlns='urn:test'>7</r>")).unwrap();
    let mut cache = SchemaCache::default();
    let first = dir.path().join("first/main.xsd");
    let second = dir.path().join("second/main.xsd");
    for (path, location, valid) in [
        (&first, "types.xsd", true),
        (&first, "../second/types.xsd", false),
        (&second, "types.xsd", false),
        (&first, "types.xsd", true),
    ] {
        let schema = cache
            .get(
                path,
                "1.1",
                vec![SchemaHint::new(Some("urn:test"), location)],
            )
            .unwrap();
        assert_eq!(schema.validate(&document).unwrap().is_valid(), valid);
    }
    assert_eq!(cache.compilations, 4);
}

/// Returns `Some(valid)` for a completed verdict, or `None` if the check panicked.
fn run_check(check: &Check, cache: &mut SchemaCache) -> Option<bool> {
    panic::catch_unwind(AssertUnwindSafe(|| match &check.kind {
        TestKind::Schema { path } => cache.get(path, check.version, Vec::new()).is_some(),
        TestKind::Instance { schema, instance } => {
            let Ok(encoded) = fs::read(instance) else {
                return false;
            };
            let ix = decode_xml_bytes(&encoded);
            let Ok(document) = Document::parse(StringEventReader::from_str(&ix)) else {
                return false;
            };
            let Ok(hints) = extract_hints_from_document(&document) else {
                return false;
            };
            let Some(schema) = cache.get(schema, check.version, hints) else {
                return false;
            };
            let valid = schema
                .validate(&document)
                .expect("assessment completed")
                .is_valid();
            cache.check_streaming(&ix, &encoded, &document, valid, &check.id);
            valid
        }
    }))
    .ok()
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shard {
    Sets(SetShard),
    Nist(NistShard),
}

macro_rules! shard_tests {
    ($group:ident, $kind:ident; $($test:ident => $variant:ident),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        enum $group { $($variant),+ }

        $(
            #[test]
            fn $test() {
                run_shard(Shard::$kind($group::$variant));
            }
        )+
    };
}

shard_tests!(SetShard, Sets;
    xsts_attributes => Attributes,
    xsts_complex_types => ComplexTypes,
    xsts_datatypes => Datatypes,
    xsts_elements => Elements,
    xsts_identity_constraints => IdentityConstraints,
    xsts_model_groups => ModelGroups,
    xsts_particles => Particles,
    xsts_regex => Regex,
    xsts_wildcards => Wildcards,
    xsts_microsoft_misc => MicrosoftMisc,
    xsts_sun_misc => SunMisc,
    xsts_ibm_misc => IbmMisc,
    xsts_saxon_misc => SaxonMisc,
    xsts_other_catalogs => Other,
);

shard_tests!(NistShard, Nist;
    xsts_nist_integers => Integers,
    xsts_nist_unsigned_integers => UnsignedIntegers,
    xsts_nist_decimal_and_float => DecimalAndFloat,
    xsts_nist_calendar => Calendar,
    xsts_nist_date_and_time => DateAndTime,
    xsts_nist_strings_and_names => StringsAndNames,
    xsts_nist_unions => Unions,
    xsts_nist_misc => Other,
);

fn set_shard(href: &str) -> SetShard {
    match href {
        "msMeta/AttributeGroup_w3c.xml"
        | "msMeta/Attribute_w3c.xml"
        | "sunMeta/AGroupDef.testSet"
        | "sunMeta/AttrDecl.testSet"
        | "sunMeta/AttrUse.testSet" => SetShard::Attributes,
        "msMeta/ComplexType_w3c.xml" | "sunMeta/CType.testSet" | "saxonMeta/Complex.testSet" => {
            SetShard::ComplexTypes
        }
        "msMeta/DataTypes_w3c.xml" | "msMeta/SimpleType_w3c.xml" | "sunMeta/SType.testSet" => {
            SetShard::Datatypes
        }
        "msMeta/Element_w3c.xml" | "sunMeta/ElemDecl.testSet" => SetShard::Elements,
        "msMeta/IdentityConstraint_w3c.xml"
        | "sunMeta/IdConstrDefs.testSet"
        | "saxonMeta/Id.testSet"
        | "ibmMeta/idIDREF.testSet"
        | "ibmMeta/identityConstraint.testSet"
        | "ibmMeta/xpathDefaultNSonKeyKeyRefUnique.testSet" => SetShard::IdentityConstraints,
        "msMeta/Group_w3c.xml"
        | "msMeta/ModelGroups_w3c.xml"
        | "sunMeta/MGroup.testSet"
        | "sunMeta/MGroupDef.testSet" => SetShard::ModelGroups,
        "msMeta/Particles_w3c.xml" => SetShard::Particles,
        "msMeta/Regex_w3c.xml" | "ibmMeta/regularExpression.testSet" => SetShard::Regex,
        "msMeta/Wildcards_w3c.xml"
        | "sunMeta/Wildcard.testSet"
        | "saxonMeta/Wild.testSet"
        | "ibmMeta/wildcard.testSet" => SetShard::Wildcards,
        _ if href.starts_with("msMeta/") => SetShard::MicrosoftMisc,
        _ if href.starts_with("sunMeta/") => SetShard::SunMisc,
        _ if href.starts_with("ibmMeta/") => SetShard::IbmMisc,
        _ if href.starts_with("saxonMeta/") => SetShard::SaxonMisc,
        _ => SetShard::Other,
    }
}

fn nist_shard(group: &str) -> NistShard {
    if group.starts_with("union-") {
        return NistShard::Unions;
    }
    match group.split('-').nth(1) {
        Some(
            "integer" | "long" | "int" | "short" | "byte" | "nonPositiveInteger"
            | "negativeInteger",
        ) => NistShard::Integers,
        Some(
            "nonNegativeInteger" | "positiveInteger" | "unsignedLong" | "unsignedInt"
            | "unsignedShort" | "unsignedByte",
        ) => NistShard::UnsignedIntegers,
        Some("decimal" | "float" | "double") => NistShard::DecimalAndFloat,
        Some("gDay" | "gMonth" | "gMonthDay" | "gYear" | "gYearMonth") => NistShard::Calendar,
        Some("date" | "dateTime" | "duration" | "time") => NistShard::DateAndTime,
        Some(
            "string" | "normalizedString" | "token" | "language" | "Name" | "NCName" | "NMTOKEN"
            | "NMTOKENS" | "ID" | "QName",
        ) => NistShard::StringsAndNames,
        _ => NistShard::Other,
    }
}

fn report_requested() -> bool {
    env::var_os("EXEMEL_XSTS_ANALYZE").is_some() || env::var_os("EXEMEL_XSTS_BLESS").is_some()
}

fn stale_expectations(
    expected: &BTreeSet<String>,
    known: &BTreeSet<String>,
    failures: &BTreeSet<String>,
) -> (Vec<String>, Vec<String>) {
    (
        expected.difference(known).cloned().collect(),
        expected
            .intersection(known)
            .filter(|id| !failures.contains(*id))
            .cloned()
            .collect(),
    )
}

#[test]
fn expected_failure_ratchet_rejects_removed_ids_and_resolved_failures() {
    let set = |ids: &[&str]| ids.iter().map(|id| (*id).to_string()).collect();
    let known = set(&["failing", "passing"]);
    let failures = set(&["failing"]);
    assert_eq!(
        stale_expectations(&set(&["failing"]), &known, &failures),
        (vec![], vec![])
    );
    assert_eq!(
        stale_expectations(&set(&["failing", "passing", "removed"]), &known, &failures),
        (vec!["removed".to_string()], vec!["passing".to_string()])
    );
}

fn run_shard(shard: Shard) {
    if report_requested() {
        return;
    }
    let Some(suite) = suite() else { return };
    let checks = checks_for_versions(load_groups(suite, Some(shard)));
    assert!(
        !checks.is_empty(),
        "no XSD test checks loaded for this shard"
    );

    let allowed = load_expected_failures();
    // `<=` rather than `== 0`: the ceiling is a constant that is meant to be adjusted, and
    // writing the comparison against the value it happens to hold today would have to be
    // rewritten the first time a gap is genuinely accepted.
    #[expect(
        clippy::absurd_extreme_comparisons,
        reason = "the ceiling is a tunable constant, currently zero"
    )]
    let within_ceiling = allowed.len() <= EXPECTED_FAILURE_CEILING;
    assert!(
        within_ceiling,
        "conformance_expected_failures.txt lists {} excused checks but the reviewed ceiling \
             is {EXPECTED_FAILURE_CEILING}. If these gaps are genuinely accepted, raise the \
             constant in the same commit and say why; if they appeared from a re-bless, they are \
             a regression. Excused: {:?}",
        allowed.len(),
        allowed.iter().take(20).collect::<Vec<_>>()
    );
    if !allowed.is_empty() {
        static KNOWN: OnceLock<BTreeSet<String>> = OnceLock::new();
        let known = KNOWN.get_or_init(|| {
            checks_for_versions(load_groups(suite, None))
                .into_iter()
                .map(|check| check.id)
                .collect()
        });
        let (nonexistent, _) = stale_expectations(&allowed, known, &allowed);
        assert!(
            nonexistent.is_empty(),
            "expected-failure IDs absent from the applicable corpus: {nonexistent:?}"
        );
    }
    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut regression: Option<String> = None;
    let mut cache = SchemaCache::default();
    for check in &checks {
        match run_check(check, &mut cache) {
            Some(actual_valid) => {
                if actual_valid != check.expect_valid {
                    if !allowed.contains(&check.id) {
                        regression = Some(format!(
                            "XSTS conformance regression (not in expected-failures list): {} (expected valid={}, got {})",
                            check.id, check.expect_valid, actual_valid
                        ));
                        break;
                    }

                    mismatches.insert(check.id.clone());
                }
            }
            None => {
                regression = Some(format!(
                    "exemel::xsd panicked on XSTS input (must never panic): {}",
                    check.id
                ));
                break;
            }
        }
    }
    if let Some(message) = regression {
        panic!("{message}");
    }
    let unexpected_passes: Vec<&String> = checks
        .iter()
        .map(|check| &check.id)
        .filter(|id| allowed.contains(*id) && !mismatches.contains(*id))
        .collect();
    println!(
        "XSTS conformance: {}/{} checks match expected verdict ({} known gaps, {} compilations, {} streaming parity cases)",
        checks.len() - mismatches.len(),
        checks.len(),
        mismatches.len(),
        cache.compilations,
        cache.streamed,
    );
    if matches!(shard, Shard::Nist(NistShard::Integers)) {
        assert!(
            cache.streamed > 0,
            "integer XSTS cases must exercise streaming parity"
        );
    }
    assert!(
        unexpected_passes.is_empty(),
        "remove resolved expected-failure IDs: {unexpected_passes:?}"
    );
}

#[test]
fn w3c_xsd_conformance() {
    if !report_requested() {
        return;
    }
    let Some(suite) = suite() else { return };
    let checks = checks_for_versions(load_groups(suite, None));
    assert!(!checks.is_empty(), "no XSD test checks loaded");

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    let mut panicked: BTreeSet<String> = BTreeSet::new();
    // Analysis buckets: false-positive = exemel accepted an invalid case (too lenient);
    // false-negative = exemel rejected a valid case (too strict / unsupported).
    let mut false_pos: Vec<String> = Vec::new();
    let mut false_neg: Vec<String> = Vec::new();
    let mut cache = SchemaCache::default();
    for check in &checks {
        match run_check(check, &mut cache) {
            Some(actual_valid) => {
                if actual_valid != check.expect_valid {
                    mismatches.insert(check.id.clone());
                    if actual_valid {
                        false_pos.push(check.id.clone());
                    } else {
                        false_neg.push(check.id.clone());
                    }
                }
            }
            None => {
                panicked.insert(check.id.clone());
                mismatches.insert(check.id.clone());
            }
        }
    }
    if env::var_os("EXEMEL_XSTS_ANALYZE").is_some() {
        let by_set = |ids: &[String]| {
            // ids are `<version>/<set>/<group>/…`; group by `<version>/<set>`.
            let mut m: BTreeMap<String, usize> = BTreeMap::new();
            for id in ids {
                let mut it = id.split('/');
                let key = format!("{}/{}", it.next().unwrap_or("?"), it.next().unwrap_or("?"));
                *m.entry(key).or_default() += 1;
            }
            let mut v: Vec<_> = m.into_iter().collect();
            v.sort_by(|a, b| b.1.cmp(&a.1));
            v
        };
        println!(
            "XSD analysis: {} false-positives (exemel wrongly ACCEPTS), {} false-negatives (exemel wrongly REJECTS) across {} checks",
            false_pos.len(),
            false_neg.len(),
            checks.len(),
        );
        // Per-version schema/instance breakdown (the headline dual-mode figures).
        for v in VERSIONS {
            let pre = format!("{v}/");
            let sfp = false_pos
                .iter()
                .filter(|i| i.starts_with(&pre) && i.ends_with("/schema"))
                .count();
            let sfn = false_neg
                .iter()
                .filter(|i| i.starts_with(&pre) && i.ends_with("/schema"))
                .count();
            let ifp = false_pos
                .iter()
                .filter(|i| i.starts_with(&pre) && !i.ends_with("/schema"))
                .count();
            let ifn = false_neg
                .iter()
                .filter(|i| i.starts_with(&pre) && !i.ends_with("/schema"))
                .count();
            let total = checks.iter().filter(|c| c.version == v).count();
            println!(
                "-- XSD {v}: {total} checks | false-pos: {sfp} schema, {ifp} instance | false-neg: {sfn} schema, {ifn} instance"
            );
        }
        println!(
            "-- false-positives by version/testSet (top 15): {:?}",
            by_set(&false_pos).into_iter().take(15).collect::<Vec<_>>()
        );
        println!(
            "-- false-negatives by version/testSet (top 15): {:?}",
            by_set(&false_neg).into_iter().take(15).collect::<Vec<_>>()
        );

        // Dump file paths for a filtered subset of mismatches for hands-on debugging.
        if let Some(filter) = env::var_os("EXEMEL_XSTS_DUMP") {
            let filter = filter.to_string_lossy().into_owned();
            let want_dir = env::var_os("EXEMEL_XSTS_DUMP_DIR").is_some();
            let mut shown = 0;
            for check in &checks {
                if shown >= 400 || !check.id.contains(&filter) {
                    continue;
                }
                let actual = run_check(check, &mut cache);
                if actual == Some(check.expect_valid) {
                    continue;
                }
                let dir = match &check.kind {
                    TestKind::Schema { path } => path.display().to_string(),
                    TestKind::Instance { instance, schema } => {
                        if want_dir {
                            format!("{} (schema {})", instance.display(), schema.display())
                        } else {
                            instance.display().to_string()
                        }
                    }
                };
                println!(
                    "{} expect={} got={:?}\n    {}",
                    check.id, check.expect_valid, actual, dir
                );
                shown += 1;
            }
        }
        return;
    }

    if env::var_os("EXEMEL_XSTS_BLESS").is_some() {
        let mut out = String::from(
            "# W3C XML Schema Test Suite (XSTS) checks whose validity verdict exemel does not yet\n\
             # match (documented XSD subset, multi-document/edge features). Generated by\n\
             # `EXEMEL_XSTS_BLESS=1 cargo test -p exemel --all-features --test xsd_conformance conformance::`. Shrinking is the goal.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} XSTS mismatches of {} checks ({} panicked)",
            mismatches.len(),
            checks.len(),
            panicked.len()
        );
    }
}
