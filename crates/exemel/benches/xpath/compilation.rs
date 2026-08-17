/// Compile `expr` against `document` outside the measured region, so the benched function
/// measures *only* evaluation (`XPath::select_nodes`), never parsing/compilation.
fn precompiled(document: Document, expr: &str) -> (Document, XPath) {
    let xp = XPath::compile(expr).unwrap();
    (document, xp)
}

// ---- Compile-only: expression parsing + AST-optimization cost, with no document/evaluation. ----
consuming_benchmark!(
    COMPILE_SHAPES,
    register_case_compile_shapes,
    XPATH_GROUP,
    "compile_shapes",
    [
        simple_path("//item"),
        predicate_chain("//item[@a='1'][@b='2'][@c='3']"),
        axis_heavy("//note/ancestor::item/following-sibling::item[position() > 1]"),
        function_heavy("sum(//note) + count(//item) + string-length(name(//item[1]))"),
        union_expr("//note | //item | //*"),
    ],
    fn compile_shapes(expr: &str) -> usize {
        let xp = XPath::compile(black_box(expr)).unwrap();
        black_box(xp);
        1
    }
);

consuming_benchmark!(
    COMPILE_DESCENDANT_CHAIN,
    register_case_compile_descendant_chain,
    XPATH_GROUP,
    "compile_descendant_chain",
    [
        x16(descendant_chain(16)),
        x128(descendant_chain(128)),
        x1024(descendant_chain(1_024)),
    ],
    fn compile_descendant_chain(expr: String) -> XPath {
        black_box(XPath::compile(black_box(expr.as_str())).unwrap())
    }
);

// End-to-end compile + evaluate over the primary corpus, kept as the whole-pipeline reference
// point alongside the compile-only and evaluate-only splits above.
consuming_benchmark!(
    COMPILE_AND_EVALUATE,
    register_case_compile_and_evaluate,
    XPATH_GROUP,
    "compile_and_evaluate",
    [eval(doc()),],
    fn compile_and_evaluate(document: Document) -> usize {
        select_len(black_box(&document), "//item")
    }
);
