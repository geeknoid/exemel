fn prepared_stream(references: usize, verify: bool) -> stream_inputs::StreamInputs {
    let action = if verify { "verify" } else { "sign" };
    let input = stream_inputs::StreamInputs::new(
        1000,
        &format!("events-{action}-disjoint{references}-d1-n4-a4-t16"),
    );
    input.preflight();
    input
}

fn prepared_stream_sign(references: usize) -> (Box<stream_inputs::StreamInputs>, SigningOptions) {
    let input = prepared_stream(references, false);
    let options = input.signing_options();
    (Box::new(input), options)
}

consuming_benchmark!(
    STREAM_SIGN_EVENTS,
    register_stream_sign_events,
    DSIG_GROUP,
    "stream_sign_events",
    gungraun_config = benchmarks::heap_config(),
    [
        r1(prepared_stream_sign(1)),
        r20(prepared_stream_sign(20)),
        r64(prepared_stream_sign(64)),
    ],
    fn stream_sign_events(input: (Box<stream_inputs::StreamInputs>, SigningOptions)) -> (stream_inputs::Outcome, Box<stream_inputs::StreamInputs>) {
        let (input, options) = input;
        let output = black_box(&input).run_with_options(black_box(options));
        (black_box(output), input)
    }
);

prepared_benchmark!(
    STREAM_VERIFY_EVENTS,
    register_stream_verify_events,
    DSIG_GROUP,
    "stream_verify_events",
    gungraun_config = benchmarks::heap_config(),
    [
        r1(prepared_stream(1, true)),
        r20(prepared_stream(20, true)),
        r64(prepared_stream(64, true)),
    ],
    fn stream_verify_events(input: &stream_inputs::StreamInputs) -> stream_inputs::Outcome {
        black_box(black_box(input).run())
    }
);
