const CONSUMING_RECORDS: usize = 500;

fn schema_text() -> String {
    work::schema_corpus().0
}

fn xsd_exemel_inputs() -> (Schema, String) {
    let (text, instance) = work::schema_corpus_n(CONSUMING_RECORDS);
    (
        Document::parse(StringEventReader::from_str(&text))
            .map_err(xsd::CompilationError::from)
            .and_then(Schema::compile)
            .map(|step| match step {
                CompilationStep::Complete(schema) => schema,
                CompilationStep::Document(_) => {
                    panic!("benchmark schema has no references")
                }
            })
            .unwrap(),
        instance,
    )
}

fn xsd_fastxml_inputs() -> (Arc<FastSchema>, String) {
    let (text, instance) = work::schema_corpus_n(CONSUMING_RECORDS);
    (capabilities::compile_xsd_fastxml(&text), instance)
}

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XSD_EXEMEL,
    register_case_compile_xsd_exemel,
    CAPABILITY_GROUP,
    "compile_xsd_exemel",
    [exemel(schema_text()),],
    fn compile_xsd_exemel(schema_text: String) -> bool {
        work::compile_schema_exemel(black_box(&schema_text))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XSD_FASTXML,
    register_case_compile_xsd_fastxml,
    CAPABILITY_GROUP,
    "compile_xsd_fastxml",
    [fastxml(schema_text()),],
    fn compile_xsd_fastxml(schema_text: String) -> bool {
        capabilities::compile_xsd_fastxml(black_box(&schema_text));
        true
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_VALIDATE_XSD_EXEMEL,
    register_case_validate_xsd_exemel,
    CAPABILITY_GROUP,
    "validate_xsd_exemel",
    [exemel(xsd_exemel_inputs()),],
    fn validate_xsd_exemel(inputs: (Schema, String)) -> bool {
        let (schema, instance) = inputs;
        work::validate_exemel_precompiled(black_box(&schema), black_box(&instance))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_VALIDATE_XSD_FASTXML,
    register_case_validate_xsd_fastxml,
    CAPABILITY_GROUP,
    "validate_xsd_fastxml",
    [fastxml(xsd_fastxml_inputs()),],
    fn validate_xsd_fastxml(inputs: (Arc<FastSchema>, String)) -> bool {
        let (schema, instance) = inputs;
        capabilities::validate_xsd_fastxml(black_box(&schema), black_box(&instance))
    }
);

fn stylesheet_text() -> String {
    work::xslt_corpus().0
}

fn xslt_exemel_inputs() -> (Stylesheet, String) {
    let (text, source) = work::xslt_corpus_n(CONSUMING_RECORDS);
    let stylesheet =
        Document::parse(StringEventReader::from_str(&text))
            .map_err(xslt::CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap();
    assert_eq!(
        work::transform_exemel_output(&stylesheet, &source)
            .matches("<row")
            .count(),
        CONSUMING_RECORDS
    );
    (stylesheet, source)
}

fn xslt_xrust_inputs() -> (XrustContext<RNode>, String) {
    let (text, source) = work::xslt_corpus_n(CONSUMING_RECORDS);
    let stylesheet = capabilities::compile_xslt_xrust(&text);
    assert_eq!(
        capabilities::transform_xslt_xrust_output(&stylesheet, &source)
            .matches("<row")
            .count(),
        CONSUMING_RECORDS
    );
    (stylesheet, source)
}

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XSLT_EXEMEL,
    register_case_compile_xslt_exemel,
    CAPABILITY_GROUP,
    "compile_xslt_exemel",
    [exemel(stylesheet_text()),],
    fn compile_xslt_exemel(stylesheet: String) -> bool {
        work::compile_stylesheet_exemel(black_box(&stylesheet))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XSLT_XRUST,
    register_case_compile_xslt_xrust,
    CAPABILITY_GROUP,
    "compile_xslt_xrust",
    [xrust(stylesheet_text()),],
    fn compile_xslt_xrust(stylesheet: String) -> bool {
        capabilities::compile_xslt_xrust(black_box(&stylesheet));
        true
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_TRANSFORM_XSLT_EXEMEL,
    register_case_transform_xslt_exemel,
    CAPABILITY_GROUP,
    "transform_xslt_exemel",
    [exemel(xslt_exemel_inputs()),],
    fn transform_xslt_exemel(inputs: (Stylesheet, String)) -> u64 {
        let (stylesheet, source) = inputs;
        work::transform_exemel_precompiled(black_box(&stylesheet), black_box(&source))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_TRANSFORM_XSLT_XRUST,
    register_case_transform_xslt_xrust,
    CAPABILITY_GROUP,
    "transform_xslt_xrust",
    [xrust(xslt_xrust_inputs()),],
    fn transform_xslt_xrust(inputs: (XrustContext<RNode>, String)) -> usize {
        let (stylesheet, source) = inputs;
        capabilities::transform_xslt_xrust(black_box(&stylesheet), black_box(&source))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_VALIDATE_DTD_EXEMEL,
    register_case_validate_dtd_exemel,
    CAPABILITY_GROUP,
    "validate_dtd_exemel",
    [
        small(work::dtd_corpus(500, 4)),
        large(work::dtd_corpus(500, 256)),
    ],
    fn validate_dtd_exemel(document: String) -> bool {
        work::validate_dtd_exemel(black_box(&document))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_VALIDATE_DTD_OXIXML,
    register_case_validate_dtd_oxixml,
    CAPABILITY_GROUP,
    "validate_dtd_oxixml",
    [
        small(work::dtd_corpus(500, 4)),
        large(work::dtd_corpus(500, 256)),
    ],
    fn validate_dtd_oxixml(document: String) -> bool {
        capabilities::validate_dtd_oxixml(black_box(&document))
    }
);

fn xpath_exemel_inputs(expression: &str) -> (Document, XPath) {
    (
        Document::parse(StringEventReader::from_str(
            &(crate::support::corpus::records(CONSUMING_RECORDS)),
        ))
        .unwrap(),
        XPath::compile(expression).unwrap(),
    )
}

fn xpath_fastxml_inputs(expression: &str) -> (XmlDocument, FastXPath) {
    let source = crate::support::corpus::records(CONSUMING_RECORDS);
    let document = capabilities::parse_document_fastxml(&source);
    let expression = capabilities::parse_xpath_fastxml(expression);
    assert_eq!(
        capabilities::evaluate_xpath_fastxml(&document, &expression),
        CONSUMING_RECORDS
    );
    (document, expression)
}

fn xpath_xrust_inputs(expression: &str) -> (RNode, XrustTransform<RNode>) {
    let source = crate::support::corpus::records(CONSUMING_RECORDS);
    let document = capabilities::parse_document_xrust(&source);
    let expression = capabilities::compile_xpath_xrust(expression);
    assert_eq!(
        capabilities::evaluate_xpath_xrust(&document, &expression),
        CONSUMING_RECORDS
    );
    (document, expression)
}

fn xpath_sxd_inputs(expression: &str) -> (Package, SxdXPath) {
    let source = crate::support::corpus::records(CONSUMING_RECORDS);
    let document = capabilities::parse_document_sxd(&source);
    let expression = capabilities::compile_xpath_sxd(expression);
    assert_eq!(
        capabilities::evaluate_xpath_sxd(&document, &expression),
        CONSUMING_RECORDS
    );
    (document, expression)
}

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XPATH_EXEMEL,
    register_case_compile_xpath_exemel,
    CAPABILITY_GROUP,
    "compile_xpath_exemel",
    [forward(work::XPATH_FORWARD), reverse(work::XPATH_REVERSE),],
    fn compile_xpath_exemel(expression: &str) -> bool {
        XPath::compile(black_box(expression)).is_ok()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XPATH_FASTXML,
    register_case_compile_xpath_fastxml,
    CAPABILITY_GROUP,
    "compile_xpath_fastxml",
    [forward(work::XPATH_FORWARD), reverse(work::XPATH_REVERSE),],
    fn compile_xpath_fastxml(expression: &str) -> bool {
        fastxml::xpath::parse_xpath(black_box(expression)).is_ok()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XPATH_XRUST,
    register_case_compile_xpath_xrust,
    CAPABILITY_GROUP,
    "compile_xpath_xrust",
    [forward(work::XPATH_FORWARD), reverse(work::XPATH_REVERSE),],
    fn compile_xpath_xrust(expression: &str) -> bool {
        xrust::parser::xpath::parse::<RNode>(black_box(expression), None, None).is_ok()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_COMPILE_XPATH_SXD,
    register_case_compile_xpath_sxd,
    CAPABILITY_GROUP,
    "compile_xpath_sxd",
    [forward(work::XPATH_FORWARD), reverse(work::XPATH_REVERSE),],
    fn compile_xpath_sxd(expression: &str) -> bool {
        SxdFactory::new().build(black_box(expression)).is_ok()
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_EVALUATE_XPATH_EXEMEL,
    register_case_evaluate_xpath_exemel,
    CAPABILITY_GROUP,
    "evaluate_xpath_exemel",
    [
        forward(xpath_exemel_inputs(work::XPATH_FORWARD)),
        reverse(xpath_exemel_inputs(work::XPATH_REVERSE)),
    ],
    fn evaluate_xpath_exemel(inputs: (Document, XPath)) -> u64 {
        let (document, expression) = inputs;
        work::xpath_exemel_precompiled(black_box(&expression), black_box(&document))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_EVALUATE_XPATH_FASTXML,
    register_case_evaluate_xpath_fastxml,
    CAPABILITY_GROUP,
    "evaluate_xpath_fastxml",
    [
        forward(xpath_fastxml_inputs(work::XPATH_FORWARD)),
        reverse(xpath_fastxml_inputs(work::XPATH_REVERSE)),
    ],
    fn evaluate_xpath_fastxml(inputs: (XmlDocument, FastXPath)) -> usize {
        let (document, expression) = inputs;
        capabilities::evaluate_xpath_fastxml(black_box(&document), black_box(&expression))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_EVALUATE_XPATH_XRUST,
    register_case_evaluate_xpath_xrust,
    CAPABILITY_GROUP,
    "evaluate_xpath_xrust",
    [
        forward(xpath_xrust_inputs(work::XPATH_FORWARD)),
        reverse(xpath_xrust_inputs(work::XPATH_REVERSE)),
    ],
    fn evaluate_xpath_xrust(inputs: (RNode, XrustTransform<RNode>)) -> usize {
        let (document, expression) = inputs;
        capabilities::evaluate_xpath_xrust(black_box(&document), black_box(&expression))
    }
);

consuming_benchmark!(
    CONSUMING_BENCH_EVALUATE_XPATH_SXD,
    register_case_evaluate_xpath_sxd,
    CAPABILITY_GROUP,
    "evaluate_xpath_sxd",
    [
        forward(xpath_sxd_inputs(work::XPATH_FORWARD)),
        reverse(xpath_sxd_inputs(work::XPATH_REVERSE)),
    ],
    fn evaluate_xpath_sxd(inputs: (Package, SxdXPath)) -> usize {
        let (document, expression) = inputs;
        capabilities::evaluate_xpath_sxd(black_box(&document), black_box(&expression))
    }
);

const CAPABILITY_GROUP: &str = "capabilities/consuming";

fn register_consuming(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group(CAPABILITY_GROUP);
    register_case_compile_xsd_exemel(&mut group);
    register_case_compile_xsd_fastxml(&mut group);
    register_case_validate_xsd_exemel(&mut group);
    register_case_validate_xsd_fastxml(&mut group);
    register_case_compile_xslt_exemel(&mut group);
    register_case_compile_xslt_xrust(&mut group);
    register_case_transform_xslt_exemel(&mut group);
    register_case_transform_xslt_xrust(&mut group);
    register_case_validate_dtd_exemel(&mut group);
    register_case_validate_dtd_oxixml(&mut group);
    register_case_compile_xpath_exemel(&mut group);
    register_case_compile_xpath_fastxml(&mut group);
    register_case_compile_xpath_xrust(&mut group);
    register_case_compile_xpath_sxd(&mut group);
    register_case_evaluate_xpath_exemel(&mut group);
    register_case_evaluate_xpath_fastxml(&mut group);
    register_case_evaluate_xpath_xrust(&mut group);
    register_case_evaluate_xpath_sxd(&mut group);
    group.finish();
}
