fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(WRITER_GROUP);
    register_case_serialize_elements(&mut group);
    register_case_serialize_prevalidated_elements(&mut group);
    register_case_serialize_attribute_heavy(&mut group);
    register_case_serialize_attribute_width(&mut group);
    register_case_serialize_indented(&mut group);
    register_case_serialize_large_text(&mut group);
    register_case_collect_bytes(&mut group);
    register_case_collect_string(&mut group);
    register_case_write_io(&mut group);
    register_case_serialize_escaping_heavy(&mut group);
    register_case_serialize_deep_prefixed(&mut group);
    register_case_serialize_deep_binding_stack(&mut group);
    group.finish();
}
