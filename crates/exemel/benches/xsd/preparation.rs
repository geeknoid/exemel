const PREPARATION_GROUP: &str = "xsd_preparation";
const ATTRIBUTE_WIDTH_GROUP: &str = "xsd_attribute_width";

consuming_benchmark!(
    PREPARATION_COMPILE,
    register_preparation_compile,
    PREPARATION_GROUP,
    "compile",
    [
        t10(preparation_support::source(10).clone_deep().unwrap()),
        t100(preparation_support::source(100).clone_deep().unwrap()),
        t1000(preparation_support::source(1000).clone_deep().unwrap()),
    ],
    fn prepare_compile(document: Document) -> Schema {
        black_box(preparation_support::compile(document))
    }
);

consuming_benchmark!(
    PREPARATION_CHECKED_COMPILE,
    register_preparation_checked_compile,
    PREPARATION_GROUP,
    "checked_compile",
    [
        t10(preparation_support::source(10).clone_deep().unwrap()),
        t100(preparation_support::source(100).clone_deep().unwrap()),
        t1000(preparation_support::source(1000).clone_deep().unwrap()),
    ],
    fn prepare_checked_compile(document: Document) -> SchemaForStreaming {
        black_box(
            SchemaForStreaming::compile(document)
                .unwrap()
                .into_result()
                .unwrap(),
        )
    }
);

