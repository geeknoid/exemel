consuming_benchmark!(
    BENCH_VERIFY,
    register_case_bench_verify,
    DSIG_GROUP,
    "bench_verify",
    [verify(signed_document()),],
    fn bench_verify(doc: Document) -> bool {
        checked_verification(black_box(&doc))
    }
);

fn checked_verification(doc: &Document) -> bool {
    let result = verify_first(doc, &Fnv).unwrap();
    assert!(result.is_valid(), "DSig benchmark fixture must verify");
    assert_ne!(result.references(), []);
    black_box(result);
    true
}
