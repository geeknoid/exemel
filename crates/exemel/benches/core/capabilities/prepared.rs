const PREPARED_RECORDS: usize = 200;

fn xsd(c: &mut Criterion) {
    let (schema_text, instance) = work::schema_corpus_n(PREPARED_RECORDS);
    let exemel = Document::parse(
        StringEventReader::from_str(&schema_text),
    )
    .map_err(exemel::xsd::CompilationError::from)
    .and_then(Schema::compile)
    .map(|step| match step {
        CompilationStep::Complete(schema) => schema,
        CompilationStep::Document(_) => {
            panic!("benchmark schema has no references")
        }
    })
    .unwrap();
    let fastxml = capabilities::compile_xsd_fastxml(&schema_text);
    assert!(work::validate_exemel_precompiled(&exemel, &instance));
    assert!(capabilities::validate_xsd_fastxml(&fastxml, &instance));

    let mut group = c.benchmark_group("capabilities/prepared/xsd");
    group.bench_with_input(
        BenchmarkId::new("exemel", "validate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xsd_exemel((&exemel, &instance)));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("fastxml", "validate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xsd_fastxml((&fastxml, &instance)));
        },
    );
    group.finish();
}

fn xslt(c: &mut Criterion) {
    let (stylesheet_text, source) = work::xslt_corpus_n(PREPARED_RECORDS);
    let exemel = Document::parse(
        StringEventReader::from_str(&stylesheet_text),
    )
    .map_err(exemel::xslt::CompilationError::from)
    .and_then(|document| Stylesheet::compile(document)?.into_result())
    .unwrap();
    let xrust = capabilities::compile_xslt_xrust(&stylesheet_text);
    let exemel_output = work::transform_exemel_output(&exemel, &source);
    let xrust_output = capabilities::transform_xslt_xrust_output(&xrust, &source);
    assert_eq!(exemel_output.matches("<row").count(), PREPARED_RECORDS);
    assert_eq!(xrust_output.matches("<row").count(), PREPARED_RECORDS);

    let mut group = c.benchmark_group("capabilities/prepared/xslt");
    group.bench_with_input(
        BenchmarkId::new("exemel", "transform/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xslt_exemel((&exemel, &source)));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("xrust", "transform/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xslt_xrust((&xrust, &source)));
        },
    );
    group.finish();
}

fn dtd(c: &mut Criterion) {
    let document = work::dtd_corpus(PREPARED_RECORDS, 16);
    assert!(work::validate_dtd_exemel(&document));
    assert!(capabilities::validate_dtd_oxixml(&document));

    let mut group = c.benchmark_group("capabilities/prepared/dtd");
    group.bench_with_input(
        BenchmarkId::new("exemel", "validate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_dtd_exemel(&document));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("oxixml-dtd", "validate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_dtd_oxixml_dtd(&document));
        },
    );
    group.finish();
}

fn xpath(c: &mut Criterion) {
    let source = crate::support::corpus::records(PREPARED_RECORDS);
    let exemel_document = Document::parse(
        StringEventReader::from_str(&source),
    )
    .unwrap();
    let exemel_xpath = work::compile_xpath_exemel();
    let fastxml_document = capabilities::parse_document_fastxml(&source);
    let fastxml_xpath = capabilities::parse_xpath_fastxml(work::XPATH_FORWARD);
    let xrust_document = capabilities::parse_document_xrust(&source);
    let xrust_xpath = capabilities::compile_xpath_xrust(work::XPATH_FORWARD);
    let sxd_document = capabilities::parse_document_sxd(&source);
    let sxd_xpath = capabilities::compile_xpath_sxd(work::XPATH_FORWARD);

    let expected = usize::try_from(work::xpath_exemel_precompiled(
        &exemel_xpath,
        &exemel_document,
    ))
    .unwrap();
    assert_eq!(
        capabilities::evaluate_xpath_fastxml(&fastxml_document, &fastxml_xpath),
        expected
    );
    assert_eq!(
        capabilities::evaluate_xpath_xrust(&xrust_document, &xrust_xpath),
        expected
    );
    assert_eq!(
        capabilities::evaluate_xpath_sxd(&sxd_document, &sxd_xpath),
        expected
    );

    let mut group = c.benchmark_group("capabilities/prepared/xpath");
    group.bench_with_input(
        BenchmarkId::new("exemel", "evaluate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xpath_exemel((&exemel_document, &exemel_xpath)));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("fastxml", "evaluate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xpath_fastxml((&fastxml_document, &fastxml_xpath)));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("xrust", "evaluate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xpath_xrust((&xrust_document, &xrust_xpath)));
        },
    );
    group.bench_with_input(
        BenchmarkId::new("sxd-xpath", "evaluate/default"),
        &(),
        |b, ()| {
            b.iter(|| bench_xpath_sxd_xpath((&sxd_document, &sxd_xpath)));
        },
    );
    group.finish();
}

// Native cases borrow prepared inputs for the lifetime of the short-lived benchmark process.
fn fixture<T: 'static>(input: T) -> &'static T {
    Box::leak(Box::new(input))
}

#[metabench::benchmark(
    PREPARED_BENCH_XSD_EXEMEL,
    "capabilities/prepared/xsd",
    "exemel/validate"
)]
#[bench::default({ let pair = fixture({ let (text, instance) = work::schema_corpus_n(PREPARED_RECORDS); (exemel::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str(&text)).map_err(exemel::xsd::CompilationError::from).and_then(Schema::compile).map(|step| match step {
            exemel::compile::CompilationStep::Complete(schema) => schema,
            exemel::compile::CompilationStep::Document(_) => panic!("benchmark schema has no references"),
        }).unwrap(), instance) }); (&pair.0, pair.1.as_str()) })]
