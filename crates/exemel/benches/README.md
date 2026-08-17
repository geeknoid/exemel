# Exemel benchmarks

The `exemel` crate has 50 benchmark targets.
Metabench runs 22 targets with a measurement engine that you select.
The other 28 targets are separate diagnostic programs.

## Targets

These Metabench targets measure the main operations:

| Area | Targets |
| --- | --- |
| Reading | `reader`, `reader_attribute_comparisons`, `simd` |
| Writing | `writer` |
| Workloads and comparisons | `core`, `core_pipeline`, `core_comparisons`, `core_capabilities`, `core_adversarial`, `contention` |
| Document trees | `dom`, `dom_construction`, `dom_traversal` |
| XPath and XSLT | `xpath`, `xslt` |
| Canonical XML and signatures | `c14n`, `c14n_dimensions`, `dsig` |
| Validation | `xsd`, `schematron`, `schematron_backend` |
| Rust value mapping | `serialization` |

The `serialization` target covers derived struct serialization and typed event mapping.
Its event-mapping cases separate prepared decoding, parsing with decoding, streamed output, and retained output.
The `core_adversarial` target covers runtime field dispatch and procedural macro expansion.
PERF.md does not include the `serialization` target.

These targets are diagnostic programs:

| Kind | Targets |
| --- | --- |
| Memory | `core_memory`, `core_adversarial_memory`, `core_performance_memory`, `core_processor_memory`, `core_streaming_memory`, `reader_attribute_memory`, `reader_stream_memory`, `dom_reference_memory`, `xslt_number_picture_memory`, `c14n_memory`, `c14n_staging_memory`, `xsd_memory`, `xsd_resident_memory`, `xsd_enumeration_memory`, `schematron_memory`, `schematron_fragment_memory` |
| Memory comparisons | `contention_memory`, `serialization_memory`, `schematron_backend_memory` |
| Profiles and probes | `core_diagnostics`, `core_layout`, `core_performance_profile`, `core_profiling`, `core_processor_qualification`, `dsig_navigator`, `dsig_events`, `xslt_pull_profile`, `streaming_tail_latency` |

Some diagnostic programs, such as `xsd_resident_memory`, require arguments.
Without arguments, such a program prints the arguments that it requires and exits.

## Required features

The 43 targets outside this table require `default`, `xsd`, `schematron`, `dsig-xslt`, `readonly-dom`, `catalog`, `xinclude`, and `internal-bench`.
The unsupported `internal-bench` feature exposes measurement helpers.
These seven targets use smaller feature sets:

| Targets | Required features |
| --- | --- |
| `streaming_tail_latency` | `std`, `c14n`, `xsd`, `xslt`, `schematron`, `readwrite-dom`, `readonly-dom` |
| `contention`, `contention_memory` | `std`, `xpath`, `xslt`, `readwrite-dom`, `readonly-dom` |
| `serialization_memory` | `std`, `readwrite-dom`, `derive` |
| `xslt_pull_profile` | `std`, `readwrite-dom`, `xpath`, `xslt` |
| `schematron_backend`, `schematron_backend_memory` | `schematron`, `readwrite-dom` |

To measure the `no_std` Schematron backend, disable the default features:

```sh
cargo bench -p exemel --no-default-features --features schematron,readwrite-dom --bench schematron_backend -- --criterion
cargo bench -p exemel --no-default-features --features schematron,readwrite-dom --bench schematron_backend_memory
```

For the control run, add `std` to the feature list in both commands.

## Run a benchmark

Run all commands from the repository root.
Unless you compare feature sets, build and run with `--all-features`.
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
3. Make sure that the host supports `x86-64-v3`.
4. From the repository root, run the script with the CPU setting for the published measurements:

```sh
RUSTFLAGS='-C target-cpu=x86-64-v3' cargo +nightly -Zscript crates/exemel/scripts/perf_report.rs
```

Ordinary builds use the default CPU for the target.
The command above selects `x86-64-v3` for the first run.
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

## Instruction limits for prepared workloads

Use the same host requirements as for PERF.md.
Install Rust 1.100.1 for `x86_64-unknown-linux-gnu`, Valgrind 3.26.0, and `gungraun-runner` 0.20.0.
If `stable` points to Rust 1.100.1, run this command from the repository root:

```sh
CARGO_BUILD_JOBS=4 cargo +nightly -Zscript crates/exemel/scripts/perf_report.rs --check-prepared
```

If `stable` points to another release, append `--toolchain 1.100.1`.
The script requires the exact compiler revision and target.
It uses `--locked --all-features`, `-C target-cpu=x86-64-v3`, 16 code generation units, and no link-time optimization.
It writes logs to `target/perf-report` without changing PERF.md or its snapshot.
A missing result or a count above the limit fails the command.

The fixtures compile the queries and schema and prepare the inputs before Callgrind starts counting.
Validation includes reading the instance. Mapping decodes prepared events and drops each result.
Each limit is the highest instruction count from three reference runs on an AMD EPYC 7763.

| Workload | Records | Minimum | Limit | Spread |
| --- | ---: | ---: | ---: | ---: |
| XPath `select` | 5,000 | 7,153,095 | 7,153,095 | 0 |
| XPath `select_reverse` | 5,000 | 3,993,854 | 3,993,854 | 0 |
| XSD `validate` | 2,000 | 29,449,649 | 29,449,649 | 0 |
| `flat32/prepared_decode_drop`, 8 attributes | 10,000 | 545,440,028 | 548,000,028 | 2,560,000 |
| `flat32/prepared_decode_drop`, 256 attributes | 10,000 | 19,283,153,359 | 19,283,193,897 | 40,538 |

## Measurement boundaries

