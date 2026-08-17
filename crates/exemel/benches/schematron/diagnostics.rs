fn diag_schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            DIAG_SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

fn diag_document() -> Document {
    let mut s = String::from("<catalog>");
    for i in 0..300 {
        // Half the items are missing `@price`, so every element takes the diagnostic-attachment
        // path at least some of the time.
        if i % 2 == 0 {
            s.push_str("<item/>");
        } else {
            s.push_str(&format!("<item price=\"{i}\"/>"));
        }
    }
    s.push_str("</catalog>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    BENCH_VALIDATE_DIAGNOSTICS,
    register_case_bench_validate_diagnostics,
    SCHEMATRON_GROUP,
    "bench_validate_diagnostics",
    [diagnostics((diag_schema(), diag_document())),],
    fn bench_validate_diagnostics(input: (Schematron, Document)) -> usize {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc))
            .unwrap()
            .messages()
            .len()
    }
);
