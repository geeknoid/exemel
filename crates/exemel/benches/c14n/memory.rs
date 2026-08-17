//! One invocation per selected case; output excludes fixture construction and byte checks.
//! The caller pool is warm. Figures include scratch and output handles, not pool reservations or RSS.
//! Pass a case-name substring to limit the run, or `--check` to enforce the sampled ceilings.

#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "benchmark harness and shared fixture code"
)]

use std::env;
#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/namespace_staging.rs"]
mod namespace_staging;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let check = arguments.iter().any(|arg| arg == "--check");
    let filter = arguments
        .iter()
        .find(|arg| !arg.starts_with("--"))
        .map_or("", String::as_str);
    namespace_staging::memory_samples(filter, |label, fixture, path, retain| {
        let (output, stats) =
            alloc::measure(|| namespace_staging::measure(fixture, path, retain).0);
        if check {
            let shape = label.split('/').next().unwrap();
            // Smaller depth cases share the existing depth-64 upper bounds.
            let ceiling = if label.ends_with("/exclusivetrue/axisfalse/Events/retainfalse") {
                match shape {
                    "depth16" | "depth32" | "depth64" => Some((723, 6016)),
                    "attributes0" => Some((65, 1476)),
                    "attributes256" => Some((145, 52576)),
                    "text0" => Some((62, 1476)),
                    _ => None,
                }
            } else if label.ends_with("/exclusivefalse/axisfalse/Sparse/retainfalse") {
                match shape {
                    "depth16" | "depth32" | "depth64" => Some((169, 7808)),
                    _ => None,
                }
            } else {
                None
            };
            if let Some((allocations, peak)) = ceiling {
                assert!(
                    stats.allocations <= allocations,
                    "{label}: allocation ceiling"
                );
                assert!(stats.peak <= peak, "{label}: peak-memory ceiling");
            }
        }
        println!(
            "{{\"case\":\"{label}\",\"output_bytes\":{},\"allocations\":{},\"allocated_bytes\":{},\"peak_bytes\":{},\"retained_bytes\":{}}}",
            output.0, stats.allocations, stats.total, stats.peak, stats.live,
        );
        drop(output);
    });
}
