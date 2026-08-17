fn lets_schema() -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            LETS_SCHEMA,
        ))
        .unwrap(),
    )
    .unwrap()
}

consuming_benchmark!(
    BENCH_VALIDATE_LETS,
    register_case_bench_validate_lets,
    SCHEMATRON_GROUP,
    "bench_validate_lets",
    [lets((lets_schema(), document())),],
    fn bench_validate_lets(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

/// A fixed rule-let workload where only inherited-binding cardinality varies. The expression uses
/// the newest inherited binding, so this isolates context construction from lookup-depth cost.
fn rule_let_inherited_schema(inherited_bindings: usize) -> Schematron {
    let mut s = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..inherited_bindings {
        s.push_str(&format!(r#"<let name="inherited{i}" value="0"/>"#));
    }
    s.push_str(&format!(
        r#"<pattern><rule context="item">
          <let name="local" value="@price"/>
          <assert test="$local &gt;= $inherited{}">price too low</assert>
        </rule></pattern></schema>"#,
        inherited_bindings - 1
    ));
    compile_schematron(
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
    .unwrap()
}

// 30,000 matching nodes, one rule-level binding, and one assertion in every case. This ladder
// exposes the inherited-context work independently from matching and assertion cardinality.
consuming_benchmark!(
    BENCH_VALIDATE_RULE_LET_INHERITED,
    register_case_bench_validate_rule_let_inherited,
    SCHEMATRON_GROUP,
    "bench_validate_rule_let_inherited",
    [
        inherited_x1((rule_let_inherited_schema(1), doc_n(RULE_LET_NODE_COUNT))),
        inherited_x10((rule_let_inherited_schema(10), doc_n(RULE_LET_NODE_COUNT))),
        inherited_x100((rule_let_inherited_schema(100), doc_n(RULE_LET_NODE_COUNT))),
    ],
    fn bench_validate_rule_let_inherited(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// Exact allocation ratchet for the representative variable-rich case; setup is unmeasured.
consuming_benchmark!(
    BENCH_VALIDATE_RULE_LET_INHERITED_ALLOCATIONS,
    register_case_bench_validate_rule_let_inherited_allocations,
    SCHEMATRON_GROUP,
    "bench_validate_rule_let_inherited_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 6_525_644),
            (DhatMetric::TotalBlocks, 60_127),
        ])
    ),
    [inherited_x100((
        rule_let_inherited_schema(100),
        doc_n(RULE_LET_NODE_COUNT)
    )),],
    fn bench_validate_rule_let_inherited_allocations(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);
