//! Exact heap use for the same feature-matched pattern workload as `schematron_backend`.
#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "shared benchmark allocation helpers and exact-result oracles"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/rule_inputs.rs"]
mod rule_inputs;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    let input = rule_inputs::RuleInputs::new(500, "patterns100");
    input.verify(&input.run());
    let (messages, stats) = alloc::measure(|| input.run());
    input.verify(&messages);
    println!(
        "{}",
        serde_json::json!({
            "case": "schematron-patterns100",
            "records": 500,
            "std": cfg!(feature = "std"),
            "allocations": stats.allocations,
            "allocated_bytes": stats.total,
            "peak_bytes": stats.peak,
            "retained_bytes": stats.live,
            "oracle": "pass",
        })
    );
}
