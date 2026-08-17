fn dispatch_source() -> Document {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let mut s = String::from("<root>");
    for i in 0..200 {
        let n = names[i % names.len()];
        s.push_str(&format!("<{n}>{i}</{n}>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    DISPATCH,
    register_case_dispatch,
    XSLT_GROUP,
    "dispatch",
    [dispatch((compile_sheet(DISPATCH_SHEET), dispatch_source())),],
    fn dispatch(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

consuming_benchmark!(
    NAMED_TEMPLATE_RECURSION,
    register_case_named_template_recursion,
    XSLT_GROUP,
    "named_template_recursion",
    [recurse(source()),],
    fn named_template_recursion(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(RECURSE_SHEET),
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

fn mode_source() -> Document {
    let s = interpreter_fixtures::mode_xml(200);
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

consuming_benchmark!(
    APPLY_TEMPLATES_MODES,
    register_case_apply_templates_modes,
    XSLT_GROUP,
    "apply_templates_modes",
    [modes(mode_source()),],
    fn apply_templates_modes(src: Document) -> usize {
        let sheet = Document::parse(
            StringEventReader::from_str(MODE_SHEET),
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

// --- Size-scaling variants --------------------------------------------------------------------

/// A stylesheet with `n` name-matched templates (the `DISPATCH_SHEET` shape, scaled), for
/// stylesheet-size / template-count scaling of the compile (parse) phase.
fn dispatch_sheet_n(n: usize) -> String {
    dispatch_fixtures::dispatch_sheet(n)
}

// Execution-only dispatch as the template count crosses the lazy-name threshold of 8.
fn dispatch_ladder_inputs(templates: usize) -> (Stylesheet, Document) {
    let mut s = String::from("<root>");
    for i in 0..200 {
        let name = i % templates;
        write!(s, "<t{name}>{i}</t{name}>").unwrap();
    }
    s.push_str("</root>");
    (
        compile_sheet(&dispatch_sheet_n(templates)),
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
}

consuming_benchmark!(
    DISPATCH_TEMPLATE_SCALE,
    register_case_dispatch_template_scale,
    XSLT_GROUP,
    "dispatch_template_scale",
    [
        t4(dispatch_ladder_inputs(4)),
        t7(dispatch_ladder_inputs(7)),
        t8(dispatch_ladder_inputs(8)),
        t9(dispatch_ladder_inputs(9)),
        t64(dispatch_ladder_inputs(64)),
        t200(dispatch_ladder_inputs(200)),
    ],
    fn dispatch_template_scale(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);

// Mixed content with no `text()` rule, so every text node takes the built-in text rule and
// `b`/`i` take the built-in element rule.
const BUILTIN_TEXT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:apply-templates select="/root/p"/></out></xsl:template>
  <xsl:template match="p"><p><xsl:apply-templates/></p></xsl:template>
</xsl:stylesheet>"#;

fn builtin_text_inputs(elements: usize) -> (Stylesheet, Document) {
    let mut s = String::from("<root>");
    for i in 0..elements {
        write!(
            s,
            "<p>lead {i} <b>bold {i}</b> middle <i>italic</i> tail {i}</p>"
        )
        .unwrap();
    }
    s.push_str("</root>");
    (
        compile_sheet(BUILTIN_TEXT_SHEET),
        Document::parse(StringEventReader::from_str(&s))
            .unwrap(),
    )
}

consuming_benchmark!(
    BUILTIN_TEXT_RULE,
    register_case_builtin_text_rule,
    XSLT_GROUP,
    "builtin_text_rule",
    gungraun_config = workload_heap_config(),
    [mixed_500(builtin_text_inputs(500)),],
    fn builtin_text_rule(inputs: (Stylesheet, Document)) -> usize {
        let (sheet, src) = inputs;
        sheet
            .collect_transform(black_box(&src))
            .unwrap()
            .into_output()
            .len()
    }
);
