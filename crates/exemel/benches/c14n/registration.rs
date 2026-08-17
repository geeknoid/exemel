fn register(criterion: &mut Criterion) {
    assert!(
        env::var_os("EXEMEL_C14N_DIMENSIONS").is_none(),
        "EXEMEL_C14N_DIMENSIONS was replaced by --bench c14n_dimensions; select that target instead"
    );
    let mut group = criterion.benchmark_group(C14N_GROUP);
    register_case_canon(&mut group);
    register_case_canon_exclusive(&mut group);
    register_case_canon_with_comments(&mut group);
    register_case_canon_attribute_sort(&mut group);
    register_case_canon_exclusive_depth_scale(&mut group);
    register_case_canon_depth_scale(&mut group);
    register_case_canon_subset_depth_scale(&mut group);
    register_case_canon_namespaces(&mut group);
    register_case_canon_subset(&mut group);
    register_case_canon_chunk_size(&mut group);
    register_canon_stream_events(&mut group);
    group.finish();
}