fn bench_xsd_exemel(input: (&Schema, &str)) -> bool {
    black_box(work::validate_exemel_precompiled(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XSD_FASTXML,
    "capabilities/prepared/xsd",
    "fastxml/validate"
)]
#[bench::default({ let pair = fixture({ let (text, instance) = work::schema_corpus_n(PREPARED_RECORDS); (capabilities::compile_xsd_fastxml(&text), instance) }); (&pair.0, pair.1.as_str()) })]
fn bench_xsd_fastxml(input: (&Arc<FastSchema>, &str)) -> bool {
    black_box(capabilities::validate_xsd_fastxml(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XSLT_EXEMEL,
    "capabilities/prepared/xslt",
    "exemel/transform"
)]
#[bench::default({ let pair = fixture({ let (text, source) = work::xslt_corpus_n(PREPARED_RECORDS); (exemel::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str(&text)).map_err(exemel::xslt::CompilationError::from).and_then(|document| Stylesheet::compile(document)?.into_result()).unwrap(), source) }); (&pair.0, pair.1.as_str()) })]
fn bench_xslt_exemel(input: (&Stylesheet, &str)) -> u64 {
    black_box(work::transform_exemel_precompiled(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XSLT_XRUST,
    "capabilities/prepared/xslt",
    "xrust/transform"
)]
#[bench::default({ let pair = fixture({ let (text, source) = work::xslt_corpus_n(PREPARED_RECORDS); (capabilities::compile_xslt_xrust(&text), source) }); (&pair.0, pair.1.as_str()) })]
fn bench_xslt_xrust(input: (&XrustContext<RNode>, &str)) -> usize {
    black_box(capabilities::transform_xslt_xrust(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_DTD_EXEMEL,
    "capabilities/prepared/dtd",
    "exemel/validate"
)]
#[bench::default(fixture(work::dtd_corpus(PREPARED_RECORDS, 16)).as_str())]
fn bench_dtd_exemel(input: &str) -> bool {
    black_box(work::validate_dtd_exemel(black_box(input)))
}

#[metabench::benchmark(
    PREPARED_BENCH_DTD_OXIXML_DTD,
    "capabilities/prepared/dtd",
    "oxixml-dtd/validate"
)]
#[bench::default(fixture(work::dtd_corpus(PREPARED_RECORDS, 16)).as_str())]
fn bench_dtd_oxixml_dtd(input: &str) -> bool {
    black_box(capabilities::validate_dtd_oxixml(black_box(input)))
}

#[metabench::benchmark(
    PREPARED_BENCH_XPATH_EXEMEL,
    "capabilities/prepared/xpath",
    "exemel/evaluate"
)]
#[bench::default({ let pair = fixture({ let source = crate::support::corpus::records(PREPARED_RECORDS); (exemel::dom::Document::parse(exemel::stream::adapters::StringEventReader::from_str(&source)).unwrap(), work::compile_xpath_exemel()) }); (&pair.0, &pair.1) })]
fn bench_xpath_exemel(input: (&Document, &XPath)) -> u64 {
    black_box(work::xpath_exemel_precompiled(
        black_box(input.1),
        black_box(input.0),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XPATH_FASTXML,
    "capabilities/prepared/xpath",
    "fastxml/evaluate"
)]
#[bench::default({ let pair = fixture({ let source = crate::support::corpus::records(PREPARED_RECORDS); (capabilities::parse_document_fastxml(&source), capabilities::parse_xpath_fastxml(work::XPATH_FORWARD)) }); (&pair.0, &pair.1) })]
fn bench_xpath_fastxml(input: (&XmlDocument, &FastXPath)) -> usize {
    black_box(capabilities::evaluate_xpath_fastxml(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XPATH_XRUST,
    "capabilities/prepared/xpath",
    "xrust/evaluate"
)]
#[bench::default({ let pair = fixture({ let source = crate::support::corpus::records(PREPARED_RECORDS); (capabilities::parse_document_xrust(&source), capabilities::compile_xpath_xrust(work::XPATH_FORWARD)) }); (&pair.0, &pair.1) })]
fn bench_xpath_xrust(input: (&RNode, &XrustTransform<RNode>)) -> usize {
    black_box(capabilities::evaluate_xpath_xrust(
        black_box(input.0),
        black_box(input.1),
    ))
}

#[metabench::benchmark(
    PREPARED_BENCH_XPATH_SXD_XPATH,
    "capabilities/prepared/xpath",
    "sxd-xpath/evaluate"
)]
#[bench::default({ let pair = fixture({ let source = crate::support::corpus::records(PREPARED_RECORDS); (capabilities::parse_document_sxd(&source), capabilities::compile_xpath_sxd(work::XPATH_FORWARD)) }); (&pair.0, &pair.1) })]
fn bench_xpath_sxd_xpath(input: (&Package, &SxdXPath)) -> usize {
    black_box(capabilities::evaluate_xpath_sxd(
        black_box(input.0),
        black_box(input.1),
    ))
}

fn register_prepared(c: &mut Criterion) {
    xsd(c);
    xslt(c);
    dtd(c);
    xpath(c);
}
