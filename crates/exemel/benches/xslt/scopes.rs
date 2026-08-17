#[path = "support/scope_inputs.rs"]
mod scope_inputs;
use scope_inputs::ScopeInputs;

consuming_benchmark!(
    LOCALS_IN_SCOPE,
    register_case_locals_in_scope,
    XSLT_GROUP,
    "locals_in_scope",
    gungraun_config = workload_heap_config(),
    [
        local_scope_200(ScopeInputs::new("locals", 200)),
        local_scope_2000(ScopeInputs::new("locals", 2_000)),
        local_scope_20000(ScopeInputs::new("locals", 20_000)),
    ],
    fn locals_in_scope(inputs: ScopeInputs) -> usize {
        black_box(inputs.run().unwrap())
    }
);

consuming_benchmark!(
    PARAMETERS_IN_SCOPE,
    register_case_parameters_in_scope,
    XSLT_GROUP,
    "parameters_in_scope",
    gungraun_config = workload_heap_config(),
    [
        parameter_scope_200(ScopeInputs::new("parameters", 200)),
        parameter_scope_2000(ScopeInputs::new("parameters", 2_000)),
        parameter_scope_20000(ScopeInputs::new("parameters", 20_000)),
    ],
    fn parameters_in_scope(inputs: ScopeInputs) -> usize {
        black_box(inputs.run().unwrap())
    }
);

consuming_benchmark!(
    LOCALS_WIDTH,
    register_case_locals_width,
    XSLT_GROUP,
    "locals_width",
    gungraun_config = workload_heap_config(),
    [
        w1(ScopeInputs::wide_locals(1, 2_000)),
        w8(ScopeInputs::wide_locals(8, 2_000)),
        w32(ScopeInputs::wide_locals(32, 2_000)),
    ],
    fn locals_width(inputs: ScopeInputs) -> usize {
        black_box(inputs.run().unwrap())
    }
);
