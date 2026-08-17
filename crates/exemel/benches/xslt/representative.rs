#[path = "../support/resumable_inputs.rs"]
mod resumable_inputs;

#[path = "support/representative_inputs.rs"]
mod representative_inputs;

fn representative_source(
    bytes: usize,
    readonly: bool,
) -> representative_inputs::RepresentativeInputs {
    let input = if readonly {
        representative_inputs::RepresentativeInputs::new_readonly(bytes)
    } else {
        representative_inputs::RepresentativeInputs::new(bytes)
    };
    assert!(input.source_bytes >= bytes);
    assert!(input.stylesheet_lines >= 300);
    input.verify(&input.run());
    input
}

prepared_benchmark!(
    XPATH_RESUMABLE_HOST_CALLS,
    register_xpath_resumable_host_calls,
    XSLT_GROUP,
    "xpath_resumable_host_calls",
    gungraun_config = benchmarks::heap_config(),
    [records500(resumable_inputs::CallInputs::new(500))],
    fn xpath_resumable_host_calls(input: &resumable_inputs::CallInputs) -> Vec<u8> {
        black_box(input).run()
    }
);

consuming_benchmark!(
    XPATH_RESUMABLE_DOCUMENT_CALLS,
    register_xpath_resumable_document_calls,
    XSLT_GROUP,
    "xpath_resumable_document_calls",
    gungraun_config = benchmarks::heap_config(),
    [records500(Box::new(
        resumable_inputs::DocumentCallInputs::new(500)
    ))],
    fn xpath_resumable_document_calls(
        mut input: Box<resumable_inputs::DocumentCallInputs>,
    ) -> (
        resumable_inputs::DocumentCallOutput,
        Box<resumable_inputs::DocumentCallInputs>,
    ) {
        let output = black_box(&mut input).run();
        (black_box(output), input)
    }
);

prepared_benchmark!(
    REPRESENTATIVE_STORES,
    register_representative_stores,
    XSLT_GROUP,
    "representative_stores",
    gungraun_config = benchmarks::heap_config(),
    [
        mutable_64k(representative_source(65_536, false)),
        readonly_64k(representative_source(65_536, true)),
        mutable_1m(representative_source(1_048_576, false)),
        readonly_1m(representative_source(1_048_576, true)),
    ],
    fn representative_stores(input: &representative_inputs::RepresentativeInputs) -> Vec<u8> {
        black_box(input).run()
    }
);
