fn phase_schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            PHASE_SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

fn phase_document() -> Document {
    let mut s = String::from("<catalog>");
    for i in 0..300 {
        s.push_str(&format!("<item id=\"{i}\" qty=\"{}\"/>", i + 20));
    }
    s.push_str("</catalog>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    BENCH_VALIDATE_PHASE,
    register_case_bench_validate_phase,
    SCHEMATRON_GROUP,
    "bench_validate_phase",
    [phase((phase_schema(), phase_document())),],
    fn bench_validate_phase(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation_with_options(
            black_box(&doc),
            &ValidationOptions::new().with_phase("full"),
        )
        .unwrap()
        .is_valid()
    }
);
