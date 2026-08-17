//! Metabench benchmarks for ISO Schematron validation: compiling a schema and validating a document
//! (assert/report rule evaluation, which runs an XPath per rule per node).

#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::doc_markdown,
    clippy::format_push_string,
    reason = "test, example, and benchmark code"
)]

use std::hint::black_box;

use exemel::dom::{Document, ReadOnlyDocument};

use exemel::schematron::Schematron;

use metabench::__private::gungraun::{Dhat, DhatMetric, LibraryBenchmarkConfig};

#[path = "counted_navigator.rs"]
mod counted_navigator;

#[path = "support/fanout.rs"]
mod fanout;

#[path = "support/locations.rs"]
mod location_fixture;

use fanout::{Fixture, fixture};

const SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern>
    <rule context="item">
      <assert test="@price">item must have a price</assert>
      <report test="@price &lt; 0">negative price</report>
      <assert test="title">item must have a title</assert>
    </rule>
  </pattern>
</schema>"#;

const DOCUMENT_REF_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <let name="external" value="count(document('aux.xml')/aux/item)"/>
      <pattern><rule context="item"><assert test="$external = 2">invalid external document</assert></rule></pattern>
    </schema>"#;

// An abstract pattern (`is-a` + `<param>` `$name` substitution) and an abstract rule (`<extends>`),
// expanded at compile time — the pattern/rule-inlining path, distinct from a schema with no
// abstractions.
const ABSTRACT_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern abstract="true" id="required-attr">
    <rule abstract="true" id="common">
      <assert test="@id">missing id</assert>
    </rule>
    <rule context="$element">
      <extends rule="common"/>
      <assert test="@$attr">missing $attr</assert>
    </rule>
  </pattern>
  <pattern is-a="required-attr">
    <param name="element" value="item"/>
    <param name="attr" value="price"/>
  </pattern>
</schema>"#;

// Multiple `<phase>` elements with phase-level `<let>` variables and per-phase `<active>` pattern
// selection — the phase-resolution and phase-scoped-variable path, run with a named phase.
const PHASE_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" defaultPhase="full">
  <phase id="basic"><active pattern="p-id"/></phase>
  <phase id="full">
    <let name="threshold" value="10"/>
    <active pattern="p-id"/>
    <active pattern="p-qty"/>
  </phase>
  <pattern id="p-id">
    <rule context="item"><assert test="@id">missing id</assert></rule>
  </pattern>
  <pattern id="p-qty">
    <rule context="item"><assert test="@qty &gt; $threshold">qty too low</assert></rule>
  </pattern>
</schema>"#;

// `<diagnostics>`/`<diagnostic>` referenced via `@diagnostics`, surfaced on
// `ValidationMessage::diagnostics` — the diagnostic-message-attachment path, exercised on the
// failure branch so the attachment code actually runs.
const DIAG_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <pattern>
    <rule context="item">
      <assert test="@price" diagnostics="d-price">missing price</assert>
    </rule>
  </pattern>
  <diagnostics>
    <diagnostic id="d-price">Item <name/> has no price attribute.</diagnostic>
  </diagnostics>
</schema>"#;

// Schema-, phase-, and rule-level `<let>` variables, where an abstract pattern's rule-level `<let>`
// references a schema-level variable ($expected -> $expected2) — the variable-context-chaining
// path.
const LETS_SCHEMA: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
  <let name="min" value="0"/>
  <pattern>
    <rule context="item">
      <let name="local" value="@price * 2"/>
      <assert test="$local &gt;= $min">price too low</assert>
    </rule>
  </pattern>
</schema>"#;

const RULE_LET_NODE_COUNT: usize = 30_000;

const SCHEMATRON_GROUP: &str = "schematron_group";

#[path = "../../tests/schematron/support/collected.rs"]
mod schematron_collected;

use schematron_collected::CollectValidation;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::{consuming_benchmark, prepared_benchmark};
use criterion::Criterion;
use exemel::compile::CompilationStep;
use exemel::schematron::CompilationError;
use exemel::schematron::MessageKind;
use exemel::schematron::ValidationItem;
use exemel::schematron::ValidationOptions;
use exemel::stream::adapters::StringEventReader;

// Keep generated native adapters in the module that calls metabench::main!.
include!("validation.rs");
include!("fragments.rs");
include!("namespaces.rs");
include!("compilation.rs");
include!("phases.rs");
include!("diagnostics.rs");
include!("variables.rs");
include!("scaling.rs");
include!("locations.rs");
include!("streaming.rs");
include!("representative.rs");
include!("registration.rs");

metabench::main!(
    criterion = register,
    benchmarks = [
        REPRESENTATIVE_MUTABLE,
        REPRESENTATIVE_READONLY,
        SVRL_RENDERING,
        STREAM_BYTES,
        STREAM_EVENTS,
        LOCATION_DOM,
        LOCATION_CHECKED,
        LOCATION_READ_ONLY,
        LOCATION_TEXT,
        BENCH_COMPILE,
        BENCH_VALIDATE,
        BENCH_VALIDATE_OWNED,
        BENCH_COMPILE_ABSTRACT,
        BENCH_VALIDATE_ABSTRACT,
        BENCH_VALIDATE_PHASE,
        BENCH_VALIDATE_DIAGNOSTICS,
        BENCH_VALIDATE_LETS,
        BENCH_VALIDATE_RULE_LET_INHERITED,
        BENCH_VALIDATE_RULE_LET_INHERITED_ALLOCATIONS,
        BENCH_VALIDATE_RULES_PER_PATTERN,
        BENCH_VALIDATE_PATTERN_COUNT,
        BENCH_VALIDATE_PATTERN_COUNT_READ_ONLY,
        BENCH_VALIDATE_UNSHARED_RULES,
        BENCH_COMPILE_SCALE,
        BENCH_VALIDATE_SCALE,
        BENCH_VALIDATE_SCALE_READ_ONLY,
        BENCH_VALIDATE_FRAGMENT_SOURCE_BORROWED,
        BENCH_VALIDATE_FRAGMENT_COUNT,
        BENCH_VALIDATE_NAMESPACE_COUNT,
        BENCH_VALIDATE_DOCUMENT_REFERENCE,
        BENCH_FANOUT,
    ]
);
