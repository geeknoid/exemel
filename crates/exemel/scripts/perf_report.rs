#!/usr/bin/env -S cargo -Zscript
---
[package]
name = "perf_report"
version = "0.1.0"
edition = "2024"
publish = false

[dependencies]
clap = { version = "=4.6.10", features = ["derive"] }
serde = { version = "=1.0.230", features = ["derive"] }
serde_json = "=1.0.157"
---
//! Generate the complete instruction-count comparison in `crates/exemel/docs/PERF.md`.
//!
//! On a compatible host, run with
//! `RUSTFLAGS='-C target-cpu=x86-64-v3' cargo +nightly -Zscript crates/exemel/scripts/perf_report.rs`.
//! Benchmark builds use stable Rust unless `--toolchain` selects another toolchain.
//! The reader suites are built a second time with an empty `RUSTFLAGS`, and their Exemel reader
//! groups are measured again for the default x86-64 target.
//! `core_memory` adds exact allocation counts and peak heap bytes for canonicalization and signing.
//! `reader_stream_memory` adds the allocations for each event of the streaming-reader rows.
//! `--no-run` renders the last complete snapshot, provided its benchmark sources still match.
//! `--check-prepared` checks instruction limits without generating a report or updating a snapshot.
//! Benchmark discovery uses Criterion's listing mode, not its measurement mode.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Parser;
use serde::{Deserialize, Serialize};
use serde_json::Value;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const SUITES: &[&str] = &[
    "core_comparisons",
    "core_capabilities",
    "core_adversarial",
    "reader_attribute_comparisons",
    "dom_construction",
    "dom_traversal",
    "reader",
];
const RIVALS: &[&str] = &[
    "quick-xml",
    "roxmltree",
    "xmltree",
    "xml-rs",
    "fastxml",
    "xrust",
    "sxd-xpath",
    "oxixml-dtd",
];
const SNAPSHOT_VERSION: u32 = 4;
/// The Metabench report schema that the snapshot parser understands.
const METABENCH_SCHEMA: u32 = 9;
/// The heap benchmark. It runs once under a counting allocator rather than under Callgrind.
const MEMORY_SUITE: &str = "core_memory";
/// The canonicalization and signing workloads whose heap use the report records.
const MEMORY_ROWS: &[(&str, &str)] = &[
    ("canonicalize", "records"),
    ("canonicalize", "deep"),
    ("canonicalize", "deep-exclusive"),
    ("canonicalize", "subset"),
    ("canonicalize", "subset-deep"),
    ("sign_verify", "sign"),
    ("sign_verify", "verify"),
];
/// The streaming-reader heap benchmark. It runs each streaming row once under a counting allocator
/// and records how many events the case delivered.
const STREAM_MEMORY_SUITE: &str = "reader_stream_memory";
/// The documents of the published streaming rows.
const STREAM_DOCUMENTS: &[&str] = &["attributes", "forwarding", "wide", "deep"];
/// The slice sizes in which the streaming rows push their bytes.
const STREAM_CHUNKS: &[&str] = &["4k", "64k", "slice"];
const STREAM_UTF8: &str = "Stream UTF-8 bytes incrementally";
const STREAM_LATIN1: &str = "Stream Latin-1 bytes incrementally";
const STREAM_RECOVER: &str = "Stream a malformed document in recover mode";
const STREAM_FILE: &str = "Read a file incrementally";
/// The Metabench groups behind the reader rows, which are measured again at the default x86-64
/// target without the CPU flags of the first run.
const DEFAULT_TARGET_GROUPS: &[(&str, &[&str])] = &[
    (
        "core_comparisons",
        &[
            "BENCH_STREAM_COUNT_EXEMEL",
            "BENCH_STREAM_COUNT_EXEMEL_COOKED",
            "BENCH_STREAM_ATTRIBUTES_EXEMEL",
            "BENCH_STREAM_ATTRIBUTES_EXEMEL_COOKED",
            "BENCH_STREAM_NAMESPACES_EXEMEL",
            "BENCH_STREAM_NAMESPACES_EXEMEL_COOKED",
        ],
    ),
    (
        "core_adversarial",
        &[
            "CONSUMING_BENCH_READER_NAMESPACES_EXEMEL",
            "CONSUMING_BENCH_READER_NAMESPACES_EXEMEL_COOKED",
            "CONSUMING_BENCH_READER_ATTRIBUTES_EXEMEL",
            "CONSUMING_BENCH_READER_ATTRIBUTES_EXEMEL_COOKED",
            "PREPARED_BENCH_READER_NAMESPACES_EXEMEL",
            "PREPARED_BENCH_READER_NAMESPACES_EXEMEL_COOKED",
            "PREPARED_BENCH_READER_ATTRIBUTES_EXEMEL",
            "PREPARED_BENCH_READER_ATTRIBUTES_EXEMEL_COOKED",
        ],
    ),
    (
        "reader_attribute_comparisons",
        &[
            "VALUES_BENCH_ATTRIBUTES_EXEMEL",
            "VALUES_BENCH_ATTRIBUTES_EXEMEL_COOKED",
            "CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL",
            "CHECKED_BENCH_CHECKED_ATTRIBUTES_EXEMEL_COOKED",
        ],
    ),
    (
        "reader",
        &["PARSE_ATTRIBUTE_VALUES", "PARSE_RAW_ATTRIBUTE_VALUES"],
    ),
];
/// Appended to an exemel reader column for its figure at the default x86-64 target.
const DEFAULT_TARGET_COLUMN: &str = " (x86-64)";

#[derive(Debug, Parser)]
#[command(about = "Generate the complete Exemel instruction-count comparison")]
struct Args {
    /// Rust toolchain for benchmark builds, independent of the script's toolchain.
    #[arg(long, default_value = "stable")]
    toolchain: String,
    /// Render the last complete snapshot without rebuilding or measuring.
    #[arg(long)]
    no_run: bool,
    /// Measure only the prepared workloads and enforce their instruction ceilings.
    #[arg(long, conflicts_with = "no_run")]
    check_prepared: bool,
    /// Directory for complete snapshots, raw reports, and benchmark logs.
    #[arg(long, default_value = "target/perf-report")]
    data_dir: PathBuf,
    /// Maximum seconds for each benchmark suite.
    #[arg(long, default_value_t = 1800, value_parser = clap::value_parser!(u64).range(1..))]
    timeout: u64,
    /// Generated Markdown report.
    #[arg(long, default_value = "crates/exemel/docs/PERF.md")]
    out: PathBuf,
}

#[derive(Debug, Deserialize, Serialize)]
struct Snapshot {
    version: u32,
    source: String,
    packages: BTreeMap<String, String>,
    valgrind: String,
    runner: String,
    suites: BTreeMap<String, Suite>,
    /// The reader groups measured again without the CPU flags of the first run, by suite.
    default_target: BTreeMap<String, Suite>,
    /// Exact heap figures for the canonicalization and signing workloads.
    memory: Vec<MemoryRow>,
    /// Exact heap figures and event counts for the streaming-reader rows.
    stream_memory: Vec<StreamMemoryRow>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct MemoryRow {
    scenario: String,
    shape: String,
    allocations: u64,
    peak: u64,
}

/// One JSON line that `reader_stream_memory` prints, named like its `reader` benchmark case.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct StreamMemoryRow {
    scenario: String,
    input: String,
    events: u64,
    allocations: u64,
    total: u64,
    peak: u64,
}

/// One JSON line that `core_memory` prints for a measured scenario.
#[derive(Debug, Deserialize)]
struct MemoryLine {
    scenario: String,
    contender: String,
    shape: String,
    allocations: u64,
    peak: u64,
}

#[derive(Debug, Deserialize, Serialize)]
struct Suite {
    expected: BTreeSet<String>,
    report: EngineReport,
}

