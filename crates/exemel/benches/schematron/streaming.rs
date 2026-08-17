#[path = "../support/schematron_stream_inputs.rs"]
mod stream_inputs;

use exemel::schematron::ValidationMessage;
use stream_inputs::SchematronStreamInputs;

fn streaming_schema(records: usize, detail: &str) -> SchematronStreamInputs {
    let input = SchematronStreamInputs::new(records, detail);
    input.verify(detail, &input.run());
    input.verify(detail, &input.run_events());
    input
}

fn streaming_byte_schema(
    records: usize,
    detail: &str,
    chunk_size: usize,
) -> (SchematronStreamInputs, usize) {
    let input = streaming_schema(records, detail);
    input.verify(detail, &input.run_bytes(chunk_size));
    (input, chunk_size)
}

prepared_benchmark!(
    STREAM_BYTES,
    register_case_stream_bytes,
    SCHEMATRON_GROUP,
    "bench_stream_bytes",
    gungraun_config =
        LibraryBenchmarkConfig::default().tool(Dhat::with_args(["--num-callers=256"])),
    [
        single_n200_b512(streaming_byte_schema(200, "single", 512)),
        single_n200_b8192(streaming_byte_schema(200, "single", 8192)),
        single_n200_b65536(streaming_byte_schema(200, "single", 65536)),
        single_n2000_b512(streaming_byte_schema(2_000, "single", 512)),
        single_n2000_b8192(streaming_byte_schema(2_000, "single", 8192)),
        single_n2000_b65536(streaming_byte_schema(2_000, "single", 65536)),
        single_n20000_b512(streaming_byte_schema(20_000, "single", 512)),
        single_n20000_b8192(streaming_byte_schema(20_000, "single", 8192)),
        single_n20000_b65536(streaming_byte_schema(20_000, "single", 65536)),
        rules32_n200_b512(streaming_byte_schema(200, "rules32", 512)),
        rules32_n200_b8192(streaming_byte_schema(200, "rules32", 8192)),
        rules32_n200_b65536(streaming_byte_schema(200, "rules32", 65536)),
        rules32_n2000_b512(streaming_byte_schema(2_000, "rules32", 512)),
        rules32_n2000_b8192(streaming_byte_schema(2_000, "rules32", 8192)),
        rules32_n2000_b65536(streaming_byte_schema(2_000, "rules32", 65536)),
        rules32_n20000_b512(streaming_byte_schema(20_000, "rules32", 512)),
        rules32_n20000_b8192(streaming_byte_schema(20_000, "rules32", 8192)),
        rules32_n20000_b65536(streaming_byte_schema(20_000, "rules32", 65536)),
        unique_n200_b512(streaming_byte_schema(200, "unique", 512)),
        unique_n200_b8192(streaming_byte_schema(200, "unique", 8192)),
        unique_n200_b65536(streaming_byte_schema(200, "unique", 65536)),
        unique_n2000_b512(streaming_byte_schema(2_000, "unique", 512)),
        unique_n2000_b8192(streaming_byte_schema(2_000, "unique", 8192)),
        unique_n2000_b65536(streaming_byte_schema(2_000, "unique", 65536)),
        unique_n20000_b512(streaming_byte_schema(20_000, "unique", 512)),
        unique_n20000_b8192(streaming_byte_schema(20_000, "unique", 8192)),
        unique_n20000_b65536(streaming_byte_schema(20_000, "unique", 65536)),
        deep_n200_b512(streaming_byte_schema(200, "deep", 512)),
        deep_n200_b8192(streaming_byte_schema(200, "deep", 8192)),
        deep_n200_b65536(streaming_byte_schema(200, "deep", 65536)),
        deep_n2000_b512(streaming_byte_schema(2_000, "deep", 512)),
        deep_n2000_b8192(streaming_byte_schema(2_000, "deep", 8192)),
        deep_n2000_b65536(streaming_byte_schema(2_000, "deep", 65536)),
        deep_n20000_b512(streaming_byte_schema(20_000, "deep", 512)),
        deep_n20000_b8192(streaming_byte_schema(20_000, "deep", 8192)),
        deep_n20000_b65536(streaming_byte_schema(20_000, "deep", 65536)),
    ],
    fn bench_stream_bytes(input: &(SchematronStreamInputs, usize)) -> Vec<ValidationMessage> {
        black_box(&input.0).run_bytes(black_box(input.1))
    }
);

prepared_benchmark!(
    STREAM_EVENTS,
    register_case_stream_events,
    SCHEMATRON_GROUP,
    "bench_stream_events",
    gungraun_config =
        LibraryBenchmarkConfig::default().tool(Dhat::with_args(["--num-callers=256"])),
    [
        single_n200(streaming_schema(200, "single")),
        single_n2000(streaming_schema(2_000, "single")),
        single_n20000(streaming_schema(20_000, "single")),
        rules32_n200(streaming_schema(200, "rules32")),
        rules32_n2000(streaming_schema(2_000, "rules32")),
        rules32_n20000(streaming_schema(20_000, "rules32")),
        unique_n200(streaming_schema(200, "unique")),
        unique_n2000(streaming_schema(2_000, "unique")),
        unique_n20000(streaming_schema(20_000, "unique")),
        deep_n200(streaming_schema(200, "deep")),
        deep_n2000(streaming_schema(2_000, "deep")),
        deep_n20000(streaming_schema(20_000, "deep")),
    ],
    fn bench_stream_events(input: &SchematronStreamInputs) -> Vec<ValidationMessage> {
        black_box(input).run_events()
    }
);
