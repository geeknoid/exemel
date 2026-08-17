#![allow(
    dead_code,
    unused_macros,
    unused_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

macro_rules! consuming_benchmark {
    (
        $identity:ident, $register:ident, $group:ident, $name:literal,
        $(gungraun_config = $config:expr,)?
        [$($case:ident($setup:expr)),+ $(,)?],
        fn $function:ident $signature:tt $(-> $output:ty)? $body:block
    ) => {
        #[metabench::benchmark($identity, $group, $name $(, gungraun_config = $config)?)]
        $(#[bench::$case($setup)])+
        fn $function $signature $(-> $output)? $body

        fn $register(
            group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
        ) {
            $(
                group.bench_with_input(
                    criterion::BenchmarkId::new(
                        $identity.benchmark_name(),
                        stringify!($case),
                    ),
                    &(),
                    |b, ()| {
                        b.iter_batched(
                            || $setup,
                            $function,
                            criterion::BatchSize::LargeInput,
                        );
                    },
                );
            )+
        }
    };
}

pub(crate) use consuming_benchmark;

pub(crate) fn heap_config() -> metabench::__private::gungraun::LibraryBenchmarkConfig {
    use metabench::__private::gungraun::{Dhat, LibraryBenchmarkConfig};
    let mut config = LibraryBenchmarkConfig::default();
    config.tool(Dhat::with_args(["--num-callers=256"]));
    config
}

macro_rules! prepared_benchmark {
    (
        $identity:ident, $register:ident, $group:ident, $name:literal,
        $(gungraun_config = $config:expr,)?
        $(filter = $filter:path,)?
        [$($case:ident($setup:expr)),+ $(,)?],
        fn $function:ident($input:ident: &$input_type:ty $(,)?) $body:block
    ) => {
        prepared_benchmark!(
            $identity, $register, $group, $name,
            $(gungraun_config = $config,)?
            $(filter = $filter,)?
            [$($case($setup)),+],
            fn $function($input: &$input_type) -> () $body
        );
    };
    (
        $identity:ident, $register:ident, $group:ident, $name:literal,
        $(gungraun_config = $config:expr,)?
        $(filter = $filter:path,)?
        [$($case:ident($setup:expr)),+ $(,)?],
        fn $function:ident($input:ident: &$input_type:ty $(,)?) -> $output:ty $body:block
    ) => {
        // Gungraun keeps native inputs until each batch finishes, so its cases pass an owned box.
        // Returning the owner keeps the input's destruction outside the measurement, while
        // Criterion passes a borrow of its prepared input.
        #[metabench::benchmark($identity, $group, $name $(, gungraun_config = $config)?)]
        $(#[bench::$case(Box::new($setup))])+
        fn $function<Owner: core::borrow::Borrow<$input_type>>(owner: Owner) -> ($output, Owner) {
            let output = {
                let $input: &$input_type = owner.borrow();
                $body
            };
            (output, owner)
        }

        fn $register(
            group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
        ) {
            let cases: &[(&str, fn() -> $input_type)] = &[
                $((stringify!($case), || $setup)),+
            ];
            for &(case, setup) in cases {
                $(if !$filter(case) {
                    continue;
                })?
                let input = setup();
                group.bench_with_input(
                    criterion::BenchmarkId::new(
                        $identity.benchmark_name(),
                        case,
                    ),
                    &input,
                    |b, input| {
                        b.iter(|| $function(input));
                    },
                );
            }
        }
    };
}

pub(crate) use prepared_benchmark;
