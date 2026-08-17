//! Streaming call latency distributions, not performance gates. The default input has 2,000 records.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark arguments and exact-result oracles"
)]

use std::env;

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "../support/fixture.rs"]
mod fixture;
#[expect(
    dead_code,
    reason = "the legacy diagnostic command wrapper is unused here"
)]
#[path = "incremental.rs"]
mod incremental;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    let mut arguments = env::args().skip(1).filter(|argument| argument != "--bench");
    let records = arguments
        .next()
        .map_or(2000, |value| value.parse().unwrap());
    assert!(
        arguments.next().is_none(),
        "expected at most one record count"
    );
    incremental::run_with_records(records);
}
