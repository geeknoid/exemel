fn compile_sheet(sheet: &str) -> Stylesheet {
    Document::parse(StringEventReader::from_str(sheet))
        .map_err(CompilationError::from)
        .and_then(|document| Stylesheet::compile(document)?.into_result())
        .unwrap()
}

fn source() -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str(&format!("<item>{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    TRANSFORM,
    register_case_transform,
    XSLT_GROUP,
    "transform",
    [transform(source()),],
    fn transform(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(SHEET),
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

fn if_source() -> Document {
    let mut s = String::from("<root>");
    for i in 0..200 {
        s.push_str(&format!("<item id=\"{i}\">"));
        for j in 0..40 {
            s.push_str(&format!("<note>{j}</note>"));
        }
        s.push_str("</item>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    IF_EXISTENCE,
    register_case_if_existence,
    XSLT_GROUP,
    "if_existence",
    [if_existence((compile_sheet(IF_SHEET), if_source())),],
    fn if_existence(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

fn prebuilt_transform_inputs() -> (Stylesheet, Document) {
    (
        Document::parse(StringEventReader::from_str(SHEET))
            .map_err(CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        source(),
    )
}

consuming_benchmark!(
    TRANSFORM_EXECUTE_ONLY,
    register_case_transform_execute_only,
    XSLT_GROUP,
    "transform_execute_only",
    [execute(prebuilt_transform_inputs()),],
    fn transform_execute_only(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    CHOOSE,
    register_case_choose,
    XSLT_GROUP,
    "choose",
    [choose(sort_source()),],
    fn choose(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(CHOOSE_SHEET),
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
    EXSLT_FUNCTION,
    register_case_exslt_function,
    XSLT_GROUP,
    "exslt_function",
    [exslt_math(sort_source()),],
    fn exslt_function(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(EXSLT_SHEET),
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

// Transform-execution size scaling: the same `for-each` shape (`SHEET`/`source`) at 1x / 10x / 100x
// input-element counts, stylesheet pre-parsed outside the measured region.
fn transform_scale_inputs(n: usize) -> (Stylesheet, Document) {
    let mut s = String::from("<root>");
    for i in 0..n {
        s.push_str(&format!("<item>{i}</item>"));
    }
    s.push_str("</root>");
    (
        Document::parse(StringEventReader::from_str(SHEET))
            .map_err(CompilationError::from)
            .and_then(|document| Stylesheet::compile(document)?.into_result())
            .unwrap(),
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
}

consuming_benchmark!(
    TRANSFORM_SCALE,
    register_case_transform_scale,
    XSLT_GROUP,
    "transform_scale",
    [
        x1(transform_scale_inputs(200)),
        x10(transform_scale_inputs(2_000)),
        x100(transform_scale_inputs(20_000)),
    ],
    fn transform_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

// --- Global variables, result-tree fragments, and `level="any"` -------------------------------
//
// Three shapes the rest of this suite never reaches, each isolating one suspected cost. All three
// use the same `<root><item>` corpus so their figures are comparable with `transform_scale`.

fn scale_source(n: usize) -> Document {
    let mut s = String::from("<root>");
    for i in 0..n {
        let _ = write!(s, "<item>{i}</item>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn transform_many_inputs() -> (Stylesheet, Vec<Document>) {
    dispatch_fixtures::many_inputs(TRANSFORM_MANY_TEMPLATES, TRANSFORM_MANY_DOCS)
}

consuming_benchmark!(
    TRANSFORM_MANY,
    register_case_transform_many,
    XSLT_GROUP,
    "transform_many",
    [transform_many(transform_many_inputs()),],
    fn transform_many(inputs: (Stylesheet, Vec<Document>)) -> usize {
        let (sheet, docs) = inputs;
        // Compilation already happened in the setup arg above (unmeasured); only these N `transform`
        // calls are charged. Aggregate every result's length so no call can be hoisted or elided.
        let mut total = 0usize;
        for doc in docs {
            total += sheet
                .collect_transform(black_box(&doc))
                .unwrap()
                .into_output()
                .len();
        }
        assert!(total > 0);
        total
    }
);

fn whitespace_depth_inputs(depth: usize) -> (Stylesheet, Document) {
    let mut xml = String::from("<root>\n");
    let mut scopes = Vec::with_capacity(depth);
    let mut preserve = false;
    let mut expected = 0;
    for level in 0..depth {
        xml.push_str("<n");
        match level % 16 {
            0 => {
                xml.push_str(r#" xml:space="preserve""#);
                preserve = true;
            }
            8 => {
                xml.push_str(r#" xml:space="default""#);
                preserve = false;
            }
            _ => {}
        }
        xml.push_str(">\n");
        scopes.push(preserve);
        expected += usize::from(preserve);
    }
    for level in (0..depth).rev() {
        xml.push_str("</n>\n");
        let parent_preserves = level.checked_sub(1).is_some_and(|parent| scopes[parent]);
        expected += usize::from(parent_preserves);
    }
    xml.push_str("</root>");

    let sheet = Document::parse(
        StringEventReader::from_str(WHITESPACE_DEPTH_SHEET),
    )
    .map_err(CompilationError::from)
    .and_then(|document| Stylesheet::compile(document)?.into_result())
    .unwrap();
    let doc =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    assert_eq!(
        sheet.collect_transform(&doc).unwrap().into_output(),
        expected.to_string()
    );
    (sheet, doc)
}

consuming_benchmark!(
    WHITESPACE_STRIP_DEPTH,
    register_case_whitespace_strip_depth,
    XSLT_GROUP,
    "whitespace_strip_depth",
    [
        d16(whitespace_depth_inputs(16)),
        d32(whitespace_depth_inputs(32)),
        d64(whitespace_depth_inputs(64)),
    ],
    fn whitespace_strip_depth(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        black_box(
            sheet
                .collect_transform(black_box(&src))
                .unwrap()
                .into_output()
                .parse::<usize>()
                .unwrap(),
        )
    }
);