#[derive(Debug, Deserialize, Serialize)]
struct EngineReport {
    schema_version: u32,
    metadata: Metadata,
    entries: Vec<Entry>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Metadata {
    timestamp_utc: String,
    target_triple: String,
    rustc_version: String,
    host_cpu: String,
    profile: String,
    compiler_flags: Option<String>,
    measured_backends: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Entry {
    identity: String,
    results: BTreeMap<String, EngineResult>,
}

#[derive(Debug, Deserialize, Serialize)]
struct EngineResult {
    metrics: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Area {
    Everyday,
    Capabilities,
    Scaling,
    Boundaries,
    Additional,
}

impl Area {
    fn title(self) -> &'static str {
        match self {
            Self::Everyday => "Everyday XML workloads",
            Self::Capabilities => "Queries, validation, and transformation",
            Self::Scaling => "Scaling and stress workloads",
            Self::Boundaries => "Ownership and reader API comparisons",
            Self::Additional => "Additional Exemel operations",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Case {
    area: Area,
    workload: String,
    input: String,
    baseline: &'static str,
}

type Rows = BTreeMap<Case, BTreeMap<String, u64>>;

fn main() -> Result<()> {
    let args = Args::parse();
    let root = repo_root()?;
    let data = root.join(&args.data_dir);
    if args.check_prepared {
        return check_prepared(&root, &data, &args);
    }
    let source = source_fingerprint(&root)?;
    let latest = data.join("latest.json");
    let snapshot: Snapshot = if args.no_run {
        serde_json::from_slice(&fs::read(&latest).map_err(|error| {
            format!(
                "cannot read {}: {error}; run without --no-run first",
                latest.display()
            )
        })?)?
    } else {
        measure(&root, &data, args.timeout, source.clone(), &args.toolchain)?
    };
    let rows = collect(&snapshot, &source)?;
    if source_fingerprint(&root)? != source {
        return Err(
            "benchmark sources changed during this run; refusing to publish mixed results".into(),
        );
    }
    let mut report = render(&snapshot.packages, &rows)?;
    report.push_str(&render_memory(&snapshot.memory)?);
    report.push_str(&render_stream_memory(&snapshot.stream_memory)?);
    let metadata = &snapshot.suites[SUITES[0]].report.metadata;
    let build = format!(
        "Compiler: `{}`. Target: `{}`. Profile: `{}`.\n\n\
         Recorded compiler flags: `{}`.\n\n\
         Columns whose names end in `{}` repeat an Exemel reader measurement without these flags. \
         They show the default x86-64 target, which a crate that depends on Exemel gets.\n\n\
         Measurements use {} and {} on {}.\n\n",
        compiler_lines(&metadata.rustc_version)
            .next()
            .ok_or("missing compiler version")?,
        metadata.target_triple,
        metadata.profile,
        metadata.compiler_flags.as_deref().unwrap_or("not recorded"),
        DEFAULT_TARGET_COLUMN.trim(),
        snapshot.valgrind,
        snapshot.runner,
        metadata.host_cpu,
    );
    let report = report.replacen(
        "Numbers in the benchmark tables",
        &format!("{build}Numbers in the benchmark tables"),
        1,
    );
    if !args.no_run {
        write_atomic(&latest, &serde_json::to_vec_pretty(&snapshot)?)?;
    }
    let out = root.join(&args.out);
    write_atomic(&out, report.as_bytes())?;
    println!(
        "wrote {} ({} workloads, {} instruction measurements)",
        out.display(),
        rows.len(),
        rows.values().map(BTreeMap::len).sum::<usize>()
    );
    Ok(())
}

fn output(command: &mut Command) -> Result<String> {
    let result = command.output()?;
    if !result.status.success() {
        return Err(format!(
            "{command:?} failed ({}):\n{}",
            result.status,
            String::from_utf8_lossy(&result.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(result.stdout)?)
}

fn repo_root() -> Result<PathBuf> {
    let manifest = output(Command::new("cargo").args([
        "locate-project",
        "--workspace",
        "--message-format=plain",
    ]))?;
    Ok(Path::new(manifest.trim())
        .parent()
        .ok_or("workspace manifest has no parent")?
        .to_path_buf())
}

fn write_atomic(path: &Path, contents: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().ok_or("output path has no parent")?)?;
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&temporary, contents)?;
    fs::rename(temporary, path)?;
    Ok(())
}

fn source_fingerprint(root: &Path) -> Result<String> {
    let files = output(Command::new("git").current_dir(root).args([
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]))?;
    let mut hash = Command::new("git")
        .current_dir(root)
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    {
        let mut input = hash
            .stdin
            .take()
            .ok_or("cannot open source fingerprint input")?;
        for name in files.split('\0').collect::<BTreeSet<_>>() {
            let relevant = name == "Cargo.toml"
                || name == "Cargo.lock"
                || name.starts_with(".cargo/")
                || (name.starts_with("crates/")
                    && !name.contains("/docs/")
                    && !name.contains("/scripts/")
                    && !name.ends_with(".md"));
            let path = root.join(name);
            if relevant && path.is_file() {
                let bytes = fs::read(&path)?;
                write!(input, "{}:{name}{}:", name.len(), bytes.len())?;
                input.write_all(&bytes)?;
            }
        }
    }
    let result = hash.wait_with_output()?;
    if !result.status.success() {
        return Err("git hash-object failed while recording benchmark sources".into());
    }
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

fn measure(
    root: &Path,
    data: &Path,
    timeout: u64,
    source: String,
    toolchain: &str,
) -> Result<Snapshot> {
    let compiler_path =
        output(Command::new("rustup").args(["which", "--toolchain", toolchain, "rustc"]))?;
    let compiler_path = compiler_path.trim();
    let compiler = output(Command::new(compiler_path).arg("-vV"))?;
    let run = data.join(format!(
        "run-{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        std::process::id()
    ));
    fs::create_dir_all(&run)?;
    let valgrind = output(Command::new("valgrind").arg("--version"))?;
    let runner = output(Command::new("gungraun-runner").arg("--version"))?;
    let metadata: Value = serde_json::from_str(&output(
        Command::new("cargo")
            .arg(format!("+{toolchain}"))
            .env("RUSTC", compiler_path)
            .current_dir(root)
            .args(["metadata", "--locked", "--format-version=1"]),
    )?)?;
    let packages = competitor_versions(&metadata)?;
    let target_dir = PathBuf::from(
        metadata["target_directory"]
            .as_str()
            .ok_or("cargo metadata has no target_directory")?,
    );
    let mut build = Command::new("cargo");
    build
        .arg(format!("+{toolchain}"))
        .env("RUSTC", compiler_path)
        .current_dir(root)
        .args([
            "bench",
            "-p",
            "exemel",
            "--all-features",
            "--locked",
            "--no-run",
            "--message-format=json",
        ])
        .env(
            "CARGO_BUILD_JOBS",
            std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "4".into()),
        );
    for suite in SUITES.iter().chain([&MEMORY_SUITE, &STREAM_MEMORY_SUITE]) {
        build.args(["--bench", suite]);
    }
    eprintln!("Building {} optimized comparison suites.", SUITES.len());
    let mut executables = build_benchmarks(&mut build, &run.join("build.jsonl"))?;
    let bench = Bench {
        root,
        run: &run,
        target_dir: &target_dir,
        toolchain,
        compiler_path,
        compiler: &compiler,
        timeout,
    };
    let mut suites = BTreeMap::new();
    for &name in SUITES {
        let executable = executables
            .get(name)
            .ok_or_else(|| format!("no built executable for {name}"))?;
        let expected = bench.discover(name, name, executable)?;
        eprintln!("Measuring {name}: {} cases with Callgrind.", expected.len());
        let report = bench.callgrind(name, executable, &format!("{name}::*"), name)?;
        suites.insert(name.to_owned(), bench.suite(name, expected, report)?);
    }
    let memory_executable = executables
        .remove(MEMORY_SUITE)
        .ok_or_else(|| format!("no built executable for {MEMORY_SUITE}"))?;
    eprintln!("Measuring heap use with {MEMORY_SUITE}.");
    let memory_log = output(
        Command::new("rustup")
            .args(["run", toolchain])
            .arg(&memory_executable)
            .env("RUSTC", compiler_path)
            .current_dir(root)
            .arg("--measure"),
    )?;
    fs::write(run.join(format!("{MEMORY_SUITE}.jsonl")), &memory_log)?;
    let memory = memory_rows(&memory_log)?;
    let stream_memory_executable = executables
        .remove(STREAM_MEMORY_SUITE)
        .ok_or_else(|| format!("no built executable for {STREAM_MEMORY_SUITE}"))?;
    eprintln!("Measuring streaming heap use with {STREAM_MEMORY_SUITE}.");
    let stream_memory_log = output(
        Command::new("rustup")
            .args(["run", toolchain])
            .arg(&stream_memory_executable)
            .env("RUSTC", compiler_path)
            .current_dir(root),
    )?;
    fs::write(
        run.join(format!("{STREAM_MEMORY_SUITE}.jsonl")),
        &stream_memory_log,
    )?;
    let stream_memory = stream_memory_rows(&stream_memory_log)?;

    let default_target_dir = data.join("default-target");
    let mut build = Command::new("cargo");
    build
        .arg(format!("+{toolchain}"))
        .env("RUSTC", compiler_path)
        // Clear both forms of the flags that selected the CPU for the first run.
        .env("RUSTFLAGS", "")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .current_dir(root)
        .args([
            "bench",
            "-p",
            "exemel",
            "--all-features",
            "--locked",
            "--no-run",
            "--message-format=json",
            "--target-dir",
        ])
        .arg(&default_target_dir)
        .env(
            "CARGO_BUILD_JOBS",
            std::env::var("CARGO_BUILD_JOBS").unwrap_or_else(|_| "4".into()),
        );
    for (suite, _) in DEFAULT_TARGET_GROUPS {
        build.args(["--bench", suite]);
    }
    eprintln!(
        "Building {} reader suites for the default target.",
        DEFAULT_TARGET_GROUPS.len()
    );
    let executables = build_benchmarks(&mut build, &run.join("default-target-build.jsonl"))?;
    let default_bench = Bench {
        target_dir: &default_target_dir,
        ..bench
    };
    let mut default_target = BTreeMap::new();
    for &(name, groups) in DEFAULT_TARGET_GROUPS {
        let executable = executables
            .get(name)
            .ok_or_else(|| format!("no default-target executable for {name}"))?;
        let mut expected =
            default_bench.discover(name, &format!("{name}.default-target"), executable)?;
        expected.retain(|identity| {
            classify(name, identity).is_ok_and(|row| row.is_some_and(|row| is_reader_row(&row)))
        });
        eprintln!(
            "Measuring {name} at the default target: {} cases in {} groups.",
            expected.len(),
            groups.len()
        );
        let mut report: Option<EngineReport> = None;
        for group in groups {
            let mut part = default_bench.callgrind(
                name,
                executable,
                &format!("{name}::*::{}::*", group_module(group)),
                &format!("{name}.default-target.{group}"),
            )?;
            // A group can also hold cases without a reader row, such as `prefixed_ninth`.
            part.entries
                .retain(|entry| expected.contains(canonical_identity(&entry.identity, &expected)));
            if part.entries.is_empty() {
                return Err(format!("{name}: group {group} measured nothing").into());
            }
            match &mut report {
                Some(report) => report.entries.extend(part.entries),
                None => report = Some(part),
            }
        }
        let report = report.ok_or_else(|| format!("{name}: no default-target groups"))?;
        default_target.insert(
            name.to_owned(),
            default_bench.suite(name, expected, report)?,
        );
    }
    let snapshot = Snapshot {
        version: SNAPSHOT_VERSION,
        source,
        packages,
        valgrind: valgrind.trim().into(),
        runner: runner.trim().into(),
        suites,
        default_target,
        memory,
        stream_memory,
    };
    write_atomic(
        &run.join("latest.json"),
        &serde_json::to_vec_pretty(&snapshot)?,
    )?;
    Ok(snapshot)
}

/// Run a `cargo bench --no-run` build and return its optimized benchmark executables by name.
fn build_benchmarks(build: &mut Command, log: &Path) -> Result<BTreeMap<String, PathBuf>> {
    let build_json = output(build)?;
    fs::write(log, &build_json)?;
    let mut executables = BTreeMap::new();
    for line in build_json.lines() {
        let event: Value = serde_json::from_str(line)?;
        if event["reason"] != "compiler-artifact" {
            continue;
        }
        let Some(name) = event["target"]["name"].as_str() else {
            continue;
        };
        if !(SUITES.contains(&name)
            || matches!(name, MEMORY_SUITE | STREAM_MEMORY_SUITE | "serialization"))
            || !event["target"]["kind"]
                .as_array()
                .is_some_and(|kinds| kinds.iter().any(|kind| kind == "bench"))
        {
            continue;
        }
        if event["profile"]["opt_level"] != "3" || event["profile"]["debug_assertions"] != false {
            return Err(format!("{name} is not an optimized, non-debug benchmark build").into());
        }
        let executable = event["executable"]
            .as_str()
            .ok_or("benchmark artifact has no executable")?;
        executables.insert(name.to_owned(), PathBuf::from(executable));
    }
    Ok(executables)
}

struct PreparedGroup {
    suite: &'static str,
    group: &'static str,
    cases: &'static str,
    limits: &'static [(&'static str, u64)],
}

// Maximum counts from the reference runs in benches/README.md.
const PREPARED: &[PreparedGroup] = &[
    PreparedGroup {
        suite: "core_comparisons",
        group: "BENCH_XPATH_SELECT",
        cases: "select",
        limits: &[("xpath_query/exemel/select", 7_153_095)],
    },
    PreparedGroup {
        suite: "core_comparisons",
        group: "BENCH_XPATH_REVERSE",
        cases: "select_reverse",
        limits: &[("xpath_query/exemel/select_reverse", 3_993_854)],
    },
    PreparedGroup {
        suite: "core_comparisons",
        group: "BENCH_SCHEMA_VALIDATE",
        cases: "validate",
        limits: &[("validate_schema/exemel/validate", 29_449_649)],
    },
    PreparedGroup {
        suite: "serialization",
        group: "FLAT32_PREPARED_DECODE",
        cases: "attributes_[28]*_records_10000",
        limits: &[
            (
                "serialization/prepared/event_mapping/flat32/prepared_decode_drop/attributes_8_records_10000",
                548_000_028,
            ),
            (
                "serialization/prepared/event_mapping/flat32/prepared_decode_drop/attributes_256_records_10000",
                19_283_193_897,
            ),
        ],
    },
];

fn check_prepared(root: &Path, data: &Path, args: &Args) -> Result<()> {
    const FLAGS: &str = "-C target-cpu=x86-64-v3";
    let toolchain = &args.toolchain;
    let path = output(Command::new("rustup").args(["which", "--toolchain", toolchain, "rustc"]))?;
    let compiler_path = path.trim();
    let compiler = output(Command::new(compiler_path).arg("-vV"))?;
    if !compiler
        .lines()
        .any(|line| line == "commit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf")
        || !compiler
            .lines()
            .any(|line| line == "host: x86_64-unknown-linux-gnu")
    {
        return Err("prepared benchmarks require Rust 1.100.1 on x86_64-unknown-linux-gnu".into());
    }
    let run = data.join(format!(
        "prepared-{}-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        std::process::id()
    ));
    fs::create_dir_all(&run)?;
    let target_dir = root.join("target");
    let mut build = Command::new("cargo");
    build
        .arg(format!("+{toolchain}"))
        .current_dir(root)
        .env("RUSTC", compiler_path)
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env("RUSTFLAGS", FLAGS)
        .env("CARGO_PROFILE_BENCH_LTO", "off")
        .env("CARGO_PROFILE_BENCH_CODEGEN_UNITS", "16")
        .args([
            "bench",
            "--locked",
            "-p",
            "exemel",
            "--all-features",
            "--no-run",
            "--message-format=json",
            "--target-dir",
        ])
        .arg(&target_dir);
    let suites: BTreeSet<_> = PREPARED.iter().map(|row| row.suite).collect();
    for name in suites {
        build.args(["--bench", name]);
    }
    eprintln!("Building prepared benchmarks. Logs: {}", run.display());
    let executables = build_benchmarks(&mut build, &run.join("build.jsonl"))?;
    let bench = Bench {
        root,
        run: &run,
        target_dir: &target_dir,
        toolchain,
        compiler_path,
        compiler: &compiler,
        timeout: args.timeout,
    };
    for &PreparedGroup {
        suite: name,
        group,
        cases,
        limits,
    } in PREPARED
    {
        let executable = executables
            .get(name)
            .ok_or_else(|| format!("missing benchmark {name}"))?;
        let filter = format!("{name}::*::{}::*::{cases}", group_module(group));
        eprintln!("Measuring {name}/{group} with Callgrind.");
        let report = bench.callgrind(name, executable, &filter, group)?;
        if report.metadata.target_triple != "x86_64-unknown-linux-gnu"
            || report.metadata.compiler_flags.as_deref() != Some(FLAGS)
        {
            return Err(format!("{name}: unexpected benchmark target or compiler flags").into());
        }
        let expected = limits.iter().map(|&(id, _)| id.to_owned()).collect();
        let suite = bench.suite(name, expected, report)?;
        check_limits(&suite.report.entries, limits)?;
    }
    Ok(())
}

fn check_limits(entries: &[Entry], limits: &[(&str, u64)]) -> Result<()> {
    for &(id, ceiling) in limits {
        let entry = entries
            .iter()
            .find(|entry| entry.identity == id)
            .ok_or_else(|| format!("missing instruction count for {id}"))?;
        let count = instructions(entry)?;
        println!("{id}: {count} instructions (limit {ceiling})");
        if count > ceiling {
            return Err(format!("{id} exceeded its instruction ceiling").into());
        }
    }
    Ok(())
}

/// The settings shared by every benchmark run in one measurement.
struct Bench<'a> {
    root: &'a Path,
    run: &'a Path,
    target_dir: &'a Path,
    toolchain: &'a str,
    compiler_path: &'a str,
    compiler: &'a str,
    timeout: u64,
}

impl Bench<'_> {
    fn command(&self, executable: &Path) -> Command {
        let mut command = Command::new("rustup");
        command
            .args(["run", self.toolchain])
            .arg(executable)
            .env("CARGO_TARGET_DIR", self.target_dir)
            .env("RUSTC", self.compiler_path)
            .current_dir(self.root);
        command
    }

    /// List the cases a suite registers and check that each one is classified.
    fn discover(&self, name: &str, label: &str, executable: &Path) -> Result<BTreeSet<String>> {
        let listing = output(self.command(executable).args([
            "--criterion",
            "--list",
            "--no-output",
            "--timeout",
            "120s",
        ]))?;
        let expected = parse_listing(&listing)?;
        for identity in &expected {
            classify(name, identity)?;
        }
        fs::write(
            self.run.join(format!("{label}.cases.json")),
            serde_json::to_vec_pretty(&expected)?,
        )?;
        Ok(expected)
    }

    /// Measure the cases that `filter` selects with Callgrind and return the exported report.
    fn callgrind(
        &self,
        name: &str,
        executable: &Path,
        filter: &str,
        label: &str,
    ) -> Result<EngineReport> {
        let json = self.run.join(format!("{label}.json"));
        let log_path = self.run.join(format!("{label}.log"));
        let log = File::create(&log_path)?;
        let status = self
            .command(executable)
            .args([
                "--gungraun",
                "--no-baseline",
                "--show-engine-output",
                "--timeout",
                &format!("{}s", self.timeout),
                "--gungraun-arg=--allow-aslr=true",
                "--gungraun-arg=--parallel=1",
                "--gungraun-arg=--callgrind-args=--cache-sim=no --branch-sim=no",
            ])
            .arg(format!("--gungraun-arg={filter}"))
            .arg("--export-json")
            .arg(&json)
            .arg("--export-md")
            .arg(self.run.join(format!("{label}.md")))
            .stdout(log.try_clone()?)
            .stderr(log)
            .status()?;
        if !status.success() {
            return Err(format!("{name} failed ({status}); see {}", log_path.display()).into());
        }
        Ok(serde_json::from_slice(&fs::read(&json)?)?)
    }

    fn suite(&self, name: &str, expected: BTreeSet<String>, report: EngineReport) -> Result<Suite> {
        if !compiler_lines(&report.metadata.rustc_version).eq(compiler_lines(self.compiler)) {
            return Err(format!(
                "{name}: reported compiler does not match toolchain {}",
                self.toolchain
            )
            .into());
        }
        let suite = Suite { expected, report };
        validate_suite(name, &suite)?;
        Ok(suite)
    }
}

/// The lines of `rustc -vV` output. Metabench 0.3 joins them with ` | `, while older snapshots
/// keep the newlines.
fn compiler_lines(version: &str) -> impl Iterator<Item = &str> {
    version
        .lines()
        .flat_map(|line| line.split(" | "))
        .map(str::trim)
        .filter(|line| !line.is_empty())
}

/// The module name that Metabench gives the group registered as `ident`: the FNV-1a 128-bit hash
/// of `ident`, then up to 64 of its characters in lowercase with each other character as `_`.
fn group_module(ident: &str) -> String {
    let mut hash: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    for &byte in ident.as_bytes() {
        hash ^= u128::from(byte);
        hash = hash.wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013b);
    }
    let readable: String = ident
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    format!("__metabench_group_{hash:032x}_{readable}")
}

/// Whether a classified measurement is an Exemel column of a reader row.
fn is_reader_row((case, contender): &(Case, String)) -> bool {
    case.baseline == "exemel-raw" && contender.starts_with("exemel")
}

/// Keep the exemel figures for the canonicalization and signing workloads from `core_memory`.
fn memory_rows(log: &str) -> Result<Vec<MemoryRow>> {
    let mut rows = Vec::new();
    for line in log.lines().filter(|line| line.starts_with('{')) {
        let line: MemoryLine = serde_json::from_str(line)?;
        if line.contender == "exemel"
            && MEMORY_ROWS.contains(&(line.scenario.as_str(), line.shape.as_str()))
        {
            rows.push(MemoryRow {
                scenario: line.scenario,
                shape: line.shape,
                allocations: line.allocations,
                peak: line.peak,
            });
        }
    }
    validate_memory(&rows)?;
    Ok(rows)
}

fn validate_memory(rows: &[MemoryRow]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for row in rows {
        if !MEMORY_ROWS.contains(&(row.scenario.as_str(), row.shape.as_str()))
            || !seen.insert((row.scenario.as_str(), row.shape.as_str()))
        {
            return Err(format!(
                "unexpected or duplicate heap measurement {}/{}",
                row.scenario, row.shape
            )
            .into());
        }
        if row.allocations == 0 || row.peak == 0 {
            return Err(format!(
                "heap measurement {}/{} has no allocations",
                row.scenario, row.shape
            )
            .into());
        }
    }
    if seen.len() != MEMORY_ROWS.len() {
        return Err(
            "heap measurements do not cover every canonicalization and signing workload".into(),
        );
    }
    Ok(())
}

/// Every streaming case that `reader_stream_memory` must report, as (scenario, input).
fn stream_memory_cases() -> Vec<(&'static str, String)> {
    let mut cases = Vec::new();
    for scenario in ["push_byte_reader_utf8", "push_byte_reader_latin1"] {
        for document in STREAM_DOCUMENTS {
            for chunk in STREAM_CHUNKS {
                cases.push((scenario, format!("{document}_{chunk}")));
            }
        }
    }
    for document in STREAM_DOCUMENTS {
        for text in ["unicode", "latin1"] {
            cases.push(("read_decoded_text", format!("{document}_{text}")));
        }
    }
    cases.push(("read_file", "mib1".into()));
    cases.push(("read_file", "mib64".into()));
    cases.push(("push_byte_reader_recover", "wide_errors_64k".into()));
    cases.push(("read_recover_text", "wide_errors".into()));
    cases
}

fn stream_memory_rows(log: &str) -> Result<Vec<StreamMemoryRow>> {
    let rows = log
        .lines()
        .filter(|line| line.starts_with('{'))
        .map(serde_json::from_str)
        .collect::<std::result::Result<Vec<StreamMemoryRow>, _>>()?;
    validate_stream_memory(&rows)?;
    Ok(rows)
}

fn validate_stream_memory(rows: &[StreamMemoryRow]) -> Result<()> {
    let cases = stream_memory_cases();
    let mut seen = BTreeSet::new();
    for row in rows {
        let case = (row.scenario.as_str(), row.input.clone());
        if !cases.contains(&case) || !seen.insert(case) {
            return Err(format!(
                "unexpected or duplicate streaming heap measurement {}/{}",
                row.scenario, row.input
            )
            .into());
        }
        if row.events == 0 {
            return Err(format!(
                "streaming heap measurement {}/{} delivered no events",
                row.scenario, row.input
            )
            .into());
        }
    }
    if seen.len() != cases.len() {
        return Err("streaming heap measurements do not cover every streaming row".into());
    }
    Ok(())
}

fn competitor_versions(metadata: &Value) -> Result<BTreeMap<String, String>> {
    let packages = metadata["packages"]
        .as_array()
        .ok_or("Cargo metadata has no packages")?;
    let exemel = packages
        .iter()
        .find(|p| p["name"] == "exemel")
        .ok_or("Cargo metadata has no exemel package")?;
    let nodes = metadata["resolve"]["nodes"]
        .as_array()
        .ok_or("Cargo metadata has no dependency graph")?;
    let node = nodes
        .iter()
        .find(|n| n["id"] == exemel["id"])
        .ok_or("missing exemel dependency node")?;
    let mut versions = BTreeMap::new();
    for dependency in node["deps"]
        .as_array()
        .ok_or("missing exemel dependencies")?
    {
        let package = packages
            .iter()
            .find(|p| p["id"] == dependency["pkg"])
            .ok_or("unresolved dependency")?;
        let name = package["name"].as_str().ok_or("dependency has no name")?;
        if RIVALS.contains(&name) || name == "metabench" {
            let mut version = package["version"]
                .as_str()
                .ok_or("dependency has no version")?
                .to_owned();
            if let Some(source) = package["source"].as_str().filter(|s| s.starts_with("git+")) {
                let revision = source
                    .rsplit_once('#')
                    .ok_or("Git dependency has no revision")?
                    .1;
                write!(version, " ({revision})")?;
            }
            versions.insert(name.to_owned(), version);
        }
    }
    if RIVALS.iter().any(|name| !versions.contains_key(*name)) {
        return Err("the dependency graph does not contain every comparison crate".into());
    }
    Ok(versions)
}

fn parse_listing(listing: &str) -> Result<BTreeSet<String>> {
    let mut cases = BTreeSet::new();
    for identity in listing
        .lines()
        .filter_map(|line| line.strip_suffix(": benchmark"))
    {
        if !cases.insert(identity.to_owned()) {
            return Err(format!("duplicate discovered benchmark {identity}").into());
        }
    }
    if cases.is_empty() {
        return Err("benchmark discovery returned no cases".into());
    }
    Ok(cases)
}

fn instructions(entry: &Entry) -> Result<u64> {
    entry
        .results
        .get("gungraun.callgrind")
        .and_then(|result| result.metrics.get("Ir"))
        .and_then(|metric| metric.get("value"))
        .and_then(Value::as_u64)
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            format!(
                "{} has no positive integer Callgrind Ir count",
                entry.identity
            )
            .into()
        })
}

