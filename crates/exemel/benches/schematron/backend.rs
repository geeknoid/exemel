//! Feature-matched pattern scaling. Build without default features to measure the `no_std` backend.
#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures and exact-result oracles"
)]

use exemel::schematron::ValidationMessage;
use std::hint::black_box;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::prepared_benchmark;
use criterion::Criterion;

#[path = "support/rule_inputs.rs"]
mod rule_inputs;

#[cfg(feature = "std")]
const SCHEMATRON_BACKEND_GROUP: &str = "schematron_std_control";
#[cfg(not(feature = "std"))]
const SCHEMATRON_BACKEND_GROUP: &str = "schematron_nostd";

fn patterns100() -> rule_inputs::RuleInputs {
    let input = rule_inputs::RuleInputs::new(500, "patterns100");
    input.verify(&input.run());
    input
}

prepared_benchmark!(
    BACKEND_PATTERNS100,
    register_patterns100,
    SCHEMATRON_BACKEND_GROUP,
    "patterns100",
    gungraun_config = benchmarks::heap_config(),
    [records500(patterns100())],
    fn backend_patterns100(input: &rule_inputs::RuleInputs) -> Vec<ValidationMessage> {
        black_box(input).run()
    }
);

fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(SCHEMATRON_BACKEND_GROUP);
    register_patterns100(&mut group);
    group.finish();
}

metabench::main!(criterion = register, benchmarks = [BACKEND_PATTERNS100]);
