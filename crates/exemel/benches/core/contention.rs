//! Shared compiled engines on persistent workers. Each batch performs four operations per thread.
//! Use `contention_memory` to include allocations from every worker.
#![expect(
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures and exact-result oracles"
)]

use std::hint::black_box;

#[path = "../support/benchmarks.rs"]
mod benchmarks;
use benchmarks::prepared_benchmark;
use criterion::Criterion;

#[expect(
    dead_code,
    reason = "shared XPath fixtures also support store comparisons"
)]
#[path = "../xpath/support/predicated_inputs.rs"]
mod predicated_inputs;
#[expect(
    dead_code,
    reason = "shared call fixtures also support single-thread benchmarks"
)]
#[path = "../support/resumable_inputs.rs"]
mod resumable_inputs;
#[path = "../support/thread_inputs.rs"]
mod thread_inputs;

const CONTENTION_GROUP: &str = "shared_compiled_engines";

fn contention_config() -> metabench::__private::gungraun::LibraryBenchmarkConfig {
    use metabench::__private::gungraun::{Callgrind, LibraryBenchmarkConfig};
    let mut config = LibraryBenchmarkConfig::default();
    config.tool(Callgrind::with_args([
        "--toggle-collect=*worker_evaluation*",
    ]));
    config
}

prepared_benchmark!(
    SHARED_XPATH,
    register_shared_xpath,
    CONTENTION_GROUP,
    "xpath",
    gungraun_config = contention_config(),
    [
        t1_r4(thread_inputs::ThreadInputs::xpath(1)),
        t2_r4(thread_inputs::ThreadInputs::xpath(2)),
        t4_r4(thread_inputs::ThreadInputs::xpath(4)),
        t8_r4(thread_inputs::ThreadInputs::xpath(8)),
    ],
    fn shared_xpath(input: &thread_inputs::ThreadInputs) -> usize {
        black_box(input).run()
    }
);

prepared_benchmark!(
    SHARED_XSLT_SAME,
    register_shared_xslt_same,
    CONTENTION_GROUP,
    "xslt_same_registry",
    gungraun_config = contention_config(),
    [
        t1_r4(thread_inputs::ThreadInputs::xslt(1, false)),
        t2_r4(thread_inputs::ThreadInputs::xslt(2, false)),
        t4_r4(thread_inputs::ThreadInputs::xslt(4, false)),
        t8_r4(thread_inputs::ThreadInputs::xslt(8, false)),
    ],
    fn shared_xslt_same(input: &thread_inputs::ThreadInputs) -> usize {
        black_box(input).run()
    }
);

prepared_benchmark!(
    SHARED_XSLT_ALTERNATING,
    register_shared_xslt_alternating,
    CONTENTION_GROUP,
    "xslt_alternating_registries",
    gungraun_config = contention_config(),
    [
        t1_r4(thread_inputs::ThreadInputs::xslt(1, true)),
        t2_r4(thread_inputs::ThreadInputs::xslt(2, true)),
        t4_r4(thread_inputs::ThreadInputs::xslt(4, true)),
        t8_r4(thread_inputs::ThreadInputs::xslt(8, true)),
    ],
    fn shared_xslt_alternating(input: &thread_inputs::ThreadInputs) -> usize {
        black_box(input).run()
    }
);

fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(CONTENTION_GROUP);
    register_shared_xpath(&mut group);
    register_shared_xslt_same(&mut group);
    register_shared_xslt_alternating(&mut group);
    group.finish();
}

metabench::main!(
    criterion = register,
    benchmarks = [SHARED_XPATH, SHARED_XSLT_SAME, SHARED_XSLT_ALTERNATING]
);
