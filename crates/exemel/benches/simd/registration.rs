fn register(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(SIMD_GROUP);
    register_case_find_byte(&mut group);
    register_case_find_byte2(&mut group);
    register_case_find_byte3(&mut group);
    register_case_find_byte_simd(&mut group);
    register_case_find_byte_scalar(&mut group);
    register_case_find_byte2_simd(&mut group);
    register_case_find_byte2_scalar(&mut group);
    register_case_find_byte3_simd(&mut group);
    register_case_find_byte3_scalar(&mut group);
    register_case_first_text_escape(&mut group);
    register_case_first_attr_escape(&mut group);
    register_case_first_attr_escape_simd(&mut group);
    register_case_first_attr_escape_scalar(&mut group);
    register_case_validate_utf8(&mut group);
    register_case_classify_name_run(&mut group);
    register_case_plain_literal_run(&mut group);
    group.finish();
}