Consuming workloads receive owned inputs. If the operation returns the input, its destruction falls outside the measurement.
Otherwise, the measurement includes its destruction.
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

## Mutable document edits

These `dom` measurements use the compiler, CPU target, and build settings above.
Each pair compares the original operation with the revised operation.
Times are Criterion medians from 40 samples on one logical CPU.
The machine also ran other jobs. Use the instruction counts for small differences.
Both workloads prepare fresh documents and handles before measurement and inspect the resulting order afterward.

`unlink_children` removes half the children of a flat tree.
It removes the first remaining child each time or removes alternate children in source order.
The revised operation links the two neighbors directly instead of searching from the first child.

| Children | Removal order | Instructions per removal | Microseconds per batch |
| ---: | --- | ---: | ---: |
| 16 | First | 273.0 to 273.0 | 0.51 to 0.54 |
| 16 | Alternate | 308.0 to 273.0 | 0.57 to 0.51 |
| 1,000 | First | 252.8 to 252.8 | 28.36 to 23.15 |
| 1,000 | Alternate | 2,502.3 to 252.8 | 751.82 to 23.43 |
| 4,000 | First | 252.2 to 252.2 | 131.05 to 91.55 |
| 4,000 | Alternate | 9,251.7 to 252.2 | 12,125.51 to 187.57 |

`set_attribute_scale` sets one attribute on each of 200 elements.
Insertion reuses the last attribute from the name search instead of walking the list again.
Overwrite costs up to 1.8% more instructions. Insertion saves 2.7% to 21.8%.

| Attributes | Operation | Instructions per call | Nanoseconds per call |
| ---: | --- | ---: | ---: |
| 4 | Insert | 1,172.2 to 1,140.2 | 187 to 199 |
| 4 | Overwrite first | 634.0 to 644.8 | 114 to 135 |
| 4 | Overwrite last | 678.3 to 689.1 | 120 to 120 |
| 16 | Insert | 1,224.1 to 1,096.2 | 291 to 205 |
| 16 | Overwrite first | 617.3 to 628.3 | 100 to 113 |
| 16 | Overwrite last | 842.3 to 853.3 | 152 to 155 |
| 64 | Insert | 2,341.5 to 1,830.2 | 636 to 379 |
| 64 | Overwrite first | 771.0 to 782.0 | 119 to 120 |
| 64 | Overwrite last | 1,716.0 to 1,727.0 | 360 to 363 |

`repeated_mutated_element_by_id` and `varied_mutated_element_by_id` each run 100 lookups after an edit.
The index now searches once per ID during repair. Both cases use unique IDs and allocate the same number of times as before.
For duplicate IDs, repair now allocates a temporary key but still keeps the first element.

| IDs | Repeated lookup instructions | Varied lookup instructions | Allocations per batch |
| ---: | ---: | ---: | ---: |
| 500 | 1,399,721 to 1,034,012 | 2,199,269 to 1,835,837 | 618 |
| 5,000 | 16,898,256 to 11,544,106 | 24,560,209 to 19,194,007 | 5,818 |
| 50,000 | 197,101,076 to 129,052,282 | 237,476,933 to 169,403,360 | 57,763 |

## Namespace, XPath, and tagged event measurements

These comparisons use Rust 1.100.1 on x86-64 Linux with all features.
The benchmark builds use `CARGO_PROFILE_BENCH_LTO=off` and `CARGO_PROFILE_BENCH_CODEGEN_UNITS=16`.
Callgrind counts instructions, not elapsed time.
Use `--allocations` to count allocations without fixture setup.

The `dom` case `materialize_namespace_forest` holds the element count at 4,096.
One shared map replaces a separate map and merge for each tree.
With 4,096 roots, the walk uses 26.4% fewer instructions and 8,875 allocations instead of 12,982.
With 64 roots, the instruction count falls by 6.6%. With one root, it rises by 1.9%.

The `xpath` case `distinct_values` evaluates a compiled query against a parsed document.
These results cover 4,096 different attribute values of 256 bytes each:

| Key strategy | Instructions | Allocations | Peak heap bytes |
| --- | ---: | ---: | ---: |
| Copy each key | 10,397,134 | 8,918 | 2,624,760 |
| Look up a borrowed key before copying a new key | 11,705,376 | 8,918 | 2,624,760 |
| Borrow keys and record the first index of each value | 8,300,642 | 4,822 | 1,445,112 |

The index strategy uses 9.7% to 23.2% fewer instructions across all 12 cases, including inputs with repeated values.
To measure peak and retained bytes without fixture setup, run the heap report:

```sh
cargo test -p exemel --all-features --test xpath xpath_string_heap_report -- --ignored --nocapture
```

The `translate_compile` and `translate_records` cases separate compilation from evaluation.
Each pair below compares a table built on every call with a table stored in the compiled expression.

| Literal mapping | Compile instructions | Instructions for 1 record | Instructions for 1,024 records | Extra retained bytes |
| --- | ---: | ---: | ---: | ---: |
| Dense | 14,384 to 18,230 | 7,162 to 3,515 | 6,826,133 to 3,087,510 | 304 |
| Sparse | 15,740 to 26,324 | 14,604 to 4,033 | 14,620,729 to 3,617,942 | 784 |

For one record, the extra compile cost offsets the savings.
Repeated use pays for the table. Variable mappings still build a table for each call.

The `serialization` cases under `tagged` compare an attribute tag with a child tag.
An attribute tag lets the decoder borrow the other attributes immediately.
For 8 and 32 attributes, this saves 8 and 32 allocations per record.
Instruction counts fall by 18.5% to 20.9% for prepared events and by 10.6% to 13.8% with parsing.
The child tag still requires an owned header. Its allocation count stays the same.
