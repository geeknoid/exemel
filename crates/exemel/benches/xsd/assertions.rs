/// A schema whose repeated element carries an XSD 1.1 `xs:assert`, plus a conforming instance.
///
/// The assertion's XPath is fixed by the schema but evaluated once per occurrence, so this is the
/// shape that distinguishes an expression compiled once per schema from one recompiled per
/// element. No other bench in this suite uses assertions.
fn assert_inputs() -> (String, String) {
    assert_inputs_n(500)
}

/// [`assert_inputs`] with a caller-chosen element count, for scaling runs.
fn assert_inputs_n(n: usize) -> (String, String) {
    let schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
        <xs:element name="rows"><xs:complexType><xs:sequence>
          <xs:element name="r" maxOccurs="unbounded"><xs:complexType>
            <xs:attribute name="lo" type="xs:int" use="required"/>
            <xs:attribute name="hi" type="xs:int" use="required"/>
            <xs:assert test="@lo &lt; @hi"/>
          </xs:complexType></xs:element>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    // A quarter of the integer corpus: per-element assertion cost is high enough that the full
    // count would dominate the Callgrind run, which CI performs twice per pull request.
    let mut inst = String::from("<rows>");
    for i in 0..n {
        inst.push_str(&format!("<r lo=\"{i}\" hi=\"{}\"/>", i + 1));
    }
    inst.push_str("</rows>");
    (schema, inst)
}

consuming_benchmark!(
    VALIDATE_ASSERTIONS,
    register_case_validate_assertions,
    XSD_GROUP,
    "validate_assertions",
    [asserts(assert_inputs()),],
    fn validate_assertions(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

// Assertion-count size scaling: 1x / 4x / 16x elements each carrying the same `xs:assert`, so a
// per-element cost that depends on the number of elements *already* assessed shows up as a shape
// change rather than as a constant factor. Cost should quadruple with the element count.
consuming_benchmark!(
    VALIDATE_ASSERTION_SCALE,
    register_case_validate_assertion_scale,
    XSD_GROUP,
    "validate_assertion_scale",
    [
        x1(assert_inputs_n(125)),
        x4(assert_inputs_n(500)),
        x16(assert_inputs_n(2000)),
    ],
    fn validate_assertion_scale(inputs: (String, String)) -> bool {
        let (schema, inst) = inputs;
        compile_and_validate(black_box(&schema), black_box(&inst))
    }
);

fn simple_assertion_inputs(values: usize, assertions: usize) -> (Schema, String) {
    let tests = ["$value &gt;= 0", "$value mod 2 = 0", "$value &lt; 1000000"];
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
           <xs:simpleType name="Checked"><xs:restriction base="xs:integer">"#,
    );
    for test in tests.iter().take(assertions) {
        schema.push_str(&format!(r#"<xs:assertion test="{test}"/>"#));
    }
    schema.push_str(
        r#"</xs:restriction></xs:simpleType>
           <xs:element name="rows"><xs:complexType><xs:sequence>
             <xs:element name="row" type="Checked" maxOccurs="unbounded"/>
           </xs:sequence></xs:complexType></xs:element></xs:schema>"#,
    );
    let mut instance = String::from("<rows>");
    for i in 0..values {
        instance.push_str(&format!("<row>{}</row>", i * 2));
    }
    instance.push_str("</rows>");
    let compiled = Document::parse(
        StringEventReader::from_str(&schema),
    )
    .map_err(CompilationError::from)
    .and_then(Schema::compile)
    .map(complete_without_references)
    .unwrap();

    // Setup expressions are outside Gungraun's measured region. Exercise a lexically valid value
    // that reaches and fails each configured assertion so removing assertion evaluation cannot
    // make this benchmark's valid-only measured workload silently pass.
    let invalid_values: &[&str] = match assertions {
        1 => &["-1"],
        3 => &["-1", "3", "1000000"],
        _ => panic!("unsupported simple-assertion benchmark width"),
    };
    for invalid in invalid_values {
        let control = format!("<rows><row>{invalid}</row></rows>");
        let errors = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&control)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .expect_err("the invalid control must be rejected by xs:assertion");
        assert!(
            errors.iter().any(|finding| finding
                .to_string()
                .ends_with(": xs:assertion test evaluated to false")),
            "the invalid control must fail specifically because an xs:assertion was false: {errors:?}"
        );
    }

    (compiled, instance)
}

consuming_benchmark!(
    VALIDATE_SIMPLE_ASSERTION_LADDER,
    register_case_validate_simple_assertion_ladder,
    XSD_GROUP,
    "validate_simple_assertion_ladder",
    [
        one300(simple_assertion_inputs(300, 1)),
        one3000(simple_assertion_inputs(3_000, 1)),
        one30000(simple_assertion_inputs(30_000, 1)),
        several300(simple_assertion_inputs(300, 3)),
        several3000(simple_assertion_inputs(3_000, 3)),
        several30000(simple_assertion_inputs(30_000, 3)),
    ],
    fn validate_simple_assertion_ladder(inputs: (Schema, String)) -> bool {
        let (compiled, instance) = inputs;
        let ok = black_box(&compiled)
            .validate(
                &Document::parse(
                    StringEventReader::from_str(black_box(&instance)),
                )
                .expect("instance XML must parse"),
            )
            .expect("assessment completed")
            .into_result()
            .is_ok();
        assert!(ok, "simple-assertion benchmark instance must validate");
        ok
    }
);