fn canonical_identity<'a>(identity: &'a str, expected: &'a BTreeSet<String>) -> &'a str {
    if expected.contains(identity) {
        return identity;
    }
    // Metabench can omit the default case suffix from a native result.
    expected
        .get(&format!("{identity}/default"))
        .map_or(identity, String::as_str)
}

fn validate_suite(name: &str, suite: &Suite) -> Result<()> {
    if suite.report.schema_version != METABENCH_SCHEMA
        || suite.report.metadata.measured_backends != ["gungraun"]
        || suite.report.metadata.profile != "release"
    {
        return Err(
            format!("{name}: expected Metabench schema {METABENCH_SCHEMA}, the release profile, and only the Gungraun backend").into(),
        );
    }
    let mut actual = BTreeSet::new();
    for entry in &suite.report.entries {
        instructions(entry)?;
        if !actual.insert(canonical_identity(&entry.identity, &suite.expected).to_owned()) {
            return Err(format!("{name}: duplicate measurement {}", entry.identity).into());
        }
    }
    if actual.is_empty() || actual != suite.expected {
        return Err(format!(
            "{name}: incomplete comparison; missing {:?}, unexpected {:?}",
            suite.expected.difference(&actual).collect::<Vec<_>>(),
            actual.difference(&suite.expected).collect::<Vec<_>>()
        )
        .into());
    }
    Ok(())
}

fn collect(snapshot: &Snapshot, source: &str) -> Result<Rows> {
    if snapshot.version != SNAPSHOT_VERSION || snapshot.source != source {
        return Err(
            "snapshot is incompatible or its benchmark sources changed; run without --no-run"
                .into(),
        );
    }
    if RIVALS
        .iter()
        .any(|name| snapshot.packages.get(*name).is_none_or(String::is_empty))
    {
        return Err("snapshot does not record every compared crate version".into());
    }
    if snapshot
        .suites
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != SUITES.iter().copied().collect()
    {
        return Err("snapshot does not contain exactly the required comparison suites".into());
    }
    let mut rows = Rows::new();
    let first = &snapshot.suites[SUITES[0]].report.metadata;
    for (name, suite) in &snapshot.suites {
        validate_suite(name, suite)?;
        let meta = &suite.report.metadata;
        if meta.target_triple != first.target_triple
            || meta.rustc_version != first.rustc_version
            || meta.host_cpu != first.host_cpu
            || meta.profile != first.profile
            || meta.compiler_flags != first.compiler_flags
        {
            return Err("comparison suites have different build or machine metadata".into());
        }
        for entry in &suite.report.entries {
            let identity = canonical_identity(&entry.identity, &suite.expected);
            let Some((case, contender)) = classify(name, identity)? else {
                if [
                    "quick", "xml_rs", "xml-rs", "xmltree", "fastxml", "xrust", "sxd", "oxixml",
                ]
                .iter()
                .any(|rival| entry.identity.contains(rival))
                {
                    return Err(format!(
                        "unclassified competitor workload: {name}/{}",
                        entry.identity
                    )
                    .into());
                }
                continue;
            };
            if !contender.starts_with("exemel") && !RIVALS.contains(&contender.as_str()) {
                return Err(format!("unregistered comparison crate: {contender}").into());
            }
            if rows
                .entry(case)
                .or_default()
                .insert(contender, instructions(entry)?)
                .is_some()
            {
                return Err(
                    format!("duplicate normalized comparison: {name}/{}", entry.identity).into(),
                );
            }
        }
    }
    for (case, counts) in &rows {
        if !counts.contains_key(case.baseline) {
            return Err(format!(
                "{} / {} has no {} baseline",
                case.workload, case.input, case.baseline
            )
            .into());
        }
        if case.area != Area::Additional
            && !counts.keys().any(|name| RIVALS.contains(&name.as_str()))
        {
            return Err(format!("{} / {} has no measured rival", case.workload, case.input).into());
        }
    }
    for rival in RIVALS {
        if !rows.values().any(|counts| counts.contains_key(*rival)) {
            return Err(format!("comparison is missing {rival}").into());
        }
    }
    collect_default_target(snapshot, first, &mut rows)?;
    validate_memory(&snapshot.memory)?;
    validate_stream_memory(&snapshot.stream_memory)?;
    Ok(rows)
}

