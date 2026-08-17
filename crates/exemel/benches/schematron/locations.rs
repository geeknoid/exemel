const LOCATION_GROUP: &str = "schematron_location";
const LOCATION_CONTROL_GROUP: &str = "schematron_location_control";

prepared_benchmark!(
    LOCATION_DOM,
    register_location_dom,
    LOCATION_GROUP,
    "dom",
    filter = location_fixture::enabled,
    [
        w128_a1_zero_mixedfalse(location_fixture::fixture(128, 1, "zero", false)),
        w128_a1_zero_mixedtrue(location_fixture::fixture(128, 1, "zero", true)),
        w128_a1_sparse_mixedfalse(location_fixture::fixture(128, 1, "sparse", false)),
        w128_a1_sparse_mixedtrue(location_fixture::fixture(128, 1, "sparse", true)),
        w128_a1_all_mixedfalse(location_fixture::fixture(128, 1, "all", false)),
        w128_a1_all_mixedtrue(location_fixture::fixture(128, 1, "all", true)),
        w128_a8_zero_mixedfalse(location_fixture::fixture(128, 8, "zero", false)),
        w128_a8_zero_mixedtrue(location_fixture::fixture(128, 8, "zero", true)),
        w128_a8_sparse_mixedfalse(location_fixture::fixture(128, 8, "sparse", false)),
        w128_a8_sparse_mixedtrue(location_fixture::fixture(128, 8, "sparse", true)),
        w128_a8_all_mixedfalse(location_fixture::fixture(128, 8, "all", false)),
        w128_a8_all_mixedtrue(location_fixture::fixture(128, 8, "all", true)),
        w2048_a1_zero_mixedfalse(location_fixture::fixture(2048, 1, "zero", false)),
        w2048_a1_zero_mixedtrue(location_fixture::fixture(2048, 1, "zero", true)),
        w2048_a1_sparse_mixedfalse(location_fixture::fixture(2048, 1, "sparse", false)),
        w2048_a1_sparse_mixedtrue(location_fixture::fixture(2048, 1, "sparse", true)),
        w2048_a1_all_mixedfalse(location_fixture::fixture(2048, 1, "all", false)),
        w2048_a1_all_mixedtrue(location_fixture::fixture(2048, 1, "all", true)),
        w2048_a8_zero_mixedfalse(location_fixture::fixture(2048, 8, "zero", false)),
        w2048_a8_zero_mixedtrue(location_fixture::fixture(2048, 8, "zero", true)),
        w2048_a8_sparse_mixedfalse(location_fixture::fixture(2048, 8, "sparse", false)),
        w2048_a8_sparse_mixedtrue(location_fixture::fixture(2048, 8, "sparse", true)),
        w2048_a8_all_mixedfalse(location_fixture::fixture(2048, 8, "all", false)),
        w2048_a8_all_mixedtrue(location_fixture::fixture(2048, 8, "all", true)),
        w16384_a1_zero_mixedfalse(location_fixture::fixture(16384, 1, "zero", false)),
        w16384_a1_zero_mixedtrue(location_fixture::fixture(16384, 1, "zero", true)),
        w16384_a1_sparse_mixedfalse(location_fixture::fixture(16384, 1, "sparse", false)),
        w16384_a1_sparse_mixedtrue(location_fixture::fixture(16384, 1, "sparse", true)),
        w16384_a1_all_mixedfalse(location_fixture::fixture(16384, 1, "all", false)),
        w16384_a1_all_mixedtrue(location_fixture::fixture(16384, 1, "all", true)),
        w16384_a8_zero_mixedfalse(location_fixture::fixture(16384, 8, "zero", false)),
        w16384_a8_zero_mixedtrue(location_fixture::fixture(16384, 8, "zero", true)),
        w16384_a8_sparse_mixedfalse(location_fixture::fixture(16384, 8, "sparse", false)),
        w16384_a8_sparse_mixedtrue(location_fixture::fixture(16384, 8, "sparse", true)),
        w16384_a8_all_mixedfalse(location_fixture::fixture(16384, 8, "all", false)),
        w16384_a8_all_mixedtrue(location_fixture::fixture(16384, 8, "all", true)),
    ],
    fn location_dom(input: &location_fixture::Fixture) -> usize {
        black_box(location_fixture::validate(
            &input.schema,
            black_box(&input.document),
        ))
    }
);

