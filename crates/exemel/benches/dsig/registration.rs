fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(DSIG_GROUP);
    register_case_bench_sign(&mut group);
    register_case_bench_sign_detached(&mut group);
    register_case_bench_verify_base64_format(&mut group);
    register_case_bench_verify(&mut group);
    register_case_bench_verify_xpath(&mut group);
    register_case_bench_verify_repeated_xpath(&mut group);
    register_case_bench_verify_unrelated_content_scale(&mut group);
    register_case_bench_sign_reference_count_scale(&mut group);
    register_case_bench_verify_reference_count_scale(&mut group);
    register_case_bench_verify_manifest_reference_count_scale(&mut group);
    register_case_bench_verify_manifest_base64_format(&mut group);
    register_case_bench_verify_canonicalization(&mut group);
    register_case_bench_verify_digest_scale(&mut group);
    register_case_bench_verify_deep_namespaced(&mut group);
    register_case_bench_sign_deep_parent(&mut group);
    register_stream_sign_events(&mut group);
    register_stream_verify_events(&mut group);
    group.finish();
}
