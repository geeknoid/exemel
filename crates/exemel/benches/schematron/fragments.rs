fn fragment_schema(n: usize) -> Schematron {
    let mut s = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..n {
        s.push_str(&format!(
            r#"<let name="f{i}"><value xmlns="">{i}</value></let>"#
        ));
    }
    s.push_str(
        r#"<pattern><rule context="item"><assert test="$f0/value = 0 and @price">invalid fragment</assert></rule></pattern></schema>"#,
    );
    compile_schematron(
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
    .unwrap()
}

// Auxiliary-workspace scaling for a borrowed source with one fixed fragment.
consuming_benchmark!(
    BENCH_VALIDATE_FRAGMENT_SOURCE_BORROWED,
    register_case_bench_validate_fragment_source_borrowed,
    SCHEMATRON_GROUP,
    "bench_validate_fragment_source_borrowed",
    [
        n300((fragment_schema(1), doc_n(300))),
        n3000((fragment_schema(1), doc_n(3_000))),
        n30000((fragment_schema(1), doc_n(30_000))),
    ],
    fn bench_validate_fragment_source_borrowed(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// Fragment append cost against a fixed source. Fragment XML is static schema content, so this
// ladder catches validation-time reparsing as well as accidental superlinear workspace assembly.
consuming_benchmark!(
    BENCH_VALIDATE_FRAGMENT_COUNT,
    register_case_bench_validate_fragment_count,
    SCHEMATRON_GROUP,
    "bench_validate_fragment_count",
    [
        n1((fragment_schema(1), doc_n(300))),
        n10((fragment_schema(10), doc_n(300))),
        n100((fragment_schema(100), doc_n(300))),
    ],
    fn bench_validate_fragment_count(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);