/// Add the default-target figures to the reader rows, as extra exemel columns.
fn collect_default_target(snapshot: &Snapshot, first: &Metadata, rows: &mut Rows) -> Result<()> {
    if snapshot
        .default_target
        .keys()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        != DEFAULT_TARGET_GROUPS
            .iter()
            .map(|(name, _)| *name)
            .collect()
    {
        return Err("snapshot does not contain exactly the default-target reader suites".into());
    }
    for (name, suite) in &snapshot.default_target {
        validate_suite(name, suite)?;
        let meta = &suite.report.metadata;
        if meta.target_triple != first.target_triple
            || meta.rustc_version != first.rustc_version
            || meta.host_cpu != first.host_cpu
            || meta.profile != first.profile
            || meta
                .compiler_flags
                .as_deref()
                .is_some_and(|flags| flags.contains("target-cpu"))
        {
            return Err(format!(
                "{name}: default-target measurements have different build or machine metadata"
            )
            .into());
        }
        for entry in &suite.report.entries {
            let identity = canonical_identity(&entry.identity, &suite.expected);
            let row = classify(name, identity)?
                .filter(is_reader_row)
                .ok_or_else(|| format!("{name}/{identity} is not an exemel reader measurement"))?;
            let (case, contender) = row;
            let counts = rows
                .get_mut(&case)
                .ok_or_else(|| format!("{name}/{identity} has no default-flag row"))?;
            if !counts.contains_key(&contender)
                || counts
                    .insert(
                        format!("{contender}{DEFAULT_TARGET_COLUMN}"),
                        instructions(entry)?,
                    )
                    .is_some()
            {
                return Err(format!(
                    "unmatched or duplicate default-target measurement: {name}/{identity}"
                )
                .into());
            }
        }
    }
    for (case, counts) in rows.iter() {
        if case.baseline != "exemel-raw" {
            continue;
        }
        for contender in counts.keys() {
            if contender.starts_with("exemel")
                && !contender.ends_with(DEFAULT_TARGET_COLUMN)
                && !counts.contains_key(&format!("{contender}{DEFAULT_TARGET_COLUMN}"))
            {
                return Err(format!(
                    "{} / {} has no default-target {contender} measurement",
                    case.workload, case.input
                )
                .into());
            }
        }
    }
    Ok(())
}

fn classify(target: &str, identity: &str) -> Result<Option<(Case, String)>> {
    let parts: Vec<_> = identity.split('/').collect();
    let case = |area, workload: String, input: String, baseline, contender: String| {
        Some((
            Case {
                area,
                workload,
                input,
                baseline,
            },
            contender,
        ))
    };
    if target == "core_comparisons" {
        let (&scenario, rest) = parts.split_first().ok_or("empty customer identity")?;
        let (&input, who) = rest.split_last().ok_or("missing customer case")?;
        let mut contender = who.join("/");
        let input = if let Some((base, operation)) = contender.clone().split_once('/') {
            if input != "default" {
                return Err(format!("ambiguous customer case: {identity}").into());
            }
            contender = base.to_owned();
            operation.to_owned()
        } else {
            input.to_owned()
        };
        if scenario.starts_with("stream_") && scenario != "stream_write" && contender == "exemel" {
            contender = "exemel-raw".into();
        }
        let (area, workload, baseline) = match scenario {
            "stream_count" => (Area::Everyday, "Count elements", "exemel-raw"),
            "stream_attributes" => (Area::Everyday, "Decode all attribute values", "exemel-raw"),
            "stream_namespaces" => (Area::Everyday, "Resolve element namespaces", "exemel-raw"),
            "build_tree" => {
                if contender == "exemel" {
                    contender = "exemel-read-only".into();
                }
                (
                    Area::Everyday,
                    "Parse and traverse a document tree",
                    "exemel-read-only",
                )
            }
            "navigate_tree" => {
                if contender == "exemel" {
                    contender = "exemel-mutable".into();
                }
                (
                    Area::Everyday,
                    "Traverse a prepared document tree",
                    "exemel-mutable",
                )
            }
            "stream_write" => (Area::Everyday, "Export 500 contacts to XML", "exemel"),
            "serialize_tree" => (Area::Additional, "Serialize a prepared tree", "exemel"),
            "xpath_query" => (Area::Additional, "XPath over a prepared tree", "exemel"),
            "validate_schema" => (
                Area::Additional,
                "XSD compilation and validation phases",
                "exemel",
            ),
            "validate_schematron" => (
                Area::Additional,
                "Validate Schematron over a read-only tree",
                "exemel",
            ),
            "validate_dtd" => (
                Area::Additional,
                "DTD document and declaration scaling",
                "exemel",
            ),
            "transform_xslt" => (
                Area::Additional,
                "XSLT construction-inclusive phases",
                "exemel",
            ),
            "canonicalize" => (Area::Additional, "Canonicalize a prepared tree", "exemel"),
            "sign_verify" => (
                Area::Additional,
                "Sign or verify a prepared document",
                "exemel",
            ),
            _ => return Err(format!("unclassified customer scenario: {identity}").into()),
        };
        return Ok(case(area, workload.into(), input, baseline, contender));
    }
    if target == "core_capabilities" {
        if let ["capabilities", "consuming", benchmark, shape] = parts.as_slice() {
            let (operation, contender) = split_contender(benchmark)?;
            let workload = match operation {
                "compile_xsd" => "Compile XSD (owned input)",
                "validate_xsd" => "Validate XSD (owned inputs, 500 records)",
                "compile_xslt" => "Compile XSLT (owned input)",
                "transform_xslt" => "Transform XSLT (owned inputs, 500 records)",
                "validate_dtd" => "Validate DTD (owned input)",
                "compile_xpath" => "Compile XPath",
                "evaluate_xpath" => "Evaluate XPath (owned inputs, 500 records)",
                _ => return Err(format!("unclassified capability: {identity}").into()),
            };
            let input = if ["exemel", "fastxml", "xrust"].contains(shape) {
                "default"
            } else {
                shape
            };
            return Ok(case(
                Area::Capabilities,
                workload.into(),
                input.to_string(),
                "exemel",
                contender.into(),
            ));
        }
        if let [
            "capabilities",
            "prepared",
            capability,
            contender,
            _operation,
            shape,
        ] = parts.as_slice()
        {
            let workload = match *capability {
                "xsd" => "Validate XSD (prepared schema, 200 records)",
                "xslt" => "Transform XSLT (prepared stylesheet, 200 records)",
                "dtd" => "Validate DTD (borrowed input, 200 records)",
                "xpath" => "Evaluate XPath (prepared inputs, 200 records)",
                _ => return Err(format!("unclassified prepared capability: {identity}").into()),
            };
            return Ok(case(
                Area::Capabilities,
                workload.into(),
                shape.to_string(),
                "exemel",
                contender.to_string(),
            ));
        }
    }
    if target == "core_adversarial" {
        if let ["adversarial", "consuming", benchmark, shape] = parts.as_slice() {
            let (workload, contender, baseline) = if let Some(flavor) =
                benchmark.strip_prefix("dom_")
            {
                (
                    "Build an owned-shape DOM (consuming case)",
                    match flavor {
                        "mutable" => "exemel-mutable",
                        "read_only" => "exemel-read-only",
                        "roxmltree" => "roxmltree",
                        _ => return Err(format!("unknown DOM contender: {identity}").into()),
                    },
                    "exemel-read-only",
                )
            } else if ["reader_", "writer_", "xpath_", "xslt_", "xsd_"]
                .iter()
                .any(|prefix| benchmark.starts_with(prefix))
                && !benchmark.starts_with("xsd_assertions")
            {
                let (operation, contender) = split_contender(benchmark)?;
                let raw_reader = ["reader_namespaces", "reader_attributes"].contains(&operation);
                (
                    match operation {
                        "reader_dtd" => "DTD default declarations (consuming case)",
                        "reader_namespaces" => "Oldest namespace binding (consuming case)",
                        "reader_attributes" => "Namespaced attributes (consuming case)",
                        "writer" => "Wide namespace output (consuming case)",
                        "xpath" => "Reverse-axis XPath (consuming case)",
                        "xslt" => "Nested XSLT numbering (consuming case)",
                        "xsd" => "XSD pattern validation (consuming case)",
                        _ => {
                            return Err(
                                format!("unclassified stress comparison: {identity}").into()
                            );
                        }
                    },
                    if raw_reader && contender == "exemel" {
                        "exemel-raw"
                    } else {
                        contender
                    },
                    if raw_reader { "exemel-raw" } else { "exemel" },
                )
            } else {
                return Ok(None);
            };
            return Ok(case(
                Area::Scaling,
                workload.into(),
                shape.to_string(),
                baseline,
                contender.into(),
            ));
        }
        if let [
            "adversarial",
            "prepared",
            component,
            operation,
            contender,
            shape,
            variant,
        ] = parts.as_slice()
        {
            let workload = match (*component, *operation) {
                ("reader", "dtd_defaults") => "DTD default declarations (borrowed case)",
                ("reader", "oldest_prefix") if *shape == "attributes" => {
                    "Namespaced attributes (borrowed case)"
                }
                ("reader", "oldest_prefix") => "Oldest namespace binding (borrowed case)",
                ("writer", "prevalidated_wide_bindings") => "Wide namespace output (borrowed case)",
                ("dom", "owned_shapes") => "Build an owned-shape DOM (borrowed case)",
                ("xpath", "reverse_nodeset") => "Reverse-axis XPath (borrowed case)",
                ("xslt", "nested_sibling_number") => "Nested XSLT numbering (borrowed case)",
                ("xsd", "precompiled_pattern") => "XSD pattern validation (borrowed case)",
                _ => return Ok(None),
            };
            let raw_reader = (*component, *operation) == ("reader", "oldest_prefix");
            let baseline = if *component == "dom" {
                "exemel-read-only"
            } else if raw_reader {
                "exemel-raw"
            } else {
                "exemel"
            };
            let contender = if raw_reader && *contender == "exemel" {
                "exemel-raw"
            } else {
                contender
            };
            let input = if *variant == "default" {
                shape.to_string()
            } else {
                format!("{shape}/{variant}")
            };
            return Ok(case(
                Area::Scaling,
                workload.into(),
                input,
                baseline,
                contender.to_string(),
            ));
        }
    }
    // The entry-point rows compare Exemel's own ways to build a tree and have no rival.
    if target == "dom_construction" && parts.first() == Some(&"dom_entry_points") {
        return Ok(None);
    }
    if ["dom_construction", "dom_traversal"].contains(&target)
        && let [_group, function, shape] = parts.as_slice()
    {
        let flavor = function
            .strip_prefix("build_dom_")
            .or_else(|| function.strip_prefix("navigate_"))
            .ok_or_else(|| format!("unclassified tree comparison: {identity}"))?;
        let contender = match flavor {
            "mutable" => "exemel-mutable",
            "read_only" => "exemel-read-only",
            "roxmltree" => "roxmltree",
            "xmltree" => "xmltree",
            _ => return Err(format!("unknown tree contender: {identity}").into()),
        };
        let (title, baseline) = if target == "dom_construction" {
            ("Parse and traverse (owned XML input)", "exemel-read-only")
        } else {
            (
                "Traverse prepared trees (boundary cross-check)",
                "exemel-mutable",
            )
        };
        return Ok(case(
            Area::Boundaries,
            title.into(),
            shape.to_string(),
            baseline,
            contender.into(),
        ));
    }
    if target == "reader_attribute_comparisons"
        && let [group, benchmark, shape] = parts.as_slice()
    {
        let (operation, contender) = split_contender(benchmark)?;
        let title = match (*group, operation) {
            ("attribute_group", "attributes") => "Decode attributes (owned XML input)",
            ("checked_attribute_group", "checked_attributes") => "Detect duplicate attributes",
            _ => return Err(format!("unclassified attribute comparison: {identity}").into()),
        };
        return Ok(case(
            if *group == "attribute_group" {
                Area::Boundaries
            } else {
                Area::Everyday
            },
            title.into(),
            shape.to_string(),
            "exemel-raw",
            if contender == "exemel" {
                "exemel-raw"
            } else {
                contender
            }
            .into(),
        ));
    }
    if target == "reader" {
        if let ["reader_group", operation, input] = parts.as_slice()
            && let Some((workload, input, contender)) = stream_row(operation, input)
        {
            return Ok(case(
                Area::Additional,
                workload.into(),
                input,
                if workload == STREAM_FILE {
                    "exemel"
                } else {
                    "exemel-text"
                },
                contender,
            ));
        }
        if let ["reader_group", operation, "attributes"] = parts.as_slice() {
            let contender = match *operation {
                "parse_attribute_values" => "exemel-cooked",
                "parse_raw_attribute_values" => "exemel-raw",
                "parse_quick_xml_attribute_values" => "quick-xml",
                _ => return Ok(None),
            };
            return Ok(case(
                Area::Boundaries,
                "Decode 500 attribute-heavy elements".into(),
                "attributes".into(),
                "exemel-raw",
                contender.into(),
            ));
        }
        return Ok(None);
    }
    Err(format!("unclassified benchmark identity: {target}/{identity}").into())
}