macro_rules! first_validation {
    ($($case:ident($types:expr)),+ $(,)?) => {
        #[metabench::benchmark(PREPARATION_FIRST, PREPARATION_GROUP, "first")]
        $(#[bench::$case(Box::new(preparation_support::first($types)))])+
        fn prepare_first<Input: core::borrow::BorrowMut<preparation_support::FirstInput>>(
            mut owner: Input,
        ) -> Input {
            let input = owner.borrow_mut();
            input.schema.validate(black_box(input.document))
                .expect("assessment completed").into_result().unwrap();
            owner
        }

        fn register_preparation_first(
            group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
        ) {
            $(
                group.bench_function(
                    criterion::BenchmarkId::new(
                        PREPARATION_FIRST.benchmark_name(), stringify!($case),
                    ),
                    |b| {
                        b.iter_batched_ref(
                            || preparation_support::first($types),
                            |input| {
                                prepare_first(input);
                            },
                            criterion::BatchSize::PerIteration,
                        );
                    },
                );
            )+
        }
    };
}

first_validation!(t10(10), t100(100), t1000(1000));

prepared_benchmark!(
    PREPARATION_WARM,
    register_preparation_warm,
    PREPARATION_GROUP,
    "warm",
    [
        t10_d1(preparation_support::warm(10, 1)),
        t10_d10(preparation_support::warm(10, 10)),
        t10_d100(preparation_support::warm(10, 100)),
        t10_d1000(preparation_support::warm(10, 1000)),
        t100_d1(preparation_support::warm(100, 1)),
        t100_d10(preparation_support::warm(100, 10)),
        t100_d100(preparation_support::warm(100, 100)),
        t100_d1000(preparation_support::warm(100, 1000)),
        t1000_d1(preparation_support::warm(1000, 1)),
        t1000_d10(preparation_support::warm(1000, 10)),
        t1000_d100(preparation_support::warm(1000, 100)),
        t1000_d1000(preparation_support::warm(1000, 1000)),
    ],
    fn prepare_warm(input: &preparation_support::WarmInput) {
        for document in &input.documents {
            input
                .schema
                .validate(black_box(document))
                .expect("assessment completed")
                .into_result()
                .unwrap();
        }
    }
);

prepared_benchmark!(
    PREPARATION_STREAMING,
    register_preparation_streaming,
    PREPARATION_GROUP,
    "streaming_plans",
    [
        t10_d100(preparation_support::streaming(10, 100)),
        t100_d100(preparation_support::streaming(100, 100)),
        t1000_d100(preparation_support::streaming(1000, 100)),
    ],
    fn prepare_streaming(input: &preparation_support::StreamingInput) {
        for xml in &input.documents {
            input.schema.validate_str(black_box(xml))
                .expect("assessment completed").into_result().unwrap();
        }
    }
);

prepared_benchmark!(
    PREPARATION_PSVI,
    register_preparation_psvi,
    PREPARATION_GROUP,
    "psvi",
    [
        t10_d1(preparation_support::warm(10, 1)),
        t10_d10(preparation_support::warm(10, 10)),
        t10_d100(preparation_support::warm(10, 100)),
        t10_d1000(preparation_support::warm(10, 1000)),
        t100_d1(preparation_support::warm(100, 1)),
        t100_d10(preparation_support::warm(100, 10)),
        t100_d100(preparation_support::warm(100, 100)),
        t100_d1000(preparation_support::warm(100, 1000)),
        t1000_d1(preparation_support::warm(1000, 1)),
        t1000_d10(preparation_support::warm(1000, 10)),
        t1000_d100(preparation_support::warm(1000, 100)),
        t1000_d1000(preparation_support::warm(1000, 1000)),
    ],
    fn prepare_psvi(input: &preparation_support::WarmInput) {
        for document in &input.documents {
            black_box(
                input
                    .schema
                    .validate_psvi(black_box(document))
                    .expect("assessment completed")
                    .into_result()
                    .unwrap(),
            );
        }
    }
);

prepared_benchmark!(
    PREPARATION_GENERATE,
    register_preparation_generate,
    PREPARATION_GROUP,
    "generate",
    [prebuilt(
        Document::parse(StringEventReader::from_str(
            &schema()
        ))
        .unwrap()
    ),],
    fn prepare_generate(document: &Document) -> GeneratedCode {
        black_box(xsd::generate(black_box(document)).unwrap())
    }
);

prepared_benchmark!(
    PREPARATION_INFER,
    register_preparation_infer,
    PREPARATION_GROUP,
    "infer",
    [prebuilt(
        Document::parse(StringEventReader::from_str(
            "<r><v>7</v></r>"
        ))
        .unwrap()
    ),],
    fn prepare_infer(document: &Document) -> String {
        black_box(xsd::infer(black_box(document)).unwrap())
    }
);

fn register_preparation(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(PREPARATION_GROUP);
    register_preparation_compile(&mut group);
    register_preparation_checked_compile(&mut group);
    register_preparation_first(&mut group);
    register_preparation_warm(&mut group);
    register_preparation_streaming(&mut group);
    register_preparation_psvi(&mut group);
    register_preparation_generate(&mut group);
    register_preparation_infer(&mut group);
    register_preparation_infer_scale(&mut group);
    group.finish();
}

prepared_benchmark!(
    PREPARATION_INFER_SCALE,
    register_preparation_infer_scale,
    PREPARATION_GROUP,
    "infer_scale",
    gungraun_config = benchmarks::heap_config(),
    [
        records1000(inference_inputs::InferenceInputs::new(1000)),
        records10000(inference_inputs::InferenceInputs::new(10000)),
        records50000(inference_inputs::InferenceInputs::new(50000)),
    ],
    fn prepare_infer_scale(input: &inference_inputs::InferenceInputs) -> String {
        black_box(xsd::infer(black_box(&input.document)).unwrap())
    }
);

prepared_benchmark!(
    ATTRIBUTE_WIDTH_GENERAL,
    register_attribute_width_general,
    ATTRIBUTE_WIDTH_GROUP,
    "general",
    [
        a4_r1_all(preparation_support::general_attributes(4, 1, "all")),
        a4_r1_early(preparation_support::general_attributes(4, 1, "early")),
        a4_r1_late(preparation_support::general_attributes(4, 1, "late")),
        a4_r1_required_miss(preparation_support::general_attributes(
            4,
            1,
            "required_miss"
        )),
        a4_r1_foreign(preparation_support::general_attributes(4, 1, "foreign")),
        a4_r1_wildcard(preparation_support::general_attributes(4, 1, "wildcard")),
        a4_r1_prohibited(preparation_support::general_attributes(4, 1, "prohibited")),
        a4_r1_fixed(preparation_support::general_attributes(4, 1, "fixed")),
        a4_r1_default(preparation_support::general_attributes(4, 1, "default")),
        a4_r16_all(preparation_support::general_attributes(4, 16, "all")),
        a4_r16_early(preparation_support::general_attributes(4, 16, "early")),
        a4_r16_late(preparation_support::general_attributes(4, 16, "late")),
        a4_r16_required_miss(preparation_support::general_attributes(
            4,
            16,
            "required_miss"
        )),
        a4_r16_foreign(preparation_support::general_attributes(4, 16, "foreign")),
        a4_r16_wildcard(preparation_support::general_attributes(4, 16, "wildcard")),
        a4_r16_prohibited(preparation_support::general_attributes(4, 16, "prohibited")),
        a4_r16_fixed(preparation_support::general_attributes(4, 16, "fixed")),
        a4_r16_default(preparation_support::general_attributes(4, 16, "default")),
        a16_r1_all(preparation_support::general_attributes(16, 1, "all")),
        a16_r1_early(preparation_support::general_attributes(16, 1, "early")),
        a16_r1_late(preparation_support::general_attributes(16, 1, "late")),
        a16_r1_required_miss(preparation_support::general_attributes(
            16,
            1,
            "required_miss"
        )),
        a16_r1_foreign(preparation_support::general_attributes(16, 1, "foreign")),
        a16_r1_wildcard(preparation_support::general_attributes(16, 1, "wildcard")),
        a16_r1_prohibited(preparation_support::general_attributes(16, 1, "prohibited")),
        a16_r1_fixed(preparation_support::general_attributes(16, 1, "fixed")),
        a16_r1_default(preparation_support::general_attributes(16, 1, "default")),
        a16_r16_all(preparation_support::general_attributes(16, 16, "all")),
        a16_r16_early(preparation_support::general_attributes(16, 16, "early")),
        a16_r16_late(preparation_support::general_attributes(16, 16, "late")),
        a16_r16_required_miss(preparation_support::general_attributes(
            16,
            16,
            "required_miss"
        )),
        a16_r16_foreign(preparation_support::general_attributes(16, 16, "foreign")),
        a16_r16_wildcard(preparation_support::general_attributes(16, 16, "wildcard")),
        a16_r16_prohibited(preparation_support::general_attributes(
            16,
            16,
            "prohibited"
        )),
        a16_r16_fixed(preparation_support::general_attributes(16, 16, "fixed")),
        a16_r16_default(preparation_support::general_attributes(16, 16, "default")),
        a64_r1_all(preparation_support::general_attributes(64, 1, "all")),
        a64_r1_early(preparation_support::general_attributes(64, 1, "early")),
        a64_r1_late(preparation_support::general_attributes(64, 1, "late")),
        a64_r1_required_miss(preparation_support::general_attributes(
            64,
            1,
            "required_miss"
        )),
        a64_r1_foreign(preparation_support::general_attributes(64, 1, "foreign")),
        a64_r1_wildcard(preparation_support::general_attributes(64, 1, "wildcard")),
        a64_r1_prohibited(preparation_support::general_attributes(64, 1, "prohibited")),
        a64_r1_fixed(preparation_support::general_attributes(64, 1, "fixed")),
        a64_r1_default(preparation_support::general_attributes(64, 1, "default")),
        a64_r16_all(preparation_support::general_attributes(64, 16, "all")),
        a64_r16_early(preparation_support::general_attributes(64, 16, "early")),
        a64_r16_late(preparation_support::general_attributes(64, 16, "late")),
        a64_r16_required_miss(preparation_support::general_attributes(
            64,
            16,
            "required_miss"
        )),
        a64_r16_foreign(preparation_support::general_attributes(64, 16, "foreign")),
        a64_r16_wildcard(preparation_support::general_attributes(64, 16, "wildcard")),
        a64_r16_prohibited(preparation_support::general_attributes(
            64,
            16,
            "prohibited"
        )),
        a64_r16_fixed(preparation_support::general_attributes(64, 16, "fixed")),
        a64_r16_default(preparation_support::general_attributes(64, 16, "default")),
        a128_r1_all(preparation_support::general_attributes(128, 1, "all")),
        a128_r1_early(preparation_support::general_attributes(128, 1, "early")),
        a128_r1_late(preparation_support::general_attributes(128, 1, "late")),
        a128_r1_required_miss(preparation_support::general_attributes(
            128,
            1,
            "required_miss"
        )),
        a128_r1_foreign(preparation_support::general_attributes(128, 1, "foreign")),
        a128_r1_wildcard(preparation_support::general_attributes(128, 1, "wildcard")),
        a128_r1_prohibited(preparation_support::general_attributes(
            128,
            1,
            "prohibited"
        )),
        a128_r1_fixed(preparation_support::general_attributes(128, 1, "fixed")),
        a128_r1_default(preparation_support::general_attributes(128, 1, "default")),
        a128_r16_all(preparation_support::general_attributes(128, 16, "all")),
        a128_r16_early(preparation_support::general_attributes(128, 16, "early")),
        a128_r16_late(preparation_support::general_attributes(128, 16, "late")),
        a128_r16_required_miss(preparation_support::general_attributes(
            128,
            16,
            "required_miss"
        )),
        a128_r16_foreign(preparation_support::general_attributes(128, 16, "foreign")),
        a128_r16_wildcard(preparation_support::general_attributes(128, 16, "wildcard")),
        a128_r16_prohibited(preparation_support::general_attributes(
            128,
            16,
            "prohibited"
        )),
        a128_r16_fixed(preparation_support::general_attributes(128, 16, "fixed")),
        a128_r16_default(preparation_support::general_attributes(128, 16, "default")),
        a129_r1_all(preparation_support::general_attributes(129, 1, "all")),
        a129_r1_early(preparation_support::general_attributes(129, 1, "early")),
        a129_r1_late(preparation_support::general_attributes(129, 1, "late")),
        a129_r1_required_miss(preparation_support::general_attributes(
            129,
            1,
            "required_miss"
        )),
        a129_r1_foreign(preparation_support::general_attributes(129, 1, "foreign")),
        a129_r1_wildcard(preparation_support::general_attributes(129, 1, "wildcard")),
        a129_r1_prohibited(preparation_support::general_attributes(
            129,
            1,
            "prohibited"
        )),
        a129_r1_fixed(preparation_support::general_attributes(129, 1, "fixed")),
        a129_r1_default(preparation_support::general_attributes(129, 1, "default")),
        a129_r16_all(preparation_support::general_attributes(129, 16, "all")),
        a129_r16_early(preparation_support::general_attributes(129, 16, "early")),
        a129_r16_late(preparation_support::general_attributes(129, 16, "late")),
        a129_r16_required_miss(preparation_support::general_attributes(
            129,
            16,
            "required_miss"
        )),
        a129_r16_foreign(preparation_support::general_attributes(129, 16, "foreign")),
        a129_r16_wildcard(preparation_support::general_attributes(129, 16, "wildcard")),
        a129_r16_prohibited(preparation_support::general_attributes(
            129,
            16,
            "prohibited"
        )),
        a129_r16_fixed(preparation_support::general_attributes(129, 16, "fixed")),
        a129_r16_default(preparation_support::general_attributes(129, 16, "default")),
        a512_r1_all(preparation_support::general_attributes(512, 1, "all")),
        a512_r1_early(preparation_support::general_attributes(512, 1, "early")),
        a512_r1_late(preparation_support::general_attributes(512, 1, "late")),
        a512_r1_required_miss(preparation_support::general_attributes(
            512,
            1,
            "required_miss"
        )),
        a512_r1_foreign(preparation_support::general_attributes(512, 1, "foreign")),
        a512_r1_wildcard(preparation_support::general_attributes(512, 1, "wildcard")),
        a512_r1_prohibited(preparation_support::general_attributes(
            512,
            1,
            "prohibited"
        )),
        a512_r1_fixed(preparation_support::general_attributes(512, 1, "fixed")),
        a512_r1_default(preparation_support::general_attributes(512, 1, "default")),
        a512_r16_all(preparation_support::general_attributes(512, 16, "all")),
        a512_r16_early(preparation_support::general_attributes(512, 16, "early")),
        a512_r16_late(preparation_support::general_attributes(512, 16, "late")),
        a512_r16_required_miss(preparation_support::general_attributes(
            512,
            16,
            "required_miss"
        )),
        a512_r16_foreign(preparation_support::general_attributes(512, 16, "foreign")),
        a512_r16_wildcard(preparation_support::general_attributes(512, 16, "wildcard")),
        a512_r16_prohibited(preparation_support::general_attributes(
            512,
            16,
            "prohibited"
        )),
        a512_r16_fixed(preparation_support::general_attributes(512, 16, "fixed")),
        a512_r16_default(preparation_support::general_attributes(512, 16, "default")),
        // Widths on each side of the attribute summary (8) and index (32) thresholds.
        a7_r1_all(preparation_support::general_attributes(7, 1, "all")),
        a7_r1_early(preparation_support::general_attributes(7, 1, "early")),
        a7_r1_late(preparation_support::general_attributes(7, 1, "late")),
        a7_r1_required_miss(preparation_support::general_attributes(
            7,
            1,
            "required_miss"
        )),
        a7_r16_all(preparation_support::general_attributes(7, 16, "all")),
        a7_r16_early(preparation_support::general_attributes(7, 16, "early")),
        a7_r16_late(preparation_support::general_attributes(7, 16, "late")),
        a7_r16_required_miss(preparation_support::general_attributes(
            7,
            16,
            "required_miss"
        )),
        a8_r1_all(preparation_support::general_attributes(8, 1, "all")),
        a8_r1_early(preparation_support::general_attributes(8, 1, "early")),
        a8_r1_late(preparation_support::general_attributes(8, 1, "late")),
        a8_r1_required_miss(preparation_support::general_attributes(
            8,
            1,
            "required_miss"
        )),
        a8_r16_all(preparation_support::general_attributes(8, 16, "all")),
        a8_r16_early(preparation_support::general_attributes(8, 16, "early")),
        a8_r16_late(preparation_support::general_attributes(8, 16, "late")),
        a8_r16_required_miss(preparation_support::general_attributes(
            8,
            16,
            "required_miss"
        )),
        a9_r1_all(preparation_support::general_attributes(9, 1, "all")),
        a9_r1_early(preparation_support::general_attributes(9, 1, "early")),
        a9_r1_late(preparation_support::general_attributes(9, 1, "late")),
        a9_r1_required_miss(preparation_support::general_attributes(
            9,
            1,
            "required_miss"
        )),
        a9_r16_all(preparation_support::general_attributes(9, 16, "all")),
        a9_r16_early(preparation_support::general_attributes(9, 16, "early")),
        a9_r16_late(preparation_support::general_attributes(9, 16, "late")),
        a9_r16_required_miss(preparation_support::general_attributes(
            9,
            16,
            "required_miss"
        )),
        a31_r1_all(preparation_support::general_attributes(31, 1, "all")),
        a31_r1_early(preparation_support::general_attributes(31, 1, "early")),
        a31_r1_late(preparation_support::general_attributes(31, 1, "late")),
        a31_r1_required_miss(preparation_support::general_attributes(
            31,
            1,
            "required_miss"
        )),
        a31_r16_all(preparation_support::general_attributes(31, 16, "all")),
        a31_r16_early(preparation_support::general_attributes(31, 16, "early")),
        a31_r16_late(preparation_support::general_attributes(31, 16, "late")),
        a31_r16_required_miss(preparation_support::general_attributes(
            31,
            16,
            "required_miss"
        )),
        a32_r1_all(preparation_support::general_attributes(32, 1, "all")),
        a32_r1_early(preparation_support::general_attributes(32, 1, "early")),
        a32_r1_late(preparation_support::general_attributes(32, 1, "late")),
        a32_r1_required_miss(preparation_support::general_attributes(
            32,
            1,
            "required_miss"
        )),
        a32_r16_all(preparation_support::general_attributes(32, 16, "all")),
        a32_r16_early(preparation_support::general_attributes(32, 16, "early")),
        a32_r16_late(preparation_support::general_attributes(32, 16, "late")),
        a32_r16_required_miss(preparation_support::general_attributes(
            32,
            16,
            "required_miss"
        )),
        a33_r1_all(preparation_support::general_attributes(33, 1, "all")),
        a33_r1_early(preparation_support::general_attributes(33, 1, "early")),
        a33_r1_late(preparation_support::general_attributes(33, 1, "late")),
        a33_r1_required_miss(preparation_support::general_attributes(
            33,
            1,
            "required_miss"
        )),
        a33_r16_all(preparation_support::general_attributes(33, 16, "all")),
        a33_r16_early(preparation_support::general_attributes(33, 16, "early")),
        a33_r16_late(preparation_support::general_attributes(33, 16, "late")),
        a33_r16_required_miss(preparation_support::general_attributes(
            33,
            16,
            "required_miss"
        )),
    ],
    fn attribute_width_general(input: &(Schema, Document)) -> bool {
        black_box(
            input
                .0
                .validate(black_box(&input.1))
                .expect("assessment completed")
                .into_result()
                .is_ok(),
        )
    }
);

prepared_benchmark!(
    ATTRIBUTE_WIDTH_EVENTS,
    register_attribute_width_events,
    ATTRIBUTE_WIDTH_GROUP,
    "events",
    [
        a4_r1_all(preparation_support::checked_attributes(4, 1, "all")),
        a4_r1_early(preparation_support::checked_attributes(4, 1, "early")),
        a4_r1_late(preparation_support::checked_attributes(4, 1, "late")),
        a4_r1_required_miss(preparation_support::checked_attributes(
            4,
            1,
            "required_miss"
        )),
        a4_r1_foreign(preparation_support::checked_attributes(4, 1, "foreign")),
        a4_r16_all(preparation_support::checked_attributes(4, 16, "all")),
        a4_r16_early(preparation_support::checked_attributes(4, 16, "early")),
        a4_r16_late(preparation_support::checked_attributes(4, 16, "late")),
        a4_r16_required_miss(preparation_support::checked_attributes(
            4,
            16,
            "required_miss"
        )),
        a4_r16_foreign(preparation_support::checked_attributes(4, 16, "foreign")),
        a16_r1_all(preparation_support::checked_attributes(16, 1, "all")),
        a16_r1_early(preparation_support::checked_attributes(16, 1, "early")),
        a16_r1_late(preparation_support::checked_attributes(16, 1, "late")),
        a16_r1_required_miss(preparation_support::checked_attributes(
            16,
            1,
            "required_miss"
        )),
        a16_r1_foreign(preparation_support::checked_attributes(16, 1, "foreign")),
        a16_r16_all(preparation_support::checked_attributes(16, 16, "all")),
        a16_r16_early(preparation_support::checked_attributes(16, 16, "early")),
        a16_r16_late(preparation_support::checked_attributes(16, 16, "late")),
        a16_r16_required_miss(preparation_support::checked_attributes(
            16,
            16,
            "required_miss"
        )),
        a16_r16_foreign(preparation_support::checked_attributes(16, 16, "foreign")),
        a64_r1_all(preparation_support::checked_attributes(64, 1, "all")),
        a64_r1_early(preparation_support::checked_attributes(64, 1, "early")),
        a64_r1_late(preparation_support::checked_attributes(64, 1, "late")),
        a64_r1_required_miss(preparation_support::checked_attributes(
            64,
            1,
            "required_miss"
        )),
        a64_r1_foreign(preparation_support::checked_attributes(64, 1, "foreign")),
        a64_r16_all(preparation_support::checked_attributes(64, 16, "all")),
        a64_r16_early(preparation_support::checked_attributes(64, 16, "early")),
        a64_r16_late(preparation_support::checked_attributes(64, 16, "late")),
        a64_r16_required_miss(preparation_support::checked_attributes(
            64,
            16,
            "required_miss"
        )),
        a64_r16_foreign(preparation_support::checked_attributes(64, 16, "foreign")),
        a128_r1_all(preparation_support::checked_attributes(128, 1, "all")),
        a128_r1_early(preparation_support::checked_attributes(128, 1, "early")),
        a128_r1_late(preparation_support::checked_attributes(128, 1, "late")),
        a128_r1_required_miss(preparation_support::checked_attributes(
            128,
            1,
            "required_miss"
        )),
        a128_r1_foreign(preparation_support::checked_attributes(128, 1, "foreign")),
        a128_r16_all(preparation_support::checked_attributes(128, 16, "all")),
        a128_r16_early(preparation_support::checked_attributes(128, 16, "early")),
        a128_r16_late(preparation_support::checked_attributes(128, 16, "late")),
        a128_r16_required_miss(preparation_support::checked_attributes(
            128,
            16,
            "required_miss"
        )),
        a128_r16_foreign(preparation_support::checked_attributes(128, 16, "foreign")),
        a129_r1_all(preparation_support::checked_attributes(129, 1, "all")),
        a129_r1_early(preparation_support::checked_attributes(129, 1, "early")),
        a129_r1_late(preparation_support::checked_attributes(129, 1, "late")),
        a129_r1_required_miss(preparation_support::checked_attributes(
            129,
            1,
            "required_miss"
        )),
        a129_r1_foreign(preparation_support::checked_attributes(129, 1, "foreign")),
        a129_r16_all(preparation_support::checked_attributes(129, 16, "all")),
        a129_r16_early(preparation_support::checked_attributes(129, 16, "early")),
        a129_r16_late(preparation_support::checked_attributes(129, 16, "late")),
        a129_r16_required_miss(preparation_support::checked_attributes(
            129,
            16,
            "required_miss"
        )),
        a129_r16_foreign(preparation_support::checked_attributes(129, 16, "foreign")),
        a512_r1_all(preparation_support::checked_attributes(512, 1, "all")),
        a512_r1_early(preparation_support::checked_attributes(512, 1, "early")),
        a512_r1_late(preparation_support::checked_attributes(512, 1, "late")),
        a512_r1_required_miss(preparation_support::checked_attributes(
            512,
            1,
            "required_miss"
        )),
        a512_r1_foreign(preparation_support::checked_attributes(512, 1, "foreign")),
        a512_r16_all(preparation_support::checked_attributes(512, 16, "all")),
        a512_r16_early(preparation_support::checked_attributes(512, 16, "early")),
        a512_r16_late(preparation_support::checked_attributes(512, 16, "late")),
        a512_r16_required_miss(preparation_support::checked_attributes(
            512,
            16,
            "required_miss"
        )),
        a512_r16_foreign(preparation_support::checked_attributes(512, 16, "foreign")),
        // Widths on each side of the attribute summary (8) and index (32) thresholds.
        a7_r1_required_miss(preparation_support::checked_attributes(
            7,
            1,
            "required_miss"
        )),
        a7_r16_required_miss(preparation_support::checked_attributes(
            7,
            16,
            "required_miss"
        )),
        a8_r1_required_miss(preparation_support::checked_attributes(
            8,
            1,
            "required_miss"
        )),
        a8_r16_required_miss(preparation_support::checked_attributes(
            8,
            16,
            "required_miss"
        )),
        a9_r1_required_miss(preparation_support::checked_attributes(
            9,
            1,
            "required_miss"
        )),
        a9_r16_required_miss(preparation_support::checked_attributes(
            9,
            16,
            "required_miss"
        )),
        a31_r1_required_miss(preparation_support::checked_attributes(
            31,
            1,
            "required_miss"
        )),
        a31_r16_required_miss(preparation_support::checked_attributes(
            31,
            16,
            "required_miss"
        )),
        a32_r1_required_miss(preparation_support::checked_attributes(
            32,
            1,
            "required_miss"
        )),
        a32_r16_required_miss(preparation_support::checked_attributes(
            32,
            16,
            "required_miss"
        )),
        a33_r1_required_miss(preparation_support::checked_attributes(
            33,
            1,
            "required_miss"
        )),
        a33_r16_required_miss(preparation_support::checked_attributes(
            33,
            16,
            "required_miss"
        )),
    ],
    fn attribute_width_events(input: &preparation_support::CheckedAttributeInput) -> bool {
        black_box(preparation_support::events_valid(input))
    }
);

prepared_benchmark!(
    ATTRIBUTE_WIDTH_BYTES,
    register_attribute_width_bytes,
    ATTRIBUTE_WIDTH_GROUP,
    "bytes",
    [
        a4_r1_all(preparation_support::checked_attributes(4, 1, "all")),
        a4_r1_early(preparation_support::checked_attributes(4, 1, "early")),
        a4_r1_late(preparation_support::checked_attributes(4, 1, "late")),
        a4_r1_required_miss(preparation_support::checked_attributes(
            4,
            1,
            "required_miss"
        )),
        a4_r1_foreign(preparation_support::checked_attributes(4, 1, "foreign")),
        a4_r16_all(preparation_support::checked_attributes(4, 16, "all")),
        a4_r16_early(preparation_support::checked_attributes(4, 16, "early")),
        a4_r16_late(preparation_support::checked_attributes(4, 16, "late")),
        a4_r16_required_miss(preparation_support::checked_attributes(
            4,
            16,
            "required_miss"
        )),
        a4_r16_foreign(preparation_support::checked_attributes(4, 16, "foreign")),
        a16_r1_all(preparation_support::checked_attributes(16, 1, "all")),
        a16_r1_early(preparation_support::checked_attributes(16, 1, "early")),
        a16_r1_late(preparation_support::checked_attributes(16, 1, "late")),
        a16_r1_required_miss(preparation_support::checked_attributes(
            16,
            1,
            "required_miss"
        )),
        a16_r1_foreign(preparation_support::checked_attributes(16, 1, "foreign")),
        a16_r16_all(preparation_support::checked_attributes(16, 16, "all")),
        a16_r16_early(preparation_support::checked_attributes(16, 16, "early")),
        a16_r16_late(preparation_support::checked_attributes(16, 16, "late")),
        a16_r16_required_miss(preparation_support::checked_attributes(
            16,
            16,
            "required_miss"
        )),
        a16_r16_foreign(preparation_support::checked_attributes(16, 16, "foreign")),
        a64_r1_all(preparation_support::checked_attributes(64, 1, "all")),
        a64_r1_early(preparation_support::checked_attributes(64, 1, "early")),
        a64_r1_late(preparation_support::checked_attributes(64, 1, "late")),
        a64_r1_required_miss(preparation_support::checked_attributes(
            64,
            1,
            "required_miss"
        )),
        a64_r1_foreign(preparation_support::checked_attributes(64, 1, "foreign")),
        a64_r16_all(preparation_support::checked_attributes(64, 16, "all")),
        a64_r16_early(preparation_support::checked_attributes(64, 16, "early")),
        a64_r16_late(preparation_support::checked_attributes(64, 16, "late")),
        a64_r16_required_miss(preparation_support::checked_attributes(
            64,
            16,
            "required_miss"
        )),
        a64_r16_foreign(preparation_support::checked_attributes(64, 16, "foreign")),
        a128_r1_all(preparation_support::checked_attributes(128, 1, "all")),
        a128_r1_early(preparation_support::checked_attributes(128, 1, "early")),
        a128_r1_late(preparation_support::checked_attributes(128, 1, "late")),
        a128_r1_required_miss(preparation_support::checked_attributes(
            128,
            1,
            "required_miss"
        )),
        a128_r1_foreign(preparation_support::checked_attributes(128, 1, "foreign")),
        a128_r16_all(preparation_support::checked_attributes(128, 16, "all")),
        a128_r16_early(preparation_support::checked_attributes(128, 16, "early")),
        a128_r16_late(preparation_support::checked_attributes(128, 16, "late")),
        a128_r16_required_miss(preparation_support::checked_attributes(
            128,
            16,
            "required_miss"
        )),
        a128_r16_foreign(preparation_support::checked_attributes(128, 16, "foreign")),
        a129_r1_all(preparation_support::checked_attributes(129, 1, "all")),
        a129_r1_early(preparation_support::checked_attributes(129, 1, "early")),
        a129_r1_late(preparation_support::checked_attributes(129, 1, "late")),
        a129_r1_required_miss(preparation_support::checked_attributes(
            129,
            1,
            "required_miss"
        )),
        a129_r1_foreign(preparation_support::checked_attributes(129, 1, "foreign")),
        a129_r16_all(preparation_support::checked_attributes(129, 16, "all")),
        a129_r16_early(preparation_support::checked_attributes(129, 16, "early")),
        a129_r16_late(preparation_support::checked_attributes(129, 16, "late")),
        a129_r16_required_miss(preparation_support::checked_attributes(
            129,
            16,
            "required_miss"
        )),
        a129_r16_foreign(preparation_support::checked_attributes(129, 16, "foreign")),
        a512_r1_all(preparation_support::checked_attributes(512, 1, "all")),
        a512_r1_early(preparation_support::checked_attributes(512, 1, "early")),
        a512_r1_late(preparation_support::checked_attributes(512, 1, "late")),
        a512_r1_required_miss(preparation_support::checked_attributes(
            512,
            1,
            "required_miss"
        )),
        a512_r1_foreign(preparation_support::checked_attributes(512, 1, "foreign")),
        a512_r16_all(preparation_support::checked_attributes(512, 16, "all")),
        a512_r16_early(preparation_support::checked_attributes(512, 16, "early")),
        a512_r16_late(preparation_support::checked_attributes(512, 16, "late")),
        a512_r16_required_miss(preparation_support::checked_attributes(
            512,
            16,
            "required_miss"
        )),
        a512_r16_foreign(preparation_support::checked_attributes(512, 16, "foreign")),
        // Widths on each side of the attribute summary (8) and index (32) thresholds.
        a7_r1_required_miss(preparation_support::checked_attributes(
            7,
            1,
            "required_miss"
        )),
        a7_r16_required_miss(preparation_support::checked_attributes(
            7,
            16,
            "required_miss"
        )),
        a8_r1_required_miss(preparation_support::checked_attributes(
            8,
            1,
            "required_miss"
        )),
        a8_r16_required_miss(preparation_support::checked_attributes(
            8,
            16,
            "required_miss"
        )),
        a9_r1_required_miss(preparation_support::checked_attributes(
            9,
            1,
            "required_miss"
        )),
        a9_r16_required_miss(preparation_support::checked_attributes(
            9,
            16,
            "required_miss"
        )),
        a31_r1_required_miss(preparation_support::checked_attributes(
            31,
            1,
            "required_miss"
        )),
        a31_r16_required_miss(preparation_support::checked_attributes(
            31,
            16,
            "required_miss"
        )),
        a32_r1_required_miss(preparation_support::checked_attributes(
            32,
            1,
            "required_miss"
        )),
        a32_r16_required_miss(preparation_support::checked_attributes(
            32,
            16,
            "required_miss"
        )),
        a33_r1_required_miss(preparation_support::checked_attributes(
            33,
            1,
            "required_miss"
        )),
        a33_r16_required_miss(preparation_support::checked_attributes(
            33,
            16,
            "required_miss"
        )),
    ],
    fn attribute_width_bytes(input: &preparation_support::CheckedAttributeInput) -> bool {
        black_box(preparation_support::bytes_valid(input))
    }
);

fn register_attribute_width(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(ATTRIBUTE_WIDTH_GROUP);
    register_attribute_width_general(&mut group);
    register_attribute_width_events(&mut group);
    register_attribute_width_bytes(&mut group);
    group.finish();
}
