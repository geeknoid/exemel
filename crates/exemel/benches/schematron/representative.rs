#[path = "support/representative_inputs.rs"]
mod representative_inputs;

#[path = "../support/svrl_inputs.rs"]
mod svrl_inputs;

prepared_benchmark!(
    REPRESENTATIVE_MUTABLE,
    register_representative_mutable,
    SCHEMATRON_GROUP,
    "representative_mutable",
    gungraun_config = benchmarks::heap_config(),
    [records3000(
        representative_inputs::RepresentativeInputs::new(3000)
    )],
    fn representative_mutable(
        input: &representative_inputs::RepresentativeInputs,
    ) -> Vec<ValidationMessage> {
        black_box(input).mutable()
    }
);

prepared_benchmark!(
    REPRESENTATIVE_READONLY,
    register_representative_readonly,
    SCHEMATRON_GROUP,
    "representative_readonly",
    gungraun_config = benchmarks::heap_config(),
    [records3000(
        representative_inputs::RepresentativeInputs::new(3000)
    )],
    fn representative_readonly(
        input: &representative_inputs::RepresentativeInputs,
    ) -> Vec<ValidationMessage> {
        black_box(input).readonly()
    }
);

prepared_benchmark!(
    SVRL_RENDERING,
    register_svrl_rendering,
    SCHEMATRON_GROUP,
    "svrl_rendering",
    gungraun_config = benchmarks::heap_config(),
    [
        findings100(svrl_inputs::SvrlInputs::new(100)),
        findings3000(svrl_inputs::SvrlInputs::new(3000)),
    ],
    fn svrl_rendering(input: &svrl_inputs::SvrlInputs) -> Vec<u8> {
        black_box(input).run()
    }
);
