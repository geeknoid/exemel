fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(CORE_GROUP);
    register_case_intern_many(&mut group);
    register_case_resolve_atoms(&mut group);
    register_case_intern_scale(&mut group);
    register_case_escape_text(&mut group);
    register_case_resolve_uris(&mut group);
    register_case_validate_names(&mut group);
    register_case_classify_chars(&mut group);
    register_case_split_qnames(&mut group);
    register_case_qname_to_display_string(&mut group);
    register_case_expanded_name_equals_across(&mut group);
    register_case_classify_chars_scale(&mut group);
    register_case_whitespace_collapse(&mut group);
    register_case_decode_entities(&mut group);
    group.finish();
}
