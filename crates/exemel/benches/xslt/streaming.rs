#[path = "support/record_inputs.rs"]
mod record_inputs;

fn streaming_records(records: usize, driver: &str) -> record_inputs::RecordInputs {
    let input = record_inputs::RecordInputs::new(records, &format!("4-escaped-{driver}"));
    input.verify(&input.run());
    input
}

prepared_benchmark!(
    STREAM_BYTES,
    register_case_stream_bytes,
    XSLT_GROUP,
    "bench_stream_bytes",
    gungraun_config = workload_heap_config(),
    [
        n200_b512(streaming_records(200, "bytes512")),
        n200_b8192(streaming_records(200, "bytes8192")),
        n200_b65536(streaming_records(200, "bytes65536")),
        n2000_b512(streaming_records(2_000, "bytes512")),
        n2000_b8192(streaming_records(2_000, "bytes8192")),
        n2000_b65536(streaming_records(2_000, "bytes65536")),
        n20000_b512(streaming_records(20_000, "bytes512")),
        n20000_b8192(streaming_records(20_000, "bytes8192")),
        n20000_b65536(streaming_records(20_000, "bytes65536")),
    ],
    fn bench_stream_bytes(input: &record_inputs::RecordInputs) -> usize {
        black_box(input).run_streamed()
    }
);

prepared_benchmark!(
    STREAM_EVENTS,
    register_case_stream_events,
    XSLT_GROUP,
    "bench_stream_events",
    gungraun_config = workload_heap_config(),
    [
        n200(streaming_records(200, "events_many")),
        n2000(streaming_records(2_000, "events_many")),
        n20000(streaming_records(20_000, "events_many")),
    ],
    fn bench_stream_events(input: &record_inputs::RecordInputs) -> usize {
        black_box(input).run_streamed()
    }
);
