//! The same studies with the unmodified system allocator.
#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures and shared allocation measurement definitions"
)]

#[path = "../support/alloc.rs"]
mod alloc;
#[path = "../support/studies.rs"]
mod studies;

fn main() {
    studies::run(false);
}