/// The workload, input, and column of a published streaming-reader case.
///
/// Each row is one document. Its columns are the slice sizes in which `ByteReader` receives the
/// bytes, beside `exemel-text`, which is `StringEventReader` on the decoded text.
fn stream_row(operation: &str, input: &str) -> Option<(&'static str, String, String)> {
    let (workload, document, column) = match operation {
        "push_byte_reader_utf8" | "push_byte_reader_latin1" | "push_byte_reader_recover" => {
            let (document, chunk) = input.rsplit_once('_')?;
            let workload = match operation {
                "push_byte_reader_utf8" => STREAM_UTF8,
                "push_byte_reader_latin1" => STREAM_LATIN1,
                _ => STREAM_RECOVER,
            };
            (
                workload,
                document,
                STREAM_CHUNKS
                    .contains(&chunk)
                    .then(|| format!("exemel-{chunk}"))?,
            )
        }
        "read_decoded_text" => {
            let (document, text) = input.rsplit_once('_')?;
            let workload = match text {
                "unicode" => STREAM_UTF8,
                "latin1" => STREAM_LATIN1,
                _ => return None,
            };
            (workload, document, "exemel-text".to_owned())
        }
        "read_recover_text" => (STREAM_RECOVER, input, "exemel-text".to_owned()),
        "read_file" => (STREAM_FILE, input, "exemel".to_owned()),
        _ => return None,
    };
    let published = match workload {
        STREAM_RECOVER => document == "wide_errors",
        STREAM_FILE => ["mib1", "mib64"].contains(&document),
        _ => STREAM_DOCUMENTS.contains(&document),
    };
    published.then(|| (workload, document.to_owned(), column))
}

fn split_contender(benchmark: &str) -> Result<(&str, &str)> {
    for (suffix, name) in [
        ("quick_xml", "quick-xml"),
        ("xml_rs", "xml-rs"),
        ("exemel_cooked", "exemel-cooked"),
        ("exemel", "exemel"),
        ("fastxml", "fastxml"),
        ("xrust", "xrust"),
        ("sxd", "sxd-xpath"),
        ("oxixml", "oxixml-dtd"),
    ] {
        if let Some(operation) = benchmark.strip_suffix(&format!("_{suffix}")) {
            return Ok((operation, name));
        }
    }
    Err(format!("unknown comparison contender: {benchmark}").into())
}

