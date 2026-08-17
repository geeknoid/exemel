# Exemel benchmarks

This directory contains the benchmark targets of the `exemel` crate.
Metabench runs 20 of the targets under a measurement engine that you select.
The other 24 targets are separate diagnostic programs.
Every target except `xslt_pull_profile` requires `internal-bench`.
This unsupported feature exposes measurement helpers to the benchmarks.
`--all-features` enables the features of every target.

## Targets

These Metabench targets measure the main operations:

| Area | Targets |
| --- | --- |
| Reading | `reader`, `reader_attribute_comparisons`, `simd` |
| Writing | `writer` |
| Workloads and comparisons | `core`, `core_pipeline`, `core_comparisons`, `core_capabilities`, `core_adversarial` |
| Document trees | `dom`, `dom_construction`, `dom_traversal` |
| XPath and XSLT | `xpath`, `xslt` |
| Canonical XML and signatures | `c14n`, `c14n_dimensions`, `dsig` |
| Validation | `xsd`, `schematron` |
| Rust value mapping | `serialization` |

The `serialization` target covers derived struct serialization and typed event mapping.
Its event-mapping cases separate prepared decoding, parsing with decoding, streamed output, and retained output.
The `core_adversarial` target covers runtime field dispatch and procedural macro expansion.
PERF.md does not include the `serialization` target.

These targets are diagnostic programs:

| Kind | Targets |
| --- | --- |
| Memory | `core_memory`, `core_adversarial_memory`, `core_performance_memory`, `core_processor_memory`, `core_streaming_memory`, `reader_attribute_memory`, `reader_stream_memory`, `dom_reference_memory`, `xslt_number_picture_memory`, `c14n_memory`, `c14n_staging_memory`, `xsd_memory`, `xsd_resident_memory`, `xsd_enumeration_memory`, `schematron_memory`, `schematron_fragment_memory` |
| Profiles and probes | `core_diagnostics`, `core_layout`, `core_performance_profile`, `core_profiling`, `core_processor_qualification`, `dsig_navigator`, `dsig_events`, `xslt_pull_profile` |

Some diagnostic programs, such as `xsd_resident_memory`, require arguments.
Without arguments, such a program prints the arguments that it requires and exits.

## Run a benchmark

Run all commands from the repository root.
Build and run with `--all-features`.
Select one benchmark target at a time.
Select an engine explicitly.
Without an engine selection, Metabench can run several engines, including Valgrind.
To measure time, instruction counts, or allocations, use one of these commands:

```sh
cargo bench -p exemel --all-features --bench reader -- --criterion
cargo bench -p exemel --all-features --bench reader -- --gungraun
cargo bench -p exemel --all-features --bench reader -- --allocations
```

Criterion test mode runs each selected operation once.
The dev profile avoids an optimized benchmark build.
To run each operation once without an optimized build, use this command:

```sh
cargo bench -p exemel --profile dev --all-features --bench reader -- \
  --criterion --criterion-arg=--test --no-output --timeout 60s
```

Do not use dev-profile timings as performance results.
For comparisons, use optimized builds and the same feature selection.
On a shared machine, set `CARGO_BUILD_JOBS` to limit build concurrency.

## Generate PERF.md

The script `crates/exemel/scripts/perf_report.rs` measures instruction counts and writes `crates/exemel/docs/PERF.md`.
It measures `core_comparisons`, `core_capabilities`, `core_adversarial`, `reader_attribute_comparisons`, `dom_construction`, `dom_traversal`, and `reader`.
It adds heap figures from `core_memory` and `reader_stream_memory`.
The script itself requires a nightly toolchain.
Benchmark builds use stable Rust, unless `--toolchain` selects another toolchain.

To generate the report, do these steps:

1. Install Valgrind and `gungraun-runner`.
2. Install a nightly toolchain and a stable toolchain.
3. Keep the CPU flags of the repository, or set `RUSTFLAGS` explicitly for reproducible measurements.
4. From the repository root, run the script:

```sh
cargo +nightly -Zscript crates/exemel/scripts/perf_report.rs
```

The repository CPU flags are in `.cargo/config.toml`.
The script builds the reader targets a second time with an empty `RUSTFLAGS`.
Then it measures their Exemel reader groups again for the default x86-64 target.
The script keeps snapshots, raw reports, and logs in `target/perf-report`.

If the benchmark sources change during a run, the script fails and does not write PERF.md.
The default time limit for each target is 1,800 seconds.
To change it, use `--timeout`.

To render PERF.md from the last complete snapshot without a build or a measurement, add `--no-run`:

```sh
cargo +nightly -Zscript crates/exemel/scripts/perf_report.rs --no-run
```

If the benchmark sources changed after the snapshot, `--no-run` fails.
In that case, run the script without `--no-run`.

## Measurement boundaries

Consuming workloads receive owned inputs and include their destruction.
Criterion creates each input outside the measured operation with `iter_batched`.
Prepared workloads borrow inputs and exclude input destruction.
These workloads measure different work, not different engines.

The `*_memory` targets are separate diagnostic programs.
They print JSON lines with allocation counts and retained or peak bytes.
Their measurement boundaries and output schemas differ from ordinary timing cases.

A contender is a library that a comparison benchmark measures, such as Exemel or quick-xml.
Contender assertions run before measurement.
They make sure that each contender produces the expected result.
Do not remove an assertion to make a benchmark complete.
Before you compare results, make sure that each contender implements the same scenario.
