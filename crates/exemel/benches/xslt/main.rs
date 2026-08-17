//! Metabench benchmarks for XSLT transformation.

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    reason = "test, example, and benchmark code"
)]

#[cfg(feature = "xslt")]
#[path = "../../tests/xslt/support/collected.rs"]
mod xslt_collected;

#[path = "support/dispatch_fixtures.rs"]
mod dispatch_fixtures;

#[path = "support/interpreter_fixtures.rs"]
#[expect(
    dead_code,
    reason = "generated styles also serve separate interpreter studies"
)]
mod interpreter_fixtures;
use interpreter_fixtures::{AVT_SHEET, MODE_SHEET};

use std::hint::black_box;

#[cfg(feature = "xslt")]
use xslt_collected::CollectTransform as _;

use core::fmt::Write as _;

use exemel::dom::Document;

use exemel::xslt::{Stylesheet, TransformationOptions};

use criterion::Criterion;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::CompilationError;
use metabench::__private::gungraun::{Dhat, DhatMetric, LibraryBenchmarkConfig};

fn workload_heap_config() -> LibraryBenchmarkConfig {
    // Keep the workload frame visible through nested evaluator and host calls.
    let mut config = LibraryBenchmarkConfig::default();
    config.tool(Dhat::with_args(["--num-callers=256"]));
    config
}

const SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// A stylesheet with many name-matched templates, dispatched via apply-templates: exercises the
// template-match dispatch path (O3) rather than the for-each body walk (O2).
const DISPATCH_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:apply-templates select="/root/*"/></out></xsl:template>
  <xsl:template match="a"><a><xsl:value-of select="."/></a></xsl:template>
  <xsl:template match="b"><b><xsl:value-of select="."/></b></xsl:template>
  <xsl:template match="c"><c><xsl:value-of select="."/></c></xsl:template>
  <xsl:template match="d"><d><xsl:value-of select="."/></d></xsl:template>
  <xsl:template match="e"><e><xsl:value-of select="."/></e></xsl:template>
  <xsl:template match="f"><f><xsl:value-of select="."/></f></xsl:template>
  <xsl:template match="g"><g><xsl:value-of select="."/></g></xsl:template>
  <xsl:template match="h"><h><xsl:value-of select="."/></h></xsl:template>
</xsl:stylesheet>"#;

const SORT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:sort select="@k" data-type="number" order="descending"/><n><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// `xsl:if test="note"` over items each with many `note` children: the existence test
// short-circuits at the first matching child instead of collecting all of them.
const IF_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:if test="note"><n><xsl:value-of select="@id"/></n></xsl:if></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// `xsl:key` + `key()`: builds the key index once, then does an indexed lookup per item.
const KEY_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:key name="byk" match="item" use="@k"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="count(key('byk', @k))"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// Named-template recursion via `xsl:call-template` with `xsl:with-param` (deep call stack + param
// binding on each frame).
const RECURSE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:call-template name="count"><xsl:with-param name="n" select="20"/></xsl:call-template></out></xsl:template>
  <xsl:template name="count"><xsl:param name="n"/><xsl:if test="$n &gt; 0"><x><xsl:value-of select="$n"/></x><xsl:call-template name="count"><xsl:with-param name="n" select="$n - 1"/></xsl:call-template></xsl:if></xsl:template>
</xsl:stylesheet>"#;

// `xsl:copy-of` of a large subtree per item (deep structural copy into the result tree).
const COPY_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:copy-of select="."/></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// Attribute-value-template-heavy output: several `{…}` expressions evaluated per emitted attribute.

// --- Instruction-family coverage: xsl:choose, xsl:number, modes, xsl:copy, EXSLT, output ---------

// `xsl:choose`/`xsl:when`/`xsl:otherwise` with several branches, exercising branch-condition
// evaluation order.
const CHOOSE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:choose>
    <xsl:when test="@k mod 5 = 0"><five><xsl:value-of select="."/></five></xsl:when>
    <xsl:when test="@k mod 3 = 0"><three><xsl:value-of select="."/></three></xsl:when>
    <xsl:when test="@k mod 2 = 0"><two><xsl:value-of select="."/></two></xsl:when>
    <xsl:otherwise><other><xsl:value-of select="."/></other></xsl:otherwise>
  </xsl:choose></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// `xsl:number` (single-level, from-document-order counting) over many siblings.