fn integer(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn input_order(input: &str) -> (usize, &str, usize, &str) {
    let shape = ["wide", "deep", "text", "namespaces", "small", "large"]
        .iter()
        .position(|shape| input.starts_with(shape))
        .unwrap_or(6);
    let prefix = input.trim_end_matches(|ch: char| ch.is_ascii_digit());
    let number = input[prefix.len()..].trim_start_matches('0');
    (shape, prefix, number.len(), number)
}

fn workload_description(workload: &str) -> Result<&'static str> {
    let description = match workload {
        "Count elements" => {
            "Each reader scans an XML document of about 1 MiB and counts the element start tags. It does not build a tree. \
            The four standard shapes are `wide`, `deep`, `text`, and `namespaces`.\n\n\
            The `wide` shape has flat records, and `deep` has nested elements. The `text` shape has one large text body with references. \
            Each element in `namespaces` declares a new namespace identifier. \
            The `namespaces_repeated` shape has the same elements, with eight namespace identifiers that repeat.\n\n\
            The benchmark does not request attribute values. The measurement excludes input generation. \
            The `exemel-raw` column uses `RawReader`, the internal reader under the DOM builder. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Decode all attribute values" => {
            "Each reader scans the four standard shapes and decodes every attribute value except namespace declarations. \
            It adds the decoded lengths to a total, so a reader cannot leave the decoding to a later caller. \
            The benchmark prepares the XML text before the call and keeps it after the call. \
            The `exemel-raw` column uses the internal `RawReader`. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Detect duplicate attributes" => {
            "Each parser reads one empty element with 16 to 4,096 distinct attributes and looks for duplicate names. \
            Every input is valid and has no duplicates. Thus the rows measure the duplicate test during a successful parse, not an early stop on an error. \
            The measurement excludes input generation but includes disposal of the input string. \
            The `exemel-raw` column uses `CheckedRawAttrs`, an internal attribute checker. The `exemel-cooked` column reads the element with the public `StringEventReader`."
        }
        "Export 500 contacts to XML" => {
            "Each writer converts 500 prepared contacts into an XML document with name, age, and phone fields. \
            The measurement includes writer setup, number formatting, escaping, and creation of the output buffer. \
            The `exemel` and `exemel-indented` columns write explicit events. The `exemel-indented` column also indents the output with two spaces, so it uses the configured writer instead of the compact one.\n\n\
            The `exemel-derived` column uses derived serialization. The `exemel-scoped` column uses scoped element calls. \
            The benchmark creates the contacts and makes sure that the output is correct before the measurement."
        }
        "Parse and traverse a document tree" => {
            "Each parser builds a document object model (DOM), which is an XML tree in memory, from one of the four standard shapes. \
            It then visits every node and adds the attribute counts to a total. The measurement includes parsing, traversal, and tree destruction. \
            The benchmark keeps the input text. Exemel owns its tree data, but roxmltree borrows the XML text."
        }
        "Resolve element namespaces" => {
            "Each reader scans the four standard shapes and `namespaces_repeated`, and resolves the namespace of every element. \
            It adds the lengths of the resolved namespace identifiers to a total, so a plain scan of element names is not enough. \
            The measurement includes parsing and namespace processing. It excludes input generation. \
            The `exemel-raw` column uses the internal `NamespaceReader`, which only tests and benchmarks call. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Traverse a prepared document tree" => {
            "Each crate visits every node in an existing tree and adds its attribute count to a total. The trees come from the four standard shapes. \
            The measurement excludes parsing, tree construction, and tree destruction. Thus it measures only navigation through a tree that an application already holds. \
            The `exemel-mutable` and `exemel-read-only` columns use the counting visitor `for_each_descendant_with_attribute_count`. \
            The `-generic` columns walk the same trees with the `descendants()` and `attributes()` iterators."
        }
        "Compile XPath" => {
            "Each crate compiles an XPath expression and does not evaluate it. \
            The `forward` query is `//item[@id]/name`, and the `reverse` query is `//desc/preceding-sibling::name`. \
            The measurement includes compilation and disposal of the compiled expression. It excludes XML parsing and query evaluation."
        }
        "Compile XSD (owned input)" => {
            "Each crate parses and compiles an XSD schema for item records with required attributes and typed integer values. \
            The benchmark prepares the schema text before the call. The measurement includes compilation, and disposal of the compiled schema and of its input string. \
            No instance document is validated."
        }
        "Compile XSLT (owned input)" => {
            "Each crate parses and compiles a stylesheet that turns item records into report rows. Each row copies the SKU attribute and the name of the item. \
            The benchmark prepares the stylesheet text before the call. The measurement includes disposal of the text and of the compiled stylesheet. \
            No source document is transformed."
        }
        "Evaluate XPath (owned inputs, 500 records)" => {
            "Each crate evaluates the forward and reverse XPath queries on a tree of 500 records and counts the selected nodes. \
            The forward query selects item names. The reverse query finds the names before description elements. \
            The benchmark builds the tree and compiles the queries before the call. The measured function owns both inputs, so the measurement includes their destruction."
        }
        "Evaluate XPath (prepared inputs, 200 records)" => {
            "Each crate evaluates `//item[@id]/name` on an existing tree of 200 records and counts the selected nodes. \
            The benchmark prepares the tree and the compiled expression before the call and keeps them after it. \
            The measurement excludes XML parsing, query compilation, and destruction of those inputs."
        }
        "Transform XSLT (owned inputs, 500 records)" => {
            "Each crate applies a compiled stylesheet to XML text with 500 item records. The transformation creates report rows with SKU attributes and item names. \
            The measurement includes source parsing, transformation, result serialization, and disposal of the owned inputs. It excludes stylesheet compilation."
        }
        "Transform XSLT (prepared stylesheet, 200 records)" => {
            "Each crate applies a prepared stylesheet to XML text with 200 item records and serializes the report. Each call parses the source XML again. \
            The benchmark keeps the stylesheet and the source text after the call. The measurement excludes their preparation and destruction. \
            It includes source parsing, transformation, and output creation."
        }
        "Validate DTD (borrowed input, 200 records)" => {
            "Each crate parses and validates a document of 200 records with a DTD in its XML text. \
            Each record has a required ID attribute. The DTD also declares 16 element types that the document does not use. \
            The benchmark prepares the input string before the call and keeps it after the call. Each call parses the DTD and validates the document."
        }
        "Validate DTD (owned input)" => {
            "Each crate parses and validates a document of 500 records with an embedded DTD and required ID attributes. \
            The `small` input declares four unused element types, and `large` declares 256. Thus the declaration tables change, but the number of records does not. \
            The measurement excludes input generation but includes disposal of the input string."
        }
        "Validate XSD (owned inputs, 500 records)" => {
            "Each crate uses a compiled XSD schema to parse and validate an XML document with 500 records. \
            The schema constrains the child structure, the required attributes, and the nonnegative integer values. \
            The benchmark compiles the schema before the call. The measurement includes parsing, validation, and destruction of the owned schema and input text."
        }
        "Validate XSD (prepared schema, 200 records)" => {
            "Each crate parses and validates an XML document of 200 records against an existing XSD schema. \
            The schema constrains the record structure, the required attributes, and the integer values. \
            The benchmark keeps the schema and the input text after each call. The measurement excludes their preparation and destruction. \
            It includes document parsing and validation."
        }
        "Build an owned-shape DOM (borrowed case)" => {
            "Each parser builds a tree and visits its nodes, names, attributes, and text to make a checksum. Then it discards the tree. \
            The flat input has 256 children with distinct element names and values. The deep inputs have 16, 32, or 64 nested elements below the root. \
            The input text is borrowed, and the benchmark keeps it after the call."
        }
        "Build an owned-shape DOM (consuming case)" => {
            "Each parser builds a tree and reads its nodes and values to make a checksum. Then it discards the tree. \
            The `wide` rows have 128 or 1,024 children with distinct names and values. The `deep` rows have 16, 32, or 64 nested elements below the root. \
            The measurement excludes input generation but includes disposal of the owned input string."
        }
        "DTD default declarations (borrowed case)" => {
            "Each crate parses and validates a document with 64 item elements. Its embedded DTD has 64 default attribute declarations. \
            Every default applies to every item, so the work includes declaration lookup and default attribute processing. \
            The input string is borrowed and kept. The measured call includes DTD parsing and validation."
        }
        "DTD default declarations (consuming case)" => {
            "Each crate parses and validates a document with 64 item elements and an embedded DTD. \
            The `d16`, `d128`, and `d512` rows declare 16, 128, and 512 default attributes that apply to every item. The record count stays the same as the declaration tables grow. \
            The measurement excludes input generation but includes disposal of the owned input."
        }
        "Namespaced attributes (borrowed case)" => {
            "Each reader parses 256 child elements. Their attributes use `p0`, the first of 64 namespace prefixes that the root declares. \
            The reader resolves the namespace of each attribute, decodes its value, and adds both lengths to a total. The total excludes namespace declarations. \
            The input text is borrowed, and the benchmark keeps it after the call.\n\n\
            The `exemel-raw` column uses the internal `NamespaceReader`. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Namespaced attributes (consuming case)" => {
            "Each reader parses 256 child elements. Their attributes use `p0`, the first of 512 namespace prefixes that the root declares. \
            The reader resolves the attribute namespaces, decodes the values, and adds their lengths to a total. The total excludes namespace declarations. \
            The measurement excludes input generation. The measured call destroys the owned input string.\n\n\
            The `exemel-raw` column uses the internal `NamespaceReader`. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Nested XSLT numbering (borrowed case)" => {
            "A compiled stylesheet applies `xsl:number` to one `tail` element at each of 32 nested levels. This tests sibling numbering in a deeply nested source tree. \
            The measurement includes source parsing, transformation, and result serialization. \
            The stylesheet and the source text are borrowed, so the measurement excludes their preparation and destruction."
        }
        "Nested XSLT numbering (consuming case)" => {
            "A compiled stylesheet applies `xsl:number` to `tail` elements in documents with 16, 32, or 64 nested levels. \
            The measurement includes source parsing, transformation, and result serialization. \
            The benchmark compiles the stylesheet before the call. The measured function owns the stylesheet and the source text, so the measurement includes their destruction."
        }
        "Oldest namespace binding (borrowed case)" => {
            "Each reader resolves the namespaces of 256 child elements against 64 prefixes that the root declares. \
            Every child uses `p0`, the first prefix that the root declares, not the last one. \
            The reader adds the lengths of the resolved namespace identifiers to a total. The measurement excludes input generation and destruction. \
            The `exemel-raw` column uses the internal `NamespaceReader`. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Oldest namespace binding (consuming case)" => {
            "Each reader resolves the namespaces of 256 child elements. All of them use the first prefix that the root declares. \
            The `b16`, `b128`, and `b512` rows change the number of declared prefixes, and the child count stays the same. \
            The reader adds the resolved namespace lengths to a total. The measurement excludes input generation but includes destruction of the owned input string.\n\n\
            The `exemel-raw` column uses the internal `NamespaceReader`. The `exemel-cooked` column uses the public `StringEventReader`."
        }
        "Reverse-axis XPath (borrowed case)" => {
            "Each crate evaluates `//tail/preceding-sibling::item` on a prepared tree. The tree has 32 `item` elements followed by 32 `tail` elements. \
            Many tails select the same items, but the result must contain each item once. \
            The benchmark keeps the tree and the compiled query. The measurement excludes parsing, compilation, and their destruction."
        }
        "Reverse-axis XPath (consuming case)" => {
            "Each crate evaluates `//tail/preceding-sibling::item` on prepared trees and counts the distinct results. \
            A row labeled `n16` has 16 `item` elements followed by 16 `tail` elements. The other rows use the same layout. \
            The benchmark parses the tree and compiles the query before the call. The measurement includes destruction of the owned tree and compiled query."
        }
        "Wide namespace output (borrowed case)" => {
            "Each writer creates XML with 200 child elements and 16 or 128 namespace declarations on the root. The children and their ID attributes use the first declared prefix. \
            The benchmark prepares the prefix strings and namespace identifiers before the call and keeps them after it. \
            The measurement includes writer setup, namespace processing, formatting, and output creation."
        }
        "Wide namespace output (consuming case)" => {
            "Each writer creates XML with 200 children and 16 or 512 namespace declarations on the root. The children and their ID attributes use the first prefix. \
            The measurement excludes preparation of the prefix and namespace strings. It includes output creation and disposal of the owned inputs and the output string."
        }
        "XSD pattern validation (borrowed case)" => {
            "Each crate parses and validates 128 code values against a compiled XSD pattern. \
            The pattern requires eight uppercase letters, eight digits, and 32 lowercase letters, with hyphens between the groups. \
            The benchmark compiles the schema before the call. The schema and the input text are borrowed and kept. \
            The measurement includes document parsing and validation."
        }
        "XSD pattern validation (consuming case)" => {
            "Each crate parses and validates 64, 512, or 2,048 code values against a compiled XSD pattern. \
            The pattern requires eight uppercase letters, eight digits, and 32 lowercase letters, with hyphens between the groups. \
            The benchmark compiles the schema and generates the input before the call. \
            The measurement includes validation, document parsing, and disposal of the owned schema and input text."
        }
        STREAM_UTF8 => {
            "`ByteReader` receives a UTF-8 document in slices. The benchmark counts the delivered events, their attributes, and their text. \
            The `attributes` input has 500 elements with ten attributes each. The `forwarding` input has 1,000 elements with namespace declarations and prefixed attributes. \
            The `wide` and `deep` inputs are the standard shapes of about 1 MiB.\n\n\
            The `exemel-4k`, `exemel-64k`, and `exemel-slice` columns push the bytes in 4 KiB slices, in 64 KiB slices, or as one slice. \
            The `exemel-text` column reads the same text with `StringEventReader`, which needs no decoding and sees the whole input at once. \
            The measurement excludes input generation but includes disposal of the owned input."
        }
        STREAM_LATIN1 => {
            "The documents of the UTF-8 table declare ISO-8859-1. About one character in ten of their text and attribute values is a Latin-1 character above U+007F. \
            `ByteReader` receives the encoded bytes in 4 KiB slices, in 64 KiB slices, or as one slice, and decodes them while it parses. \
            The `exemel-text` column reads the decoded text with `StringEventReader`. The difference from that column is the cost of decoding and of incremental input."
        }
        STREAM_RECOVER => {
            "Recover mode is a reader mode that repairs some errors and continues. \
            The `wide_errors` input is the `wide` document with two errors in every record. The first error is a stray end tag, which recover mode drops. \
            The second error is an unclosed element, which the end tag of the parent element closes. \
            `ByteReader` in recover mode receives the bytes in 64 KiB slices (`exemel-64k`). \
            The `exemel-text` column reads the same text with `StringEventReader` in recover mode, which sees the whole input at once."
        }
        STREAM_FILE => {
            "`IoEventReader::from_file` reads a file with the `wide` shape. The file is 1 MiB (`mib1`) or 64 MiB (`mib64`). \
            The benchmark counts the delivered events, their attributes, and their text. \
            The benchmark writes the file before the measurement, so the file is in the page cache of the operating system."
        }
        "Decode 500 attribute-heavy elements" => {
            "Each reader parses 500 item elements with ten attributes each and adds the decoded value lengths to a total. \
            The `exemel-raw` column uses the internal `RawReader`, which reads attributes on demand. The `exemel-cooked` column uses the public `StringEventReader`, which produces decoded XML events. \
            The quick-xml case requests normalized values. The measurement excludes input generation but includes destruction of the owned input string."
        }
        "Decode attributes (owned XML input)" => {
            "Each reader scans the four standard shapes, decodes every attribute value except namespace declarations, and adds the decoded lengths to a total. \
            The `exemel-raw` column uses the internal `RawReader`, and `exemel-cooked` uses the public `StringEventReader`. The quick-xml case requests normalized values. \
            Unlike in \"Decode all attribute values\", the measured function owns the XML string. The measurement includes its destruction but excludes input generation."
        }
        "Parse and traverse (owned XML input)" => {
            "Each parser builds a tree from one of the four standard shapes, counts its nodes and attributes, and discards the tree. \
            Unlike in \"Parse and traverse a document tree\", the measured function also owns and discards the XML text. \
            The measurement excludes input generation. It includes parsing, traversal, tree destruction, and input destruction."
        }
        "Traverse prepared trees (boundary cross-check)" => {
            "Each crate visits every node in trees from the four standard shapes and counts the attributes. \
            This repeats \"Traverse a prepared document tree\" through a separate set of benchmark functions. \
            The benchmark prepares the trees before the call and keeps them after it. The measurement excludes parsing, construction, and tree destruction."
        }
        "Serialize a prepared tree" => {
            "Exemel serializes a prepared tree to an XML string. \
            The trees come from the four standard shapes (`wide`, `deep`, `text`, and `namespaces`), and the benchmark builds them before the call. \
            The measurement includes creation of the output string. No other crate is measured on this task."
        }
        "XPath over a prepared tree" => {
            "Exemel evaluates a compiled XPath expression over a prepared tree of 5,000 item records and counts the selected nodes. \
            The `select` input uses `//item[@id]/name`. The `select_reverse` input uses the reverse axis in `//desc/preceding-sibling::name`. \
            The benchmark compiles the expression and builds the tree before the call. No other crate is measured on these inputs."
        }
        "XSD compilation and validation phases" => {
            "Exemel compiles a small XSD schema for item records, validates a document of 2,000 records against it, or does both. \
            Each record has `id`, `sku`, and `qty` attributes and `name` and `desc` child elements. \
            The `compile` input measures schema compilation from text. The `compile+validate` input measures both steps.\n\n\
            The `validate` input parses the document and validates it against a schema that the benchmark compiles before the call. \
            The `stream` input validates the document bytes with a streaming schema and does not build a tree. \
            Its `id` and `qty` types restrict `xs:integer`, because the streaming subset has no `xs:nonNegativeInteger`."
        }
        "Validate Schematron over a read-only tree" => {
            "Exemel validates a catalog of `item` records against a compiled Schematron schema. \
            The document is a prepared `ReadOnlyDocument`, which has no element-name index. Schematron validation uses this store by default.\n\n\
            The `records300` and `records3000` inputs have 300 and 3,000 items. One pattern tests them with two assertions and one report. \
            The `patterns100` input adds 100 single-rule patterns to the 300-item document. Their contexts match no element. \
            The benchmark compiles the schema and builds the tree before the call."
        }
        "DTD document and declaration scaling" => {
            "Exemel reads a document that has an internal DTD subset and validates it during the read. \
            The `records500` and `records5000` inputs have 500 and 5,000 `item` elements and 16 unused filler element declarations. \
            The `decls256` input has 500 `item` elements and 256 filler declarations. Each item has an `ID` attribute and three `CDATA` attributes."
        }
        "XSLT construction-inclusive phases" => {
            "Exemel compiles an XSLT 1.0 stylesheet, applies it to a document of 2,000 records, or does both. The stylesheet turns each `item` record into a `row` element. \
            The `compile` input measures stylesheet compilation from text. The `compile+transform` input measures both steps. \
            The `transform` input parses the document and applies a stylesheet that the benchmark compiles before the call. \
            The measurement includes serialization of the result."
        }
        "Canonicalize a prepared tree" => {
            "Exemel canonicalizes a prepared tree and returns the canonical bytes. \
            The `records` input is a document of 2,000 records in Canonical XML 1.0. The `deep` input is 64 nested elements that use three namespace prefixes, in Canonical XML 1.0. \
            The `deep-exclusive` input is the same tree in Exclusive Canonical XML. The benchmark builds the tree before the call."
        }
        "Sign or verify a prepared document" => {
            "The `sign` input signs a prepared document of 200 `item` elements, with one signature reference for each element. \
            The `verify` input verifies every reference of that signature. \
            A fast FNV-1a hash, which is not cryptographic, replaces the digest and signature algorithms. \
            Thus the figures measure the XML work: reference resolution, canonicalization, and encoding. The benchmark builds the document before the call."
        }
        _ => return Err(format!("missing description for comparison workload: {workload}").into()),
    };
    Ok(description)
}

fn render(packages: &BTreeMap<String, String>, rows: &Rows) -> Result<String> {
    let mut text = String::from(
        "# Performance\n\nGenerated by `crates/exemel/scripts/perf_report.rs`. Do not edit this file by hand.\n\n",
    );
    text.push_str("Numbers in the benchmark tables are instruction counts for each call. Smaller numbers are better.\n\n\
        This table gives the versions of the third-party crates in the comparisons.\n\n\
        | Compared crate | Version |\n|---|---|\n");
    for &rival in RIVALS {
        writeln!(text, "| {rival} | {} |", packages[rival]).unwrap();
    }
    let mut previous = None;
    let mut previous_workload = String::new();
    for case in rows.keys() {
        if previous != Some(case.area) {
            write!(text, "\n## {}\n", case.area.title()).unwrap();
            previous = Some(case.area);
            previous_workload.clear();
        }
        if case.workload == previous_workload {
            continue;
        }
        previous_workload = case.workload.clone();
        let mut group: Vec<_> = rows
            .iter()
            .filter(|(other, _)| other.area == case.area && other.workload == case.workload)
            .collect();
        group.sort_by(|(left, _), (right, _)| {
            input_order(&left.input).cmp(&input_order(&right.input))
        });
        let mut contenders: Vec<_> = group
            .iter()
            .flat_map(|(_, counts)| counts.keys().map(String::as_str))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        contenders.sort_by_key(|who| {
            let (name, default_target) = who
                .strip_suffix(DEFAULT_TARGET_COLUMN)
                .map_or((*who, false), |name| (name, true));
            (
                if name == case.baseline {
                    0
                } else if name.starts_with("exemel") {
                    1
                } else {
                    2
                },
                name,
                default_target,
            )
        });
        write!(
            text,
            "\n### {}\n\n{}\n\n| Input |",
            case.workload,
            workload_description(&case.workload)?
        )
        .unwrap();
        for who in &contenders {
            write!(text, " {who} |").unwrap();
        }
        text.push_str("\n|---|");
        for _ in &contenders {
            text.push_str("---:|");
        }
        text.push('\n');
        for (row, counts) in group {
            write!(text, "| `{}` |", row.input).unwrap();
            for who in &contenders {
                write!(
                    text,
                    " {} |",
                    counts
                        .get(*who)
                        .map_or_else(|| "not measured".into(), |count| integer(*count))
                )
                .unwrap();
            }
            text.push('\n');
        }
    }
    Ok(text)
}

/// The heap table for the streaming-reader rows, in `stream_memory_cases` order.
fn render_stream_memory(memory: &[StreamMemoryRow]) -> Result<String> {
    let mut text = String::from(
        "\n### Heap use of the streaming readers\n\n\
        The memory benchmark `reader_stream_memory` runs each streaming row above once under a counting allocator. \
        It counts the events that the reader delivers. \
        The table gives the number of allocation calls and the requested bytes, each divided by the number of events. \
        It also gives the largest number of heap bytes that are live at one time. Smaller numbers are better.\n\n\
        | Workload | Input | Reader | Events | Allocations per event | Allocated bytes per event | Peak heap bytes |\n\
        |---|---|---|---:|---:|---:|---:|\n",
    );
    for (scenario, input) in stream_memory_cases() {
        let row = memory
            .iter()
            .find(|row| row.scenario == scenario && row.input == input)
            .ok_or_else(|| format!("missing streaming heap measurement {scenario}/{input}"))?;
        let (workload, document, column) = stream_row(scenario, &input)
            .ok_or_else(|| format!("unclassified streaming heap measurement {scenario}/{input}"))?;
        let per_event = |value: u64| value as f64 / row.events as f64;
        writeln!(
            text,
            "| {workload} | `{document}` | {column} | {} | {:.3} | {:.1} | {} |",
            integer(row.events),
            per_event(row.allocations),
            per_event(row.total),
            integer(row.peak)
        )
        .unwrap();
    }
    Ok(text)
}

/// The heap table for the canonicalization and signing workloads, in `MEMORY_ROWS` order.
fn render_memory(memory: &[MemoryRow]) -> Result<String> {
    let mut text = String::from(
        "\n### Heap use of canonicalization and signing\n\n\
        The memory benchmark `core_memory` runs each canonicalization and signing workload once under a counting allocator. \
        The table gives the number of allocation calls and the largest number of heap bytes that are live at one time. \
        The `records`, `deep`, `deep-exclusive`, `sign`, and `verify` inputs are the same as in the instruction tables above. \
        The `subset` input canonicalizes a node set: every node of a namespaced document with 300 elements, except the document node. \
        The `subset-deep` input does the same for eight chains of 64 nested elements. Smaller numbers are better.\n\n\
        | Workload | Input | Heap allocations | Peak heap bytes |\n|---|---|---:|---:|\n",
    );
    for &(scenario, shape) in MEMORY_ROWS {
        let row = memory
            .iter()
            .find(|row| row.scenario == scenario && row.shape == shape)
            .ok_or_else(|| format!("missing heap measurement {scenario}/{shape}"))?;
        let workload = match scenario {
            "canonicalize" => "Canonicalize a prepared tree",
            "sign_verify" => "Sign or verify a prepared document",
            _ => return Err(format!("unclassified heap workload: {scenario}").into()),
        };
        writeln!(
            text,
            "| {workload} | `{shape}` | {} | {} |",
            integer(row.allocations),
            integer(row.peak)
        )
        .unwrap();
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn benchmark_toolchain_is_independent_of_the_script_runner() {
        assert_eq!(
            Args::try_parse_from(["perf_report"]).unwrap().toolchain,
            "stable"
        );
        assert_eq!(
            Args::try_parse_from(["perf_report", "--toolchain", "1.99.0"])
                .unwrap()
                .toolchain,
            "1.99.0"
        );
    }

    #[test]
    fn compiler_versions_match_with_newlines_or_pipes() {
        let joined = "rustc 1.99.0 (b9 2026-09-28) | binary: rustc | release: 1.99.0";
        let lines = "rustc 1.99.0 (b9 2026-09-28)\nbinary: rustc\nrelease: 1.99.0\n";
        assert!(compiler_lines(joined).eq(compiler_lines(lines)));
        assert_eq!(
            compiler_lines(joined).next(),
            Some("rustc 1.99.0 (b9 2026-09-28)")
        );
        assert!(!compiler_lines(joined).eq(compiler_lines("rustc 1.98.0\nbinary: rustc")));
    }

    fn measured(identity: &str, value: Value) -> Entry {
        Entry {
            identity: identity.into(),
            results: BTreeMap::from([(
                "gungraun.callgrind".into(),
                EngineResult {
                    metrics: BTreeMap::from([("Ir".into(), serde_json::json!({"value":value}))]),
                },
            )]),
        }
    }

    #[test]
    fn prepared_limits_require_every_row_and_accept_the_ceiling() {
        let limits = &[("first", 100), ("second", 200)];
        let mut entries = vec![measured("first", 100.into())];
        assert!(check_limits(&entries, limits).is_err());
        entries.push(measured("second", 200.into()));
        check_limits(&entries, limits).unwrap();
        entries[1] = measured("second", 201.into());
        assert!(check_limits(&entries, limits).is_err());
    }

    #[test]
    fn instruction_counts_must_be_positive_integers_from_callgrind() {
        assert_eq!(instructions(&measured("x", 123.into())).unwrap(), 123);
        for value in [Value::Null, 0.into(), (-1).into(), serde_json::json!(12.5)] {
            assert!(instructions(&measured("x", value)).is_err());
        }
        let mut wrong_engine = measured("x", 123.into());
        let result = wrong_engine.results.remove("gungraun.callgrind").unwrap();
        wrong_engine.results.insert("criterion".into(), result);
        assert!(instructions(&wrong_engine).is_err());
    }

    #[test]
    fn legacy_phase_names_become_inputs_not_fake_competitors() {
        let (case, who) = classify(
            "core_comparisons",
            "validate_schema/exemel/compile+validate/default",
        )
        .unwrap()
        .unwrap();
        assert_eq!(who, "exemel");
        assert_eq!(case.input, "compile+validate");
        assert_eq!(case.area, Area::Additional);
        assert!(classify("core_comparisons", "unregistered/exemel/default").is_err());
    }

    #[test]
    fn paired_capability_inputs_and_aliases_match_without_merging_phases() {
        let (own, _) = classify(
            "core_capabilities",
            "capabilities/consuming/compile_xsd_exemel/exemel",
        )
        .unwrap()
        .unwrap();
        let (other, rival) = classify(
            "core_capabilities",
            "capabilities/consuming/compile_xsd_fastxml/fastxml",
        )
        .unwrap()
        .unwrap();
        assert_eq!(own, other);
        assert_eq!(rival, "fastxml");
        let (prepared, _) = classify(
            "core_capabilities",
            "capabilities/prepared/xsd/exemel/validate/default",
        )
        .unwrap()
        .unwrap();
        assert_ne!(own, prepared);
        let (_, alias) = classify(
            "core_capabilities",
            "capabilities/consuming/evaluate_xpath_sxd/reverse",
        )
        .unwrap()
        .unwrap();
        assert_eq!(alias, "sxd-xpath");
    }

    #[test]
    fn checked_attributes_use_the_same_competitor_and_fixed_baseline() {
        let (own, _) = classify(
            "reader_attribute_comparisons",
            "checked_attribute_group/checked_attributes_exemel/a4096",
        )
        .unwrap()
        .unwrap();
        let (other, rival) = classify(
            "reader_attribute_comparisons",
            "checked_attribute_group/checked_attributes_quick_xml/a4096",
        )
        .unwrap()
        .unwrap();
        assert_eq!(own, other);
        assert_eq!(rival, "quick-xml");
        let (owned, _) = classify(
            "reader_attribute_comparisons",
            "attribute_group/attributes_exemel/wide",
        )
        .unwrap()
        .unwrap();
        assert_eq!(owned.area, Area::Boundaries);
    }

    #[test]
    fn tree_entry_points_stay_out_of_the_rival_comparison() {
        assert!(
            classify("dom_construction", "dom_entry_points/byte_parser/deep")
                .unwrap()
                .is_none()
        );
        assert!(classify("dom_construction", "dom_group/build_dom_other/deep").is_err());
    }

    #[test]
    fn reader_rows_pair_the_raw_and_cooked_interfaces() {
        for (target, raw, cooked) in [
            (
                "core_comparisons",
                "stream_count/exemel/wide",
                "stream_count/exemel-cooked/wide",
            ),
            (
                "core_comparisons",
                "stream_namespaces/exemel/deep",
                "stream_namespaces/exemel-cooked/deep",
            ),
            (
                "core_adversarial",
                "adversarial/consuming/reader_attributes_exemel/b512",
                "adversarial/consuming/reader_attributes_exemel_cooked/b512",
            ),
            (
                "core_adversarial",
                "adversarial/prepared/reader/oldest_prefix/exemel/namespaces/default",
                "adversarial/prepared/reader/oldest_prefix/exemel-cooked/namespaces/default",
            ),
            (
                "reader_attribute_comparisons",
                "checked_attribute_group/checked_attributes_exemel/a16",
                "checked_attribute_group/checked_attributes_exemel_cooked/a16",
            ),
        ] {
            let (raw_case, raw_who) = classify(target, raw).unwrap().unwrap();
            let (cooked_case, cooked_who) = classify(target, cooked).unwrap().unwrap();
            assert_eq!(raw_case, cooked_case, "{raw}");
            assert_eq!(raw_case.baseline, "exemel-raw", "{raw}");
            assert_eq!(
                (raw_who.as_str(), cooked_who.as_str()),
                ("exemel-raw", "exemel-cooked")
            );
        }
        let (write, who) = classify("core_comparisons", "stream_write/exemel/default")
            .unwrap()
            .unwrap();
        assert_eq!((write.baseline, who.as_str()), ("exemel", "exemel"));
    }

    #[test]
    fn discovery_rejects_empty_or_duplicate_case_lists() {
        assert!(parse_listing("no cases").is_err());
        assert!(parse_listing("a: benchmark\na: benchmark\n").is_err());
        assert_eq!(
            parse_listing("a: benchmark\nnoise\nb: benchmark\n")
                .unwrap()
                .len(),
            2
        );
    }

    fn suite() -> Suite {
        Suite {
            expected: BTreeSet::from(["example".into()]),
            report: EngineReport {
                schema_version: METABENCH_SCHEMA,
                metadata: Metadata {
                    timestamp_utc: "2026-11-17".into(),
                    target_triple: "test-target".into(),
                    rustc_version: "test compiler".into(),
                    host_cpu: "test CPU".into(),
                    profile: "release".into(),
                    compiler_flags: None,
                    measured_backends: vec!["gungraun".into()],
                },
                entries: vec![measured("example", 100.into())],
            },
        }
    }

    #[test]
    fn incomplete_duplicate_and_wrong_engine_suites_cannot_be_published() {
        let mut missing = suite();
        validate_suite("example", &missing).unwrap();
        missing.expected.insert("missing".into());
        assert!(validate_suite("example", &missing).is_err());
        let mut duplicate = suite();
        duplicate
            .report
            .entries
            .push(measured("example", 200.into()));
        assert!(validate_suite("example", &duplicate).is_err());
        let mut unexpected = suite();
        unexpected
            .report
            .entries
            .push(measured("unexpected", 200.into()));
        assert!(validate_suite("example", &unexpected).is_err());
        let mut timing = suite();
        timing.report.metadata.measured_backends = vec!["criterion".into()];
        assert!(validate_suite("example", &timing).is_err());
        let mut debug = suite();
        debug.report.metadata.profile = "debug".into();
        assert!(validate_suite("example", &debug).is_err());
    }

    #[test]
    fn native_default_aliases_match_discovery_without_hiding_duplicate_results() {
        let mut alias = suite();
        alias.expected = BTreeSet::from(["example/default".into()]);
        validate_suite("example", &alias).unwrap();
        alias
            .report
            .entries
            .push(measured("example/default", 200.into()));
        assert!(validate_suite("example", &alias).is_err());
        alias.report.entries.pop();
        alias.expected.insert("example".into());
        assert!(validate_suite("example", &alias).is_err());
    }

    #[test]
    fn report_preserves_boundary_measurements() {
        let counts = BTreeMap::from([("exemel".into(), 100), ("quick-xml".into(), 100)]);
        let case = |area| Case {
            area,
            workload: if area == Area::Everyday {
                "Count elements"
            } else {
                "Decode attributes (owned XML input)"
            }
            .into(),
            input: "input".into(),
            baseline: "exemel",
        };
        let rows = Rows::from([
            (case(Area::Everyday), counts.clone()),
            (case(Area::Boundaries), counts),
        ]);
        let versions = RIVALS
            .iter()
            .map(|&name| (name.into(), "test-version".into()))
            .collect();
        let report = render(&versions, &rows).unwrap();
        assert_eq!(report.matches("| `input` | 100 | 100 |").count(), 2);
        assert!(report.contains("## Everyday XML workloads"));
        assert!(report.contains("## Ownership and reader API comparisons"));
    }

    #[test]
    fn undocumented_workloads_fail_instead_of_omitting_explanations() {
        assert!(
            workload_description("Unregistered workload")
                .unwrap_err()
                .to_string()
                .contains("missing description")
        );
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            version: SNAPSHOT_VERSION,
            source: "fixture".into(),
            packages: RIVALS
                .iter()
                .copied()
                .chain(["metabench"])
                .map(|name| (name.into(), "test-version".into()))
                .collect(),
            valgrind: "test-valgrind".into(),
            runner: "test-runner".into(),
            suites: SUITES
                .iter()
                .map(|name| (name.to_string(), suite()))
                .collect(),
            default_target: BTreeMap::new(),
            memory: Vec::new(),
            stream_memory: Vec::new(),
        }
    }

    #[test]
    fn report_contains_exact_instruction_counts_and_no_old_measurement_columns() {
        let mut snapshot = snapshot();
        let case = Case {
            area: Area::Everyday,
            workload: "Count elements".into(),
            input: "wide".into(),
            baseline: "exemel",
        };
        let rows = Rows::from([(
            case,
            BTreeMap::from([
                ("exemel".into(), 1_234_567),
                ("quick-xml".into(), 2_469_134),
            ]),
        )]);
        let report = render(&snapshot.packages, &rows).unwrap();
        assert!(report.contains("| `wide` | 1,234,567 | 2,469,134 |\n"));
        assert!(report.contains("## Everyday XML workloads\n\n### Count elements"));
        assert_eq!(
            report.matches("instruction counts for each call").count(),
            1
        );
        assert!(report.contains("Smaller numbers are better."));
        for &rival in RIVALS {
            assert!(report.contains(&format!("| {rival} | test-version |")));
        }
        assert!(report.contains("### Count elements\n\nEach reader scans"));
        for section in [
            "## Overall result",
            "## Results by area",
            "## Measurement and scope",
        ] {
            assert!(!report.contains(section));
        }
        for column in [
            "| Time |",
            "| Throughput |",
            "| Peak heap |",
            "| Retained |",
            "| Allocations |",
            "Best rival / baseline",
            "Counts are instructions per invocation",
            "Baseline:",
        ] {
            assert!(!report.contains(column));
        }
        assert!(
            collect(&snapshot, "changed source")
                .unwrap_err()
                .to_string()
                .contains("sources changed")
        );
        snapshot.packages.remove("quick-xml");
        assert!(
            collect(&snapshot, "fixture")
                .unwrap_err()
                .to_string()
                .contains("crate version")
        );
    }

    #[test]
    fn group_filters_use_the_metabench_module_name() {
        assert_eq!(
            group_module("PARSE_ATTRIBUTE_VALUES"),
            "__metabench_group_d7282c1debfdd93eb6b032c87cf2a08a_parse_attribute_values"
        );
        assert_eq!(
            group_module("BENCH_BUILD_MUTABLE"),
            "__metabench_group_aa0c73b3cbac1c7be95396da847a139b_bench_build_mutable"
        );
    }

    /// One reader measurement from each default-target suite, with its flagged row.
    fn default_target_fixture() -> (Snapshot, Rows) {
        let mut snapshot = snapshot();
        let mut rows = Rows::new();
        for (name, identity) in [
            ("core_comparisons", "stream_count/exemel/wide"),
            (
                "core_adversarial",
                "adversarial/consuming/reader_attributes_exemel/b512",
            ),
            (
                "reader_attribute_comparisons",
                "checked_attribute_group/checked_attributes_exemel/a16",
            ),
            (
                "reader",
                "reader_group/parse_raw_attribute_values/attributes",
            ),
        ] {
            let mut suite = suite();
            suite.expected = BTreeSet::from([identity.into()]);
            suite.report.entries = vec![measured(identity, 90.into())];
            snapshot.default_target.insert(name.into(), suite);
            let (case, contender) = classify(name, identity).unwrap().unwrap();
            rows.insert(
                case,
                BTreeMap::from([(contender, 100), ("quick-xml".into(), 200)]),
            );
        }
        (snapshot, rows)
    }

    #[test]
    fn default_target_figures_become_columns_beside_their_reader_rows() {
        let (snapshot, mut rows) = default_target_fixture();
        let first = &snapshot.suites[SUITES[0]].report.metadata;
        collect_default_target(&snapshot, first, &mut rows).unwrap();
        assert_eq!(rows.len(), 4);
        for counts in rows.values() {
            assert_eq!(counts["exemel-raw (x86-64)"], 90);
        }
        let report = render(&snapshot.packages, &rows).unwrap();
        assert!(report.contains("| Input | exemel-raw | exemel-raw (x86-64) | quick-xml |"));
        assert!(report.contains("| `wide` | 100 | 90 | 200 |"));
    }

    #[test]
    fn default_target_figures_must_cover_reader_rows_without_cpu_flags() {
        let (mut snapshot, rows) = default_target_fixture();
        let check = |snapshot: &Snapshot, mut rows: Rows| {
            collect_default_target(
                snapshot,
                &snapshot.suites[SUITES[0]].report.metadata,
                &mut rows,
            )
        };
        let mut cooked = rows.clone();
        cooked
            .values_mut()
            .next()
            .unwrap()
            .insert("exemel-cooked".into(), 100);
        assert!(
            check(&snapshot, cooked)
                .unwrap_err()
                .to_string()
                .contains("no default-target exemel-cooked")
        );
        snapshot
            .default_target
            .get_mut("reader")
            .unwrap()
            .report
            .metadata
            .compiler_flags = Some("-C target-cpu=x86-64-v3".into());
        assert!(check(&snapshot, rows.clone()).is_err());
        let (mut snapshot, rows) = default_target_fixture();
        let tree = snapshot.default_target.get_mut("core_comparisons").unwrap();
        tree.expected = BTreeSet::from(["build_tree/exemel/wide".into()]);
        tree.report.entries = vec![measured("build_tree/exemel/wide", 90.into())];
        assert!(
            check(&snapshot, rows.clone())
                .unwrap_err()
                .to_string()
                .contains("not an exemel reader measurement")
        );
        snapshot.default_target.remove("core_comparisons");
        assert!(check(&snapshot, rows).is_err());
    }

    fn memory_log() -> String {
        let mut log = String::from("Measuring heap use\n");
        for (index, (scenario, shape)) in MEMORY_ROWS.iter().enumerate() {
            for contender in ["exemel", "quick-xml"] {
                writeln!(
                    log,
                    r#"{{"scenario":"{scenario}","contender":"{contender}","shape":"{shape}","peak":{},"live":0,"total":9,"allocations":{}}}"#,
                    45_000 + index,
                    1_000 + index
                )
                .unwrap();
            }
        }
        log
    }

    #[test]
    fn heap_table_lists_exemel_canonicalization_and_signing_figures() {
        let rows = memory_rows(&memory_log()).unwrap();
        assert_eq!(rows.len(), MEMORY_ROWS.len());
        let table = render_memory(&rows).unwrap();
        assert!(table.contains("| Workload | Input | Heap allocations | Peak heap bytes |"));
        assert!(
            table.contains("| Canonicalize a prepared tree | `deep-exclusive` | 1,002 | 45,002 |")
        );
        assert!(
            table.contains("| Sign or verify a prepared document | `verify` | 1,006 | 45,006 |")
        );
        let missing = memory_log().replace(r#""shape":"verify""#, r#""shape":"unknown""#);
        assert!(memory_rows(&missing).is_err());
        let empty = memory_log().replace(r#""allocations":1000"#, r#""allocations":0"#);
        assert!(memory_rows(&empty).is_err());
        let mut duplicated = rows.clone();
        duplicated.push(rows[0].clone());
        assert!(validate_memory(&duplicated).is_err());
    }

    #[test]
    fn streaming_rows_pair_byte_reader_slices_with_the_text_reader() {
        let row = |identity: &str| classify("reader", identity).unwrap().unwrap();
        let (utf8, slice) = row("reader_group/push_byte_reader_utf8/wide_64k");
        let (text, column) = row("reader_group/read_decoded_text/wide_unicode");
        assert_eq!(utf8, text);
        assert_eq!(
            (utf8.area, utf8.baseline),
            (Area::Additional, "exemel-text")
        );
        assert_eq!(
            (slice.as_str(), column.as_str()),
            ("exemel-64k", "exemel-text")
        );
        let (latin1, _) = row("reader_group/read_decoded_text/wide_latin1");
        assert_ne!(latin1, utf8);
        assert_eq!(
            latin1,
            row("reader_group/push_byte_reader_latin1/wide_slice").0
        );
        assert_eq!(
            row("reader_group/push_byte_reader_recover/wide_errors_64k").0,
            row("reader_group/read_recover_text/wide_errors").0
        );
        let (file, who) = row("reader_group/read_file/mib64");
        assert_eq!((file.baseline, who.as_str()), ("exemel", "exemel"));
        for unpublished in [
            "reader_group/push_byte_reader_utf16le/wide_64k",
            "reader_group/push_byte_reader_utf8/text_64k",
            "reader_group/read_decoded_text/namespaces_unicode",
        ] {
            assert!(
                classify("reader", unpublished).unwrap().is_none(),
                "{unpublished}"
            );
        }
        for (scenario, input) in stream_memory_cases() {
            let identity = format!("reader_group/{scenario}/{input}");
            assert!(
                classify("reader", &identity).unwrap().is_some(),
                "{identity}"
            );
        }
    }

    fn stream_memory_log() -> String {
        let mut log = String::from("Measuring streaming heap use\n");
        for (index, (scenario, input)) in stream_memory_cases().iter().enumerate() {
            writeln!(
                log,
                r#"{{"scenario":"{scenario}","input":"{input}","events":4,"allocations":{index},"total":10,"peak":7,"live":0}}"#
            )
            .unwrap();
        }
        log
    }

    #[test]
    fn streaming_heap_table_divides_by_the_event_count() {
        let rows = stream_memory_rows(&stream_memory_log()).unwrap();
        let table = render_stream_memory(&rows).unwrap();
        assert!(table.contains(
            "| Stream a malformed document in recover mode | `wide_errors` | exemel-64k | 4 | 8.500 | 2.5 | 7 |"
        ));
        assert!(
            table
                .contains("| Read a file incrementally | `mib64` | exemel | 4 | 8.250 | 2.5 | 7 |")
        );
        let missing = stream_memory_log().replace(r#""input":"mib64""#, r#""input":"mib2""#);
        assert!(stream_memory_rows(&missing).is_err());
        let silent = stream_memory_log().replace(
            r#""events":4,"allocations":0,"#,
            r#""events":0,"allocations":0,"#,
        );
        assert!(stream_memory_rows(&silent).is_err());
        let mut duplicated = rows.clone();
        duplicated.push(rows[0].clone());
        assert!(validate_stream_memory(&duplicated).is_err());
    }

    #[test]
    fn input_sizes_sort_numerically_and_standard_shapes_keep_corpus_order() {
        let mut inputs = ["a4096", "a16", "a1024", "a64", "a256"];
        inputs.sort_by_key(|input| input_order(input));
        assert_eq!(inputs, ["a16", "a64", "a256", "a1024", "a4096"]);
        let mut shapes = ["namespaces", "text", "deep", "wide"];
        shapes.sort_by_key(|input| input_order(input));
        assert_eq!(shapes, ["wide", "deep", "text", "namespaces"]);
    }
}
