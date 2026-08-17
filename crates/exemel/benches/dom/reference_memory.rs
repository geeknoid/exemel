#![expect(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "benchmark fixtures and allocator measurements"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/references.rs"]
mod fixtures;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    for case in fixtures::CASES {
        for width in [1, 8, 64] {
            let source = fixtures::source(case, width);
            let (schema, schema_stats) = alloc::measure(|| fixtures::compile(&source));
            let fixture = fixtures::Fixture {
                schema,
                inputs: fixtures::inputs(case, width, 8),
                case: case.into(),
                width,
                records: 8,
            };
            fixture.check();
            fixture.check_psvi();
            let ((), stats) = alloc::measure(|| fixture.evaluate());
            assert_eq!(stats.live, 0);
            println!(
                "{{\"case\":\"{case}\",\"width\":{width},\"records\":8,\"schema_retained_bytes\":{},\"schema_peak_bytes\":{},\"runtime_allocations\":{},\"runtime_allocated_bytes\":{},\"runtime_peak_bytes\":{},\"runtime_retained_bytes\":{},\"oracle\":\"pass\"}}",
                schema_stats.live,
                schema_stats.peak,
                stats.allocations,
                stats.total,
                stats.peak,
                stats.live,
            );
        }
    }
}