const NUMBER_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:number/><xsl:text>:</xsl:text><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// `xsl:apply-templates` with an explicit `mode`, exercising mode-qualified template dispatch
// (distinct from the unmoded name-dispatch measured by `dispatch`).

// `xsl:copy` (shallow: current node only, no descendants) contrasted with `copy_of_subtrees`'s deep
// `xsl:copy-of`.
const COPY_SHALLOW_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:copy><xsl:value-of select="@id"/></xsl:copy></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// An EXSLT `math:` function (`math:sqrt`) called per item, exercising extension-function dispatch.
const EXSLT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:math="http://exslt.org/math">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="math:sqrt(@k)"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// Output serialization with text needing escaping (`&`, `<`, `>`, quotes) in both element content
// and attribute values, exercising the serializer's escaping path over many nodes.
const SERIALIZE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n attr="{.}"><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// The control: no global variable at all.
const GLOBAL_ABSENT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// The same transform, with a whole-document node-set global that is *never referenced*. Any
// difference from the control is pure per-evaluation context overhead, since no expression in the
// stylesheet can observe the variable. This is the sharpest available evidence for a context
// rebuild that copies globals whether or not they are used.
const GLOBAL_UNUSED_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:variable name="all" select="//item"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// Read the whole-document global once per item.
const GLOBAL_USED_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:variable name="all" select="//item"/>
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:value-of select="count($all)"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// A content-bodied `xsl:variable` — a result-tree fragment — bound once per item and used only
// for its string value. Nothing here needs a tree, so this is the case that pays for the general
// mechanism without using it.
const RTF_STRING_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:variable name="v"><w><xsl:value-of select="."/></w></xsl:variable><n><xsl:value-of select="$v"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// The same fragment, navigated through `exsl:node-set`. This one genuinely needs a tree, so the
// pair bounds what a string-only fast path could save: the difference is the part of the cost that
// only the node-set case requires.
//
// Both fragment ladders stop at 2 000. Unlike the global-variable case they are cleanly linear
// (9.9x per 10x at both steps), so a third point costs two billion instructions to confirm a shape
// two points already agree on.
const RTF_NODESET_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><xsl:variable name="v"><w><xsl:value-of select="."/></w></xsl:variable><n><xsl:value-of select="exsl:node-set($v)/w"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

// The ladder here stops at 2 000 rather than the 20 000 the other scales reach, and gains a middle
// point instead. Both numbering forms turn out to be superlinear, so a 20 000-element case would
// cost on the order of 50 billion instructions under Callgrind — hours of CI time, twice per PR,
// to confirm a shape three cheap points already establish.
// `xsl:number level="any"`, which counts every preceding node in the document rather than only
// preceding siblings. `number` above measures the default `level="single"`; this is the ladder
// that shows whether the "any" form rescans, in which case the two diverge in shape and not just
// in constant factor.
const NUMBER_ANY_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:number level="any"/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_SINGLE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n><xsl:number/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_EXPLICIT_SINGLE: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:number count="item"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_EXPLICIT_ANY: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:number level="any" count="item"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_DYNAMIC: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:number level="any" count="item[@selected='yes']"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_DYNAMIC_SINGLE: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:number count="item[@selected='yes']"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const NUMBER_NESTED_SIBLING_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="//tail"><xsl:number/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const FORMAT_NUMBER_SHARED_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="format-number(., '#,##0.00')"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const FORMAT_NUMBER_VARIED_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="format-number(., @picture)"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

// Compile once and transform many small documents to expose per-transform stylesheet work.
const TRANSFORM_MANY_TEMPLATES: usize = 64;

const TRANSFORM_MANY_DOCS: usize = 48;

const GENERATE_ID_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="generate-id(.)"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const DOCUMENT_EXTERNAL_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:template match="/"><xsl:for-each select="/root/item"><xsl:value-of select="document(concat('lookup', '.xml'))/lookup/value[@id='target']"/><xsl:text>|</xsl:text></xsl:for-each></xsl:template>
</xsl:stylesheet>"#;

