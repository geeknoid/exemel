#![expect(missing_docs, reason = "local qualification driver")]

#[path = "support/processor_qualification.rs"]
mod qualification;

fn main() {
    qualification::run(false);
}
