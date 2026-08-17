#![expect(missing_docs, reason = "local qualification driver")]

#[path = "support/processor_qualification.rs"]
mod qualification;

#[global_allocator]
static ALLOCATOR: qualification::allocation::Tracking = qualification::allocation::Tracking;

fn main() {
    qualification::run(true);
}