const LOOKUP_DOCUMENT: &str = r#"<lookup>
  <value id="a">alpha</value><value id="b">beta</value><value id="c">gamma</value>
  <value id="d">delta</value><value id="target">found</value><value id="e">epsilon</value>
  <value id="f">zeta</value><value id="g">eta</value><value id="h">theta</value>
</lookup>"#;

const VARIABLE_RICH_EXTERNAL_DOCUMENTS: usize = 200;

const WHITESPACE_DEPTH_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="text"/>
  <xsl:strip-space elements="*"/>
  <xsl:template match="/"><xsl:value-of select="count(//text())"/></xsl:template>
</xsl:stylesheet>"#;

const XSLT_GROUP: &str = "xslt_group";

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};

// Keep generated native adapters in the module that calls metabench::main!.
include!("transformation.rs");
include!("templates.rs");
include!("sorting.rs");
include!("keys.rs");
include!("output.rs");
include!("compilation.rs");
include!("numbering.rs");
include!("variables.rs");
include!("documents.rs");
include!("bound_functions.rs");
include!("scopes.rs");
include!("streaming.rs");
include!("representative.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        XPATH_RESUMABLE_HOST_CALLS,
        XPATH_RESUMABLE_DOCUMENT_CALLS,
        REPRESENTATIVE_STORES,
        STREAM_BYTES,
        STREAM_EVENTS,
        TRANSFORM,
        DISPATCH,
        SORT,
        IF_EXISTENCE,
        KEY_LOOKUP,
        NAMED_TEMPLATE_RECURSION,
        COPY_OF_SUBTREES,
        ATTRIBUTE_VALUE_TEMPLATES,
        PARSE_ONLY,
        TRANSFORM_EXECUTE_ONLY,
        CHOOSE,
        NUMBER,
        APPLY_TEMPLATES_MODES,
        COPY_SHALLOW,
        EXSLT_FUNCTION,
        OUTPUT_SERIALIZATION,
        PARSE_SCALE,
        TRANSFORM_SCALE,
        GLOBAL_ABSENT,
        GLOBAL_UNUSED,
        GLOBAL_USED,
        GLOBAL_USED_FIRST,
        GLOBAL_USED_LAST,
        GLOBAL_INSTRUCTIONS,
        GLOBAL_WIDTH,
        GLOBAL_WIDTH_MANY,
        RTF_STRING_ONLY,
        RTF_NODE_SET,
        NUMBER_LEVEL_SINGLE_SCALE,
        NUMBER_LEVEL_ANY_SCALE,
        EXPLICIT_SINGLE_SCALE,
        EXPLICIT_ANY_SCALE,
        EXPLICIT_DYNAMIC_CONTROL,
        EXPLICIT_DYNAMIC_SINGLE_CONTROL,
        NUMBER_NESTED_SIBLING_SCALE,
        NUMBER_NESTED_SIBLING_ALLOCATIONS,
        FORMAT_NUMBER_SHARED_SCALE,
        FORMAT_NUMBER_VARIED_SCALE,
        FORMAT_NUMBER_SHARED_ALLOCATIONS,
        FORMAT_NUMBER_VARIED_ALLOCATIONS,
        TRANSFORM_MANY,
        GENERATE_ID_SCALE,
        DOCUMENT_EXTERNAL_SCALE,
        DOCUMENT_UNIQUE_SCALE,
        DOCUMENT_UNIQUE_ID_SCALE,
        HOST_FUNCTION_SCALE,
        BOUND_KEY_SCALE,
        BOUND_FORMAT_NUMBER_SCALE,
        LOCALS_IN_SCOPE,
        PARAMETERS_IN_SCOPE,
        LOCALS_WIDTH,
        DOCUMENT_EXTERNAL_ALLOCATIONS,
        BENCH_VARIABLE_RICH_EXTERNAL_DOCUMENTS,
        VARIABLE_RICH_EXTERNAL_DOCUMENT_ALLOCATIONS,
        DOCUMENT_SELF,
        DOCUMENT_SELF_ALLOCATIONS,
        WHITESPACE_STRIP_DEPTH,
        DISPATCH_TEMPLATE_SCALE,
        KEY_GROUP_FIRST_SCALE,
        KEY_GROUP_COUNT_SCALE,
        BUILTIN_TEXT_RULE,
        XSLT_BODY,
        WIDE_ATTRIBUTES,
        TEXT_SORT,
    ]
);
