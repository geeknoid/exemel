/// A haystack of `size` `'a'` bytes with an optional single needle planted at `hit`.
fn hay(size: usize, hit: Option<usize>, needle: u8) -> Vec<u8> {
    let mut v = vec![b'a'; size];
    if let Some(i) = hit {
        v[i] = needle;
    }
    v
}

// `memchr`-style single-byte scan, contrasting an early hit, a late hit and a miss so the
// hit-density effect is measured, not just the fixed worst case.
consuming_benchmark!(
    FIND_BYTE,
    register_case_find_byte,
    SIMD_GROUP,
    "find_byte",
    [
        early(hay(65_536, Some(8), b'/')),
        late(hay(65_536, Some(65_500), b'/')),
        miss(hay(65_536, None, b'/')),
    ],
    fn find_byte(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte(
            black_box(&hay),
            black_box(b'/'),
        ))
    }
);

// Two-delimiter scan (`memchr2`): the reader's `<`/`&` text-boundary path.
consuming_benchmark!(
    FIND_BYTE2,
    register_case_find_byte2,
    SIMD_GROUP,
    "find_byte2",
    [
        early(hay(65_536, Some(8), b'&')),
        late(hay(65_536, Some(65_500), b'&')),
        miss(hay(65_536, None, b'&')),
    ],
    fn find_byte2(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte2(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
        ))
    }
);

// Three-delimiter scan (`memchr3`): the `<`/`&`/`]` scan used while reading character data.
consuming_benchmark!(
    FIND_BYTE3,
    register_case_find_byte3,
    SIMD_GROUP,
    "find_byte3",
    [
        early(hay(65_536, Some(8), b']')),
        late(hay(65_536, Some(65_500), b']')),
        miss(hay(65_536, None, b']')),
    ],
    fn find_byte3(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte3(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
            black_box(b']'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE_SIMD,
    register_case_find_byte_simd,
    SIMD_GROUP,
    "find_byte_simd",
    [
        lt_early(hay(LT, Some(2), b'/')),
        lt_late(hay(LT, Some(LT - 2), b'/')),
        lt_miss(hay(LT, None, b'/')),
        eq_early(hay(EQ, Some(2), b'/')),
        eq_late(hay(EQ, Some(EQ - 2), b'/')),
        eq_miss(hay(EQ, None, b'/')),
        gt_early(hay(GT, Some(8), b'/')),
        gt_late(hay(GT, Some(GT - 8), b'/')),
        gt_miss(hay(GT, None, b'/')),
    ],
    fn find_byte_simd(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte(
            black_box(&hay),
            black_box(b'/'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE_SCALAR,
    register_case_find_byte_scalar,
    SIMD_GROUP,
    "find_byte_scalar",
    [
        lt_early(hay(LT, Some(2), b'/')),
        lt_late(hay(LT, Some(LT - 2), b'/')),
        lt_miss(hay(LT, None, b'/')),
        eq_early(hay(EQ, Some(2), b'/')),
        eq_late(hay(EQ, Some(EQ - 2), b'/')),
        eq_miss(hay(EQ, None, b'/')),
        gt_early(hay(GT, Some(8), b'/')),
        gt_late(hay(GT, Some(GT - 8), b'/')),
        gt_miss(hay(GT, None, b'/')),
    ],
    fn find_byte_scalar(hay: Vec<u8>) -> Option<usize> {
        black_box(scalar::find_byte(
            black_box(&hay),
            black_box(b'/'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE2_SIMD,
    register_case_find_byte2_simd,
    SIMD_GROUP,
    "find_byte2_simd",
    [
        lt_early(hay(LT, Some(2), b'&')),
        lt_late(hay(LT, Some(LT - 2), b'&')),
        lt_miss(hay(LT, None, b'&')),
        eq_early(hay(EQ, Some(2), b'&')),
        eq_late(hay(EQ, Some(EQ - 2), b'&')),
        eq_miss(hay(EQ, None, b'&')),
        gt_early(hay(GT, Some(8), b'&')),
        gt_late(hay(GT, Some(GT - 8), b'&')),
        gt_miss(hay(GT, None, b'&')),
    ],
    fn find_byte2_simd(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte2(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE2_SCALAR,
    register_case_find_byte2_scalar,
    SIMD_GROUP,
    "find_byte2_scalar",
    [
        lt_early(hay(LT, Some(2), b'&')),
        lt_late(hay(LT, Some(LT - 2), b'&')),
        lt_miss(hay(LT, None, b'&')),
        eq_early(hay(EQ, Some(2), b'&')),
        eq_late(hay(EQ, Some(EQ - 2), b'&')),
        eq_miss(hay(EQ, None, b'&')),
        gt_early(hay(GT, Some(8), b'&')),
        gt_late(hay(GT, Some(GT - 8), b'&')),
        gt_miss(hay(GT, None, b'&')),
    ],
    fn find_byte2_scalar(hay: Vec<u8>) -> Option<usize> {
        black_box(scalar::find_byte2(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE3_SIMD,
    register_case_find_byte3_simd,
    SIMD_GROUP,
    "find_byte3_simd",
    [
        lt_early(hay(LT, Some(2), b']')),
        lt_late(hay(LT, Some(LT - 2), b']')),
        lt_miss(hay(LT, None, b']')),
        eq_early(hay(EQ, Some(2), b']')),
        eq_late(hay(EQ, Some(EQ - 2), b']')),
        eq_miss(hay(EQ, None, b']')),
        gt_early(hay(GT, Some(8), b']')),
        gt_late(hay(GT, Some(GT - 8), b']')),
        gt_miss(hay(GT, None, b']')),
    ],
    fn find_byte3_simd(hay: Vec<u8>) -> Option<usize> {
        black_box(bench_simd::find_byte3(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
            black_box(b']'),
        ))
    }
);

consuming_benchmark!(
    FIND_BYTE3_SCALAR,
    register_case_find_byte3_scalar,
    SIMD_GROUP,
    "find_byte3_scalar",
    [
        lt_early(hay(LT, Some(2), b']')),
        lt_late(hay(LT, Some(LT - 2), b']')),
        lt_miss(hay(LT, None, b']')),
        eq_early(hay(EQ, Some(2), b']')),
        eq_late(hay(EQ, Some(EQ - 2), b']')),
        eq_miss(hay(EQ, None, b']')),
        gt_early(hay(GT, Some(8), b']')),
        gt_late(hay(GT, Some(GT - 8), b']')),
        gt_miss(hay(GT, None, b']')),
    ],
    fn find_byte3_scalar(hay: Vec<u8>) -> Option<usize> {
        black_box(scalar::find_byte3(
            black_box(&hay),
            black_box(b'<'),
            black_box(b'&'),
            black_box(b']'),
        ))
    }
);