prepared_benchmark!(
    LOCATION_CHECKED,
    register_location_checked,
    LOCATION_GROUP,
    "checked",
    filter = location_fixture::enabled,
    [
        w128_a1_zero_mixedfalse(location_fixture::fixture(128, 1, "zero", false)),
        w128_a1_zero_mixedtrue(location_fixture::fixture(128, 1, "zero", true)),
        w128_a1_sparse_mixedfalse(location_fixture::fixture(128, 1, "sparse", false)),
        w128_a1_sparse_mixedtrue(location_fixture::fixture(128, 1, "sparse", true)),
        w128_a1_all_mixedfalse(location_fixture::fixture(128, 1, "all", false)),
        w128_a1_all_mixedtrue(location_fixture::fixture(128, 1, "all", true)),
        w128_a8_zero_mixedfalse(location_fixture::fixture(128, 8, "zero", false)),
        w128_a8_zero_mixedtrue(location_fixture::fixture(128, 8, "zero", true)),
        w128_a8_sparse_mixedfalse(location_fixture::fixture(128, 8, "sparse", false)),
        w128_a8_sparse_mixedtrue(location_fixture::fixture(128, 8, "sparse", true)),
        w128_a8_all_mixedfalse(location_fixture::fixture(128, 8, "all", false)),
        w128_a8_all_mixedtrue(location_fixture::fixture(128, 8, "all", true)),
        w2048_a1_zero_mixedfalse(location_fixture::fixture(2048, 1, "zero", false)),
        w2048_a1_zero_mixedtrue(location_fixture::fixture(2048, 1, "zero", true)),
        w2048_a1_sparse_mixedfalse(location_fixture::fixture(2048, 1, "sparse", false)),
        w2048_a1_sparse_mixedtrue(location_fixture::fixture(2048, 1, "sparse", true)),
        w2048_a1_all_mixedfalse(location_fixture::fixture(2048, 1, "all", false)),
        w2048_a1_all_mixedtrue(location_fixture::fixture(2048, 1, "all", true)),
        w2048_a8_zero_mixedfalse(location_fixture::fixture(2048, 8, "zero", false)),
        w2048_a8_zero_mixedtrue(location_fixture::fixture(2048, 8, "zero", true)),
        w2048_a8_sparse_mixedfalse(location_fixture::fixture(2048, 8, "sparse", false)),
        w2048_a8_sparse_mixedtrue(location_fixture::fixture(2048, 8, "sparse", true)),
        w2048_a8_all_mixedfalse(location_fixture::fixture(2048, 8, "all", false)),
        w2048_a8_all_mixedtrue(location_fixture::fixture(2048, 8, "all", true)),
        w16384_a1_zero_mixedfalse(location_fixture::fixture(16384, 1, "zero", false)),
        w16384_a1_zero_mixedtrue(location_fixture::fixture(16384, 1, "zero", true)),
        w16384_a1_sparse_mixedfalse(location_fixture::fixture(16384, 1, "sparse", false)),
        w16384_a1_sparse_mixedtrue(location_fixture::fixture(16384, 1, "sparse", true)),
        w16384_a1_all_mixedfalse(location_fixture::fixture(16384, 1, "all", false)),
        w16384_a1_all_mixedtrue(location_fixture::fixture(16384, 1, "all", true)),
        w16384_a8_zero_mixedfalse(location_fixture::fixture(16384, 8, "zero", false)),
        w16384_a8_zero_mixedtrue(location_fixture::fixture(16384, 8, "zero", true)),
        w16384_a8_sparse_mixedfalse(location_fixture::fixture(16384, 8, "sparse", false)),
        w16384_a8_sparse_mixedtrue(location_fixture::fixture(16384, 8, "sparse", true)),
        w16384_a8_all_mixedfalse(location_fixture::fixture(16384, 8, "all", false)),
        w16384_a8_all_mixedtrue(location_fixture::fixture(16384, 8, "all", true)),
    ],
    fn location_checked(input: &location_fixture::Fixture) -> usize {
        black_box(location_fixture::validate_checked(
            &input.checked,
            black_box(&input.xml),
        ))
    }
);

