consuming_benchmark!(
    NUMBER,
    register_case_number,
    XSLT_GROUP,
    "number",
    [number(source()),],
    fn number(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(NUMBER_SHEET),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    NUMBER_LEVEL_SINGLE_SCALE,
    register_case_number_level_single_scale,
    XSLT_GROUP,
    "number_level_single_scale",
    [
        x1(compiled(NUMBER_SINGLE_SHEET, 200)),
        x3(compiled(NUMBER_SINGLE_SHEET, 700)),
        x10(compiled(NUMBER_SINGLE_SHEET, 2_000)),
    ],
    fn number_level_single_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    NUMBER_LEVEL_ANY_SCALE,
    register_case_number_level_any_scale,
    XSLT_GROUP,
    "number_level_any_scale",
    [
        x1(compiled(NUMBER_ANY_SHEET, 200)),
        x3(compiled(NUMBER_ANY_SHEET, 700)),
        x10(compiled(NUMBER_ANY_SHEET, 2_000)),
    ],
    fn number_level_any_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn run_explicit_number(inputs: (Stylesheet, Document)) -> u64 {
    run_explicit_number_with_options(inputs, &TransformationOptions::new())
}

fn run_explicit_number_with_options(
    inputs: (Stylesheet, Document),
    options: &TransformationOptions<'_>,
) -> u64 {
    let (sheet, src) = inputs;
    let result = sheet
        .collect_transform_with_options(black_box(&src), options)
        .unwrap()
        .into_output();
    black_box(output_checksum(&result))
}

consuming_benchmark!(
    EXPLICIT_SINGLE_SCALE,
    register_case_explicit_single_scale,
    XSLT_GROUP,
    "explicit_single_scale",
    [
        n200(compiled(NUMBER_EXPLICIT_SINGLE, 200)),
        n700(compiled(NUMBER_EXPLICIT_SINGLE, 700)),
        n2000(compiled(NUMBER_EXPLICIT_SINGLE, 2_000)),
    ],
    fn explicit_single_scale(inputs: (Stylesheet, Document)) -> u64 {
        run_explicit_number(inputs)
    }
);

consuming_benchmark!(
    EXPLICIT_ANY_SCALE,
    register_case_explicit_any_scale,
    XSLT_GROUP,
    "explicit_any_scale",
    [
        n200(compiled(NUMBER_EXPLICIT_ANY, 200)),
        n700(compiled(NUMBER_EXPLICIT_ANY, 700)),
        n2000(compiled(NUMBER_EXPLICIT_ANY, 2_000)),
    ],
    fn explicit_any_scale(inputs: (Stylesheet, Document)) -> u64 {
        run_explicit_number(inputs)
    }
);

consuming_benchmark!(
    EXPLICIT_DYNAMIC_CONTROL,
    register_case_explicit_dynamic_control,
    XSLT_GROUP,
    "explicit_dynamic_control",
    [n200(compiled(NUMBER_DYNAMIC, 200)),],
    fn explicit_dynamic_control(inputs: (Stylesheet, Document)) -> u64 {
        // This fixed, trusted predicate control exceeds the default work limit.
        run_explicit_number_with_options(inputs, &TransformationOptions::new().without_work_limit())
    }
);

consuming_benchmark!(
    EXPLICIT_DYNAMIC_SINGLE_CONTROL,
    register_case_explicit_dynamic_single_control,
    XSLT_GROUP,
    "explicit_dynamic_single_control",
    [n200(compiled(NUMBER_DYNAMIC_SINGLE, 200)),],
    fn explicit_dynamic_single_control(inputs: (Stylesheet, Document)) -> u64 {
        run_explicit_number_with_options(inputs, &TransformationOptions::new().without_work_limit())
    }
);

fn nested_number_inputs(depth: usize) -> (Stylesheet, Document) {
    let mut xml = String::from("<root>");
    for _ in 0..depth {
        xml.push_str("<branch>");
    }
    xml.push_str("<leaf/>");
    for _ in 0..depth {
        xml.push_str("<tail/></branch>");
    }
    xml.push_str("</root>");
    (
        Document::parse(StringEventReader::from_str(
            NUMBER_NESTED_SIBLING_SHEET,
        ))
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap(),
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap(),
    )
}

fn run_nested_number(inputs: (Stylesheet, Document)) -> usize {
    let (sheet, src) = inputs;
    sheet
        .collect_transform(black_box(&src))
        .unwrap()
        .into_output()
        .len()
}

consuming_benchmark!(
    NUMBER_NESTED_SIBLING_SCALE,
    register_case_number_nested_sibling_scale,
    XSLT_GROUP,
    "number_nested_sibling_scale",
    [
        d16(nested_number_inputs(16)),
        d32(nested_number_inputs(32)),
        d64(nested_number_inputs(64)),
    ],
    fn number_nested_sibling_scale(inputs: (Stylesheet, Document)) -> usize {
        run_nested_number(inputs)
    }
);

consuming_benchmark!(
    NUMBER_NESTED_SIBLING_ALLOCATIONS,
    register_case_number_nested_sibling_allocations,
    XSLT_GROUP,
    "number_nested_sibling_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 146_736),
            (DhatMetric::TotalBlocks, 465),
        ])
    ),
    [d64(nested_number_inputs(64)),],
    fn number_nested_sibling_allocations(inputs: (Stylesheet, Document)) -> usize {
        run_nested_number(inputs)
    }
);

