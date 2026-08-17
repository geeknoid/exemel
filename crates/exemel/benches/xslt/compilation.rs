// --- Compile-phase vs execute-phase split --------------------------------------------------------
//
// Every bench above measures parse + transform together. These two isolate the phases: `parse_only`
// parses and compiles the stylesheet alone (the corpus source document is never built or walked), and
// `transform_execute_only` pre-parses the stylesheet in the input-builder helper (outside the
// measured region) so only `Stylesheet::transform` is charged.

consuming_benchmark!(
    PARSE_ONLY,
    register_case_parse_only,
    XSLT_GROUP,
    "xml_parse_and_compile",
    [parse(SHEET),],
    fn parse_only(xml: &str) -> Stylesheet {
        let sheet = Document::parse(
            StringEventReader::from_str(black_box(xml)),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        black_box(sheet)
    }
);

// Stylesheet-size / template-count scaling of the parse (compile) phase: 1x / 10x / 100x templates.
consuming_benchmark!(
    PARSE_SCALE,
    register_case_parse_scale,
    XSLT_GROUP,
    "xml_parse_and_compile_scale",
    [
        x1(dispatch_sheet_n(2)),
        x10(dispatch_sheet_n(20)),
        x100(dispatch_sheet_n(200)),
    ],
    fn parse_scale(xml: String) -> Stylesheet {
        let sheet = Document::parse(
            StringEventReader::from_str(black_box(&xml)),
        )
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap();
        black_box(sheet)
    }
);

fn compiled(sheet: &str, n: usize) -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(sheet))
            .map_err(CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        scale_source(n),
    )
}
