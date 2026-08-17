// `Schematron::compile` and `Schematron::validate` are separate public
// entry points, so compile-only and evaluate-only costs are inherently split: every "validate"
// benchmark below builds its `Schematron` and `Document` inside the `#[bench::…]` setup
// expression (unmeasured) and calls only the evaluation method inside the measured function body,
// mirroring `bench_compile`, which never touches a `Document`.

consuming_benchmark!(
    BENCH_COMPILE,
    register_case_bench_compile,
    SCHEMATRON_GROUP,
    "bench_compile",
    [compile(SCHEMA),],
    fn bench_compile(xml: &str) -> Schematron {
        compile_schematron(
            Document::parse(StringEventReader::from_str(
                black_box(xml),
            ))
            .unwrap(),
        )
        .unwrap()
    }
);

fn abstract_schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            ABSTRACT_SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

fn abstract_document() -> Document {
    let mut s = String::from("<catalog>");
    for i in 0..300 {
        s.push_str(&format!("<item id=\"{i}\" price=\"{i}\"/>"));
    }
    s.push_str("</catalog>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    BENCH_COMPILE_ABSTRACT,
    register_case_bench_compile_abstract,
    SCHEMATRON_GROUP,
    "bench_compile_abstract",
    [compile(ABSTRACT_SCHEMA),],
    fn bench_compile_abstract(xml: &str) -> Schematron {
        compile_schematron(
            Document::parse(StringEventReader::from_str(
                black_box(xml),
            ))
            .unwrap(),
        )
        .unwrap()
    }
);

consuming_benchmark!(
    BENCH_VALIDATE_ABSTRACT,
    register_case_bench_validate_abstract,
    SCHEMATRON_GROUP,
    "bench_validate_abstract",
    [validate((abstract_schema(), abstract_document())),],
    fn bench_validate_abstract(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

consuming_benchmark!(
    BENCH_COMPILE_SCALE,
    register_case_bench_compile_scale,
    SCHEMATRON_GROUP,
    "bench_compile_scale",
    [
        x1(rule_count_schema(10)),
        x10(rule_count_schema(100)),
        x100(rule_count_schema(1_000)),
    ],
    fn bench_compile_scale(xml: String) -> usize {
        compile_schematron(
            Document::parse(StringEventReader::from_str(
                black_box(&xml),
            ))
            .unwrap(),
        )
        .unwrap();
        xml.len()
    }
);

fn compile_schematron(
    doc: Document,
) -> Result<Schematron, CompilationError> {
    match Schematron::compile(doc)? {
        CompilationStep::Complete(schema) => Ok(schema),
        CompilationStep::Document(request) => {
            panic!(
                "benchmark schema has unexpected reference {:?}",
                request.location()
            )
        }
    }
}