fn alpha_label(mut value: usize) -> String {
    let mut label = String::new();
    loop {
        label.push(char::from(b'a' + u8::try_from(value % 26).unwrap()));
        value /= 26;
        if value == 0 {
            break;
        }
    }
    label
}

fn format_number_inputs(sheet: &str, n: usize) -> (Stylesheet, Document) {
    let mut xml = String::from("<root>");
    for i in 0..n {
        let _ = write!(
            xml,
            r#"<item picture="row-{}: #,##0.00">{}</item>"#,
            alpha_label(i),
            i * 1_000 + 25
        );
    }
    xml.push_str("</root>");
    (
        Document::parse(StringEventReader::from_str(sheet))
            .map_err(CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap(),
    )
}

fn run_format_number(inputs: (Stylesheet, Document)) -> u64 {
    let (sheet, src) = inputs;
    let output = sheet
        .collect_transform(black_box(&src))
        .unwrap()
        .into_output();
    black_box(output_checksum(&output))
}

consuming_benchmark!(
    FORMAT_NUMBER_SHARED_SCALE,
    register_case_format_number_shared_scale,
    XSLT_GROUP,
    "format_number_shared_scale",
    [
        x200(format_number_inputs(FORMAT_NUMBER_SHARED_SHEET, 200)),
        x2000(format_number_inputs(FORMAT_NUMBER_SHARED_SHEET, 2_000)),
        x20000(format_number_inputs(FORMAT_NUMBER_SHARED_SHEET, 20_000)),
    ],
    fn format_number_shared_scale(inputs: (Stylesheet, Document)) -> u64 {
        run_format_number(inputs)
    }
);

consuming_benchmark!(
    FORMAT_NUMBER_VARIED_SCALE,
    register_case_format_number_varied_scale,
    XSLT_GROUP,
    "format_number_varied_scale",
    [
        x200(format_number_inputs(FORMAT_NUMBER_VARIED_SHEET, 200)),
        x2000(format_number_inputs(FORMAT_NUMBER_VARIED_SHEET, 2_000)),
        x20000(format_number_inputs(FORMAT_NUMBER_VARIED_SHEET, 20_000)),
    ],
    fn format_number_varied_scale(inputs: (Stylesheet, Document)) -> u64 {
        run_format_number(inputs)
    }
);

consuming_benchmark!(
    FORMAT_NUMBER_SHARED_ALLOCATIONS,
    register_case_format_number_shared_allocations,
    XSLT_GROUP,
    "format_number_shared_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 432_086),
            (DhatMetric::TotalBlocks, 2_761),
        ])
    ),
    [x200(format_number_inputs(FORMAT_NUMBER_SHARED_SHEET, 200)),],
    fn format_number_shared_allocations(inputs: (Stylesheet, Document)) -> u64 {
        run_format_number(inputs)
    }
);

consuming_benchmark!(
    FORMAT_NUMBER_VARIED_ALLOCATIONS,
    register_case_format_number_varied_allocations,
    XSLT_GROUP,
    "format_number_varied_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 519_628),
            (DhatMetric::TotalBlocks, 5_562),
        ])
    ),
    [x200(format_number_inputs(FORMAT_NUMBER_VARIED_SHEET, 200)),],
    fn format_number_varied_allocations(inputs: (Stylesheet, Document)) -> u64 {
        run_format_number(inputs)
    }
);
