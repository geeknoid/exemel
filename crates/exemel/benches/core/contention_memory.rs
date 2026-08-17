//! Exact heap use across all persistent workers, including allocations outside the controller.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures and exact-result oracles"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[expect(
    dead_code,
    reason = "shared XPath fixtures also support store comparisons"
)]
#[path = "../xpath/support/predicated_inputs.rs"]
mod predicated_inputs;
#[expect(
    dead_code,
    reason = "shared call fixtures also support single-thread benchmarks"
)]
#[path = "../support/resumable_inputs.rs"]
mod resumable_inputs;
#[path = "../support/thread_inputs.rs"]
mod thread_inputs;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    for threads in [1, 2, 4, 8] {
        for (case, registry) in [
            ("xpath", None),
            ("xslt-same", Some(false)),
            ("xslt-alternating", Some(true)),
        ] {
            let input = match registry {
                None => thread_inputs::ThreadInputs::xpath(threads),
                Some(alternating) => thread_inputs::ThreadInputs::xslt(threads, alternating),
            };
            let operations = input.operations();
            let (completed, stats) = alloc::measure(|| input.run());
            assert_eq!(completed, operations);
            println!(
                "{}",
                serde_json::json!({
                    "case": case,
                    "threads": threads,
                    "operations": operations,
                    "allocations": stats.allocations,
                    "allocated_bytes": stats.total,
                    "peak_bytes": stats.peak,
                    "retained_bytes": stats.live,
                    "oracle": "pass",
                })
            );
        }
    }
}
