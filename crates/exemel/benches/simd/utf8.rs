fn ascii(size: usize) -> Vec<u8> {
    vec![b'a'; size]
}

fn utf8_mixed(size: usize) -> Vec<u8> {
    "héllo wörld ☃ ".bytes().cycle().take(size).collect()
}

// UTF-8 validation: pure ASCII (SIMD fast path) vs multibyte content (the scalar-continuation path).
consuming_benchmark!(
    VALIDATE_UTF8,
    register_case_validate_utf8,
    SIMD_GROUP,
    "validate_utf8",
    [ascii(ascii(65_536)), multibyte(utf8_mixed(65_536)),],
    fn validate_utf8(bytes: Vec<u8>) -> bool {
        black_box(bench_simd::validate_utf8(black_box(&bytes)))
    }
);
