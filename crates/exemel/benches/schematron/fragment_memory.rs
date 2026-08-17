#![expect(
    dead_code,
    missing_docs,
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "benchmark fixtures and allocator measurements"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "support/fragments.rs"]
mod fixtures;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    for case in [
        "p18-control",
        "p18-flat",
        "p18-many",
        "p18-unused",
        "p18-nested",
        "p18-wide",
        "p18-deep",
    ] {
        for width in [0, 1, 32] {
            let (source, expected) = fixtures::Fixture::source(case, width);
            let (source_document, source_stats) = alloc::measure(|| fixtures::parse(&source));
            drop(source_document);
            let (schema, schema_stats) = alloc::measure(|| fixtures::compile(&source));
            let fixture = fixtures::Fixture {
                schema,
                input: fixtures::Fixture::input(32),
                expected,
                records: 32,
            };
            fixture.check();
            let ((), stats) = alloc::measure(|| fixture.check());
            assert_eq!(stats.live, 0);
            println!(
                "{{\"case\":\"{case}\",\"width\":{width},\"records\":32,\"source_document_bytes\":{},\"schema_retained_bytes\":{},\"schema_peak_bytes\":{},\"runtime_allocations\":{},\"runtime_allocated_bytes\":{},\"runtime_peak_bytes\":{},\"runtime_retained_bytes\":{},\"oracle\":\"pass\"}}",
                source_stats.live,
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
