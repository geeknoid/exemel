#![expect(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "benchmark fixtures and allocator measurements"
)]

use exemel::xsd::ValidationWorkspace;
#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/streaming_workspaces.rs"]
mod fixtures;
#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    for mode in ["event", "byte"] {
        for kind in fixtures::KINDS {
            for width in [1, 8, 64] {
                let case = format!("p23-{mode}-{kind}");
                let fixture = fixtures::Fixture::new(&case, width, 8);
                let mut workspace = ValidationWorkspace::default();
                let ((), cold) = alloc::measure(|| fixture.run(&mut workspace));
                let ((), warm) = alloc::measure(|| fixture.run(&mut workspace));
                let ((), clear) = alloc::measure(|| workspace.clear());
                assert_eq!(warm.live, 0);
                let ((), clear_cycle) = alloc::measure(|| {
                    fixture.run(&mut workspace);
                    workspace.clear();
                });
                assert_eq!(clear_cycle.live, 0);
                let ((), after_clear) = alloc::measure(|| fixture.run(&mut workspace));
                assert_eq!(cold.live, after_clear.live);
                println!(
                    "{{\"case\":\"{case}\",\"width\":{width},\"records\":8,\"retained_bytes\":{},\"cold_allocations\":{},\"cold_bytes\":{},\"cold_peak\":{},\"warm_allocations\":{},\"warm_bytes\":{},\"warm_peak\":{},\"warm_peak_including_retained\":{},\"warm_retained\":{},\"clear_allocations\":{},\"clear_cycle_retained\":{},\"after_clear_allocations\":{},\"after_clear_retained\":{},\"oracle\":\"pass\"}}",
                    cold.live,
                    cold.allocations,
                    cold.total,
                    cold.peak,
                    warm.allocations,
                    warm.total,
                    warm.peak,
                    cold.live + warm.peak,
                    warm.live,
                    clear.allocations,
                    clear_cycle.live,
                    after_clear.allocations,
                    after_clear.live
                );
            }
        }
    }
}
