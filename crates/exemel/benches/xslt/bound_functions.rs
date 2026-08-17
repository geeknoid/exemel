#[path = "support/bound_function_inputs.rs"]
mod bound_function_inputs;
use bound_function_inputs::BoundFunctionInputs;

consuming_benchmark!(
    HOST_FUNCTION_SCALE,
    register_case_host_function_scale,
    XSLT_GROUP,
    "host_function_scale",
    gungraun_config = workload_heap_config(),
    [
        bound_host_200(BoundFunctionInputs::new("host", 200)),
        bound_host_2000(BoundFunctionInputs::new("host", 2_000)),
    ],
    fn host_function_scale(inputs: BoundFunctionInputs) -> usize {
        inputs.run()
    }
);

consuming_benchmark!(
    BOUND_KEY_SCALE,
    register_case_bound_key_scale,
    XSLT_GROUP,
    "bound_key_scale",
    gungraun_config = workload_heap_config(),
    [
        bound_key_200(BoundFunctionInputs::new("key", 200)),
        bound_key_2000(BoundFunctionInputs::new("key", 2_000)),
    ],
    fn bound_key_scale(inputs: BoundFunctionInputs) -> usize {
        inputs.run()
    }
);

consuming_benchmark!(
    BOUND_FORMAT_NUMBER_SCALE,
    register_case_bound_format_number_scale,
    XSLT_GROUP,
    "bound_format_number_scale",
    gungraun_config = workload_heap_config(),
    [
        bound_format_200(BoundFunctionInputs::new("format", 200)),
        bound_format_2000(BoundFunctionInputs::new("format", 2_000)),
    ],
    fn bound_format_number_scale(inputs: BoundFunctionInputs) -> usize {
        inputs.run()
    }
);
