// Text with a `<` planted near the end — the escape-scan worst case at several sizes so the
// scalar-fallback vs SIMD-block crossover is visible.

consuming_benchmark!(
    FIRST_TEXT_ESCAPE,
    register_case_first_text_escape,
    SIMD_GROUP,
    "first_text_escape",
    [
        small(hay(64, Some(60), b'<')),
        mid(hay(4096, Some(4000), b'<')),
        large(hay(65_536, Some(65_500), b'<')),
    ],
    fn first_text_escape(text: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::first_text_escape(black_box(&text)))
    }
);

// Attribute-value escape scan (adds `"`, `\t`, `\n`, `\r` to the set).
consuming_benchmark!(
    FIRST_ATTR_ESCAPE,
    register_case_first_attr_escape,
    SIMD_GROUP,
    "first_attr_escape",
    [mid(hay(4096, Some(4000), b'"')),],
    fn first_attr_escape(text: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::first_attr_escape(black_box(&text)))
    }
);

// The SWAR word is `size_of::<usize>()` (8) bytes here, so `LT` already spans one word and `EQ`
// several; the interesting signal is still the long absent scan, where the word-at-a-time loop
// should pull ahead of the per-byte `matches!`.
consuming_benchmark!(
    FIRST_ATTR_ESCAPE_SIMD,
    register_case_first_attr_escape_simd,
    SIMD_GROUP,
    "first_attr_escape_simd",
    [
        lt_early(hay(LT, Some(2), b'"')),
        lt_late(hay(LT, Some(LT - 2), b'"')),
        lt_miss(hay(LT, None, b'"')),
        eq_early(hay(EQ, Some(2), b'"')),
        eq_late(hay(EQ, Some(EQ - 2), b'"')),
        eq_miss(hay(EQ, None, b'"')),
        gt_early(hay(GT, Some(8), b'"')),
        gt_late(hay(GT, Some(GT - 8), b'"')),
        gt_miss(hay(GT, None, b'"')),
    ],
    fn first_attr_escape_simd(text: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::first_attr_escape(black_box(&text)))
    }
);

consuming_benchmark!(
    FIRST_ATTR_ESCAPE_SCALAR,
    register_case_first_attr_escape_scalar,
    SIMD_GROUP,
    "first_attr_escape_scalar",
    [
        lt_early(hay(LT, Some(2), b'"')),
        lt_late(hay(LT, Some(LT - 2), b'"')),
        lt_miss(hay(LT, None, b'"')),
        eq_early(hay(EQ, Some(2), b'"')),
        eq_late(hay(EQ, Some(EQ - 2), b'"')),
        eq_miss(hay(EQ, None, b'"')),
        gt_early(hay(GT, Some(8), b'"')),
        gt_late(hay(GT, Some(GT - 8), b'"')),
        gt_miss(hay(GT, None, b'"')),
    ],
    fn first_attr_escape_scalar(text: Vec<u8>) -> Option<usize> {
        black_box(scalar::first_attr_escape(black_box(
            &text,
        )))
    }
);