prepared_benchmark!(
    LOCATION_READ_ONLY,
    register_location_read_only,
    LOCATION_GROUP,
    "read_only",
    filter = location_fixture::enabled,
    [
        w128_a1_zero_mixedfalse(location_fixture::fixture(128, 1, "zero", false)),
        w128_a1_zero_mixedtrue(location_fixture::fixture(128, 1, "zero", true)),
        w128_a1_sparse_mixedfalse(location_fixture::fixture(128, 1, "sparse", false)),
        w128_a1_sparse_mixedtrue(location_fixture::fixture(128, 1, "sparse", true)),
        w128_a1_all_mixedfalse(location_fixture::fixture(128, 1, "all", false)),
        w128_a1_all_mixedtrue(location_fixture::fixture(128, 1, "all", true)),
        w128_a8_zero_mixedfalse(location_fixture::fixture(128, 8, "zero", false)),
        w128_a8_zero_mixedtrue(location_fixture::fixture(128, 8, "zero", true)),
        w128_a8_sparse_mixedfalse(location_fixture::fixture(128, 8, "sparse", false)),
        w128_a8_sparse_mixedtrue(location_fixture::fixture(128, 8, "sparse", true)),
        w128_a8_all_mixedfalse(location_fixture::fixture(128, 8, "all", false)),
        w128_a8_all_mixedtrue(location_fixture::fixture(128, 8, "all", true)),
        w2048_a1_zero_mixedfalse(location_fixture::fixture(2048, 1, "zero", false)),
        w2048_a1_zero_mixedtrue(location_fixture::fixture(2048, 1, "zero", true)),
        w2048_a1_sparse_mixedfalse(location_fixture::fixture(2048, 1, "sparse", false)),
        w2048_a1_sparse_mixedtrue(location_fixture::fixture(2048, 1, "sparse", true)),
        w2048_a1_all_mixedfalse(location_fixture::fixture(2048, 1, "all", false)),
        w2048_a1_all_mixedtrue(location_fixture::fixture(2048, 1, "all", true)),
        w2048_a8_zero_mixedfalse(location_fixture::fixture(2048, 8, "zero", false)),
        w2048_a8_zero_mixedtrue(location_fixture::fixture(2048, 8, "zero", true)),
        w2048_a8_sparse_mixedfalse(location_fixture::fixture(2048, 8, "sparse", false)),
        w2048_a8_sparse_mixedtrue(location_fixture::fixture(2048, 8, "sparse", true)),
        w2048_a8_all_mixedfalse(location_fixture::fixture(2048, 8, "all", false)),
        w2048_a8_all_mixedtrue(location_fixture::fixture(2048, 8, "all", true)),
        w16384_a1_zero_mixedfalse(location_fixture::fixture(16384, 1, "zero", false)),
        w16384_a1_zero_mixedtrue(location_fixture::fixture(16384, 1, "zero", true)),
        w16384_a1_sparse_mixedfalse(location_fixture::fixture(16384, 1, "sparse", false)),
        w16384_a1_sparse_mixedtrue(location_fixture::fixture(16384, 1, "sparse", true)),
        w16384_a1_all_mixedfalse(location_fixture::fixture(16384, 1, "all", false)),
        w16384_a1_all_mixedtrue(location_fixture::fixture(16384, 1, "all", true)),
        w16384_a8_zero_mixedfalse(location_fixture::fixture(16384, 8, "zero", false)),
        w16384_a8_zero_mixedtrue(location_fixture::fixture(16384, 8, "zero", true)),
        w16384_a8_sparse_mixedfalse(location_fixture::fixture(16384, 8, "sparse", false)),
        w16384_a8_sparse_mixedtrue(location_fixture::fixture(16384, 8, "sparse", true)),
        w16384_a8_all_mixedfalse(location_fixture::fixture(16384, 8, "all", false)),
        w16384_a8_all_mixedtrue(location_fixture::fixture(16384, 8, "all", true)),
    ],
    fn location_read_only(input: &location_fixture::Fixture) -> usize {
        black_box(location_fixture::validate(
            &input.schema,
            black_box(&input.read_only),
        ))
    }
);

prepared_benchmark!(
    LOCATION_TEXT,
    register_location_text,
    LOCATION_CONTROL_GROUP,
    "text_cdata",
    [
        d16_a1(location_fixture::text(16, 1)),
        d16_a8(location_fixture::text(16, 8)),
        d32_a1(location_fixture::text(32, 1)),
        d32_a8(location_fixture::text(32, 8)),
        d64_a1(location_fixture::text(64, 1)),
        d64_a8(location_fixture::text(64, 8)),
    ],
    fn location_text(input: &(Schematron, Document)) -> usize {
        black_box(location_fixture::validate(&input.0, &input.1))
    }
);

fn register_locations(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(LOCATION_GROUP);
    register_location_dom(&mut group);
    register_location_checked(&mut group);
    register_location_read_only(&mut group);
    group.finish();
    let mut control = criterion.benchmark_group(LOCATION_CONTROL_GROUP);
    register_location_text(&mut control);
    control.finish();
}
