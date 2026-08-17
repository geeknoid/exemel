prepared_benchmark!(
    PREDICATED_DESCENDANT_MUTABLE,
    register_predicated_descendant_mutable,
    XPATH_GROUP,
    "predicated_descendant_mutable",
    gungraun_config = benchmarks::heap_config(),
    [records3000(predicated_inputs::PredicatedInputs::new(3000))],
    fn predicated_descendant_mutable(input: &predicated_inputs::PredicatedInputs) -> Value {
        black_box(input).mutable()
    }
);

prepared_benchmark!(
    PREDICATED_DESCENDANT_READONLY,
    register_predicated_descendant_readonly,
    XPATH_GROUP,
    "predicated_descendant_readonly",
    gungraun_config = benchmarks::heap_config(),
    [records3000(predicated_inputs::PredicatedInputs::new(3000))],
    fn predicated_descendant_readonly(input: &predicated_inputs::PredicatedInputs) -> Value {
        black_box(input).readonly()
    }
);
