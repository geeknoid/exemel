fn ascii_name(size: usize) -> Vec<u8> {
    vec![b'n'; size]
}

fn name_with_unicode_tail(size: usize) -> Vec<u8> {
    let mut name = vec![b'n'; size.saturating_sub(2)];
    name.extend_from_slice("é".as_bytes());
    name
}

// Name-character run classification (element/attribute name scanning).
consuming_benchmark!(
    CLASSIFY_NAME_RUN,
    register_case_classify_name_run,
    SIMD_GROUP,
    "classify_name_run",
    [
        ascii_4(ascii_name(4)),
        ascii_16(ascii_name(16)),
        ascii_64(ascii_name(64)),
        ascii_256(ascii_name(256)),
        unicode_tail_4(name_with_unicode_tail(4)),
        unicode_tail_16(name_with_unicode_tail(16)),
        unicode_tail_64(name_with_unicode_tail(64)),
        unicode_tail_256(name_with_unicode_tail(256)),
    ],
    fn classify_name_run(name: Vec<u8>) -> usize {
        black_box(bench_simd::classify_name_run(black_box(&name)))
    }
);
