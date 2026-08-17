//! Allocation measurements for the matched performance studies.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures and exact-result oracles"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "../support/studies.rs"]
mod studies;

#[global_allocator]
static ALLOC: alloc::Tracking = alloc::Tracking;

fn main() {
    studies::run(true);
}
