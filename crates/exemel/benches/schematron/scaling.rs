/// A schema with `n` independent single-rule patterns, for rule-count compile-scaling.
fn rule_count_schema(n: usize) -> String {
    let mut s = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">"#);
    for i in 0..n {
        s.push_str(&format!(
            r#"<pattern><rule context="item{i}"><assert test="@a">missing a</assert></rule></pattern>"#
        ));
    }
    s.push_str("</schema>");
    s
}

/// A schema whose rules all live in **one** pattern, alongside schema-level `<let>` bindings —
/// including a node-set one, which is the expensive thing to copy. Distinct from
/// `rule_count_schema`, where every rule is its own pattern: the per-pattern rule loop builds the
/// evaluation context once per rule, so the cost of doing so scales with rules x variables only
/// when the rules share a pattern.
fn rules_per_pattern_schema(n: usize) -> Schematron {
    let mut s = String::from(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
        <let name="all" value="//item"/>
        <let name="titles" value="//title"/>
        <let name="min" value="0"/>
        <pattern>"#,
    );
    for i in 0..n {
        s.push_str(&format!(
            r#"<rule context="item[@price='{i}']"><assert test="@price &gt;= $min">price too low</assert></rule>"#
        ));
    }
    s.push_str("</pattern></schema>");
    compile_schematron(
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
    .unwrap()
}

// Rule-count scaling *within a single pattern*, against a fixed document. Guards the per-rule
// cost of the pattern loop — in particular that the evaluation context, which depends only on the
// schema variables, is not rebuilt (re-binding namespaces and deep-copying every variable's
// value, node-sets included) once per rule.
consuming_benchmark!(
    BENCH_VALIDATE_RULES_PER_PATTERN,
    register_case_bench_validate_rules_per_pattern,
    SCHEMATRON_GROUP,
    "bench_validate_rules_per_pattern",
    [
        x1((rules_per_pattern_schema(10), doc_n(300))),
        x10((rules_per_pattern_schema(100), doc_n(300))),
    ],
    fn bench_validate_rules_per_pattern(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

fn pattern_count_schema(n: usize) -> Schematron {
    compile_schematron(
        Document::parse(StringEventReader::from_str(
            &rule_count_schema(n),
        ))
        .unwrap(),
    )
    .unwrap()
}

/// One pattern of `n` rules whose contexts are neither bare element names nor literal attribute
/// tests, so no rule can join a shared context group. Patterns with at least 8 rules try to build
/// shared contexts before they fall back to per-rule evaluation.
fn unshared_rules_schema(n: usize) -> Schematron {
    let mut s = String::from(r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern>"#);
    for i in 0..n {
        s.push_str(&format!(
            r#"<rule context="item[number(@price) = {i}]"><assert test="title">missing title</assert></rule>"#
        ));
    }
    s.push_str("</pattern></schema>");
    compile_schematron(
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
    .unwrap()
}

// Pattern-count scaling against a fixed document. Each pattern holds one rule, so the per-pattern
// cost of preparing contexts and walking the document dominates.
consuming_benchmark!(
    BENCH_VALIDATE_PATTERN_COUNT,
    register_case_bench_validate_pattern_count,
    SCHEMATRON_GROUP,
    "bench_validate_pattern_count",
    [
        x1((pattern_count_schema(10), doc_n(300))),
        x10((pattern_count_schema(100), doc_n(300))),
        x100((pattern_count_schema(1_000), doc_n(300))),
    ],
    fn bench_validate_pattern_count(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// The pattern-count cases over the read-only store, which has no element-name index.
consuming_benchmark!(
    BENCH_VALIDATE_PATTERN_COUNT_READ_ONLY,
    register_case_bench_validate_pattern_count_read_only,
    SCHEMATRON_GROUP,
    "bench_validate_pattern_count_read_only",
    [
        x1((pattern_count_schema(10), read_only_doc_n(300))),
        x10((pattern_count_schema(100), read_only_doc_n(300))),
        x100((pattern_count_schema(1_000), read_only_doc_n(300))),
    ],
    fn bench_validate_pattern_count_read_only(input: (Schematron, ReadOnlyDocument)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// Seven and eight unshareable rules in one pattern, on each side of the shared-context threshold.
consuming_benchmark!(
    BENCH_VALIDATE_UNSHARED_RULES,
    register_case_bench_validate_unshared_rules,
    SCHEMATRON_GROUP,
    "bench_validate_unshared_rules",
    [
        r7((unshared_rules_schema(7), doc_n(300))),
        r8((unshared_rules_schema(8), doc_n(300))),
    ],
    fn bench_validate_unshared_rules(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// Document-size scaling: the same flat catalog shape at 1x / 10x / 100x, so scaling behaviour in
// rule-context matching / assertion evaluation is visible.
consuming_benchmark!(
    BENCH_VALIDATE_SCALE,
    register_case_bench_validate_scale,
    SCHEMATRON_GROUP,
    "bench_validate_scale",
    [
        x1((schema(), doc_n(300))),
        x10((schema(), doc_n(3_000))),
        x100((schema(), doc_n(30_000))),
    ],
    fn bench_validate_scale(input: (Schematron, Document)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

// The document-size cases over the read-only store, which has no element-name index.
consuming_benchmark!(
    BENCH_VALIDATE_SCALE_READ_ONLY,
    register_case_bench_validate_scale_read_only,
    SCHEMATRON_GROUP,
    "bench_validate_scale_read_only",
    [
        x1((schema(), read_only_doc_n(300))),
        x10((schema(), read_only_doc_n(3_000))),
        x100((schema(), read_only_doc_n(30_000))),
    ],
    fn bench_validate_scale_read_only(input: (Schematron, ReadOnlyDocument)) -> bool {
        let (sch, doc) = input;
        sch.collect_validation(black_box(&doc)).unwrap().is_valid()
    }
);

consuming_benchmark!(
    BENCH_FANOUT,
    register_case_bench_fanout,
    SCHEMATRON_GROUP,
    "bench_fanout",
    gungraun_config =
        LibraryBenchmarkConfig::default().tool(Dhat::with_args(["--num-callers=256"])),
    [
        f0_d16_r1(fixture(0, 16, 1)),
        f128_d16_r1(fixture(128, 16, 1)),
        f128_d256_r1(fixture(128, 256, 1)),
        f128_d256_r8(fixture(128, 256, 8)),
        f16_d256_r8(fixture(16, 256, 8)),
        f0_d256_r8(fixture(0, 256, 8)),
    ],
    fn bench_fanout(fixture: Fixture) -> usize {
        let report = fixture
            .schema
            .collect_validation(black_box(&fixture.document))
            .unwrap();
        black_box(report.messages().len())
    }
);
