fn long_unicode_attribute(expr: &str) -> (Document, XPath) {
    let mut value = String::from("開始");
    for _ in 0..2048 {
        value.push_str("日😀é");
    }
    value.push_str("分割");
    for _ in 0..2048 {
        value.push_str("語🦀ß");
    }
    value.push_str("終了");
    precompiled(
        Document::parse(StringEventReader::from_str(
            &(format!(r#"<root value="{value}"/>"#)),
        ))
        .unwrap(),
        expr,
    )
}

// String function family: `concat`/`translate`/`string-length` pipeline over document text.
consuming_benchmark!(
    FUNCTION_STRING_EVAL,
    register_case_function_string_eval,
    XPATH_GROUP,
    "function_string_eval",
    [pipeline(precompiled(
        doc(),
        "string-length(translate(concat(name(/root/item[1]), '-x'), 'aeiou', 'AEIOU'))"
    )),],
    fn function_string_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_number(&document) as usize
    }
);

consuming_benchmark!(
    TRANSLATE_MAPPING_EVAL,
    register_case_translate_mapping_eval,
    XPATH_GROUP,
    "translate_mapping_eval",
    [
        short_text_short_map(translation_fixture(64, 5)),
        short_text_long_map(translation_fixture(64, 96)),
        long_text_short_map(translation_fixture(4096, 5)),
        long_text_long_map(translation_fixture(4096, 96)),
    ],
    fn translate_mapping_eval(input: (Document, XPath, usize)) -> usize {
        let (document, xpath, expected_len) = input;
        let length = xpath
            .evaluate(black_box(&document).root().as_node())
            .unwrap()
            .into_string(&document)
            .len();
        assert_eq!(length, expected_len);
        length
    }
);

prepared_benchmark!(
    DISTINCT_VALUES,
    register_case_distinct_values,
    XPATH_GROUP,
    "distinct_values",
    gungraun_config = benchmarks::heap_config(),
    [
        short_64_one(distinct_fixture(64, 8, 1)),
        short_64_eight(distinct_fixture(64, 8, 8)),
        short_64_unique(distinct_fixture(64, 8, 64)),
        long_64_one(distinct_fixture(64, 256, 1)),
        long_64_eight(distinct_fixture(64, 256, 8)),
        long_64_unique(distinct_fixture(64, 256, 64)),
        short_4096_one(distinct_fixture(4096, 8, 1)),
        short_4096_eight(distinct_fixture(4096, 8, 8)),
        short_4096_unique(distinct_fixture(4096, 8, 4096)),
        long_4096_one(distinct_fixture(4096, 256, 1)),
        long_4096_eight(distinct_fixture(4096, 256, 8)),
        long_4096_unique(distinct_fixture(4096, 256, 4096)),
    ],
    fn distinct_values(input: &(Document, XPath)) -> Value {
        input
            .1
            .evaluate(black_box(&input.0).root().as_node())
            .unwrap()
    }
);

prepared_benchmark!(
    TRANSLATE_COMPILE,
    register_case_translate_compile,
    XPATH_GROUP,
    "translate_compile",
    gungraun_config = benchmarks::heap_config(),
    [
        dense(translation_expr(&translation_alphabet(false), false)),
        sparse(translation_expr(&translation_alphabet(true), false)),
        dynamic(translation_expr("", true)),
    ],
    fn translate_compile(expr: &String) -> XPath {
        XPath::compile(black_box(expr.as_str())).unwrap()
    }
);

struct TranslationRecords {
    doc: Document,
    xp: XPath,
    context: Context,
}

impl TranslationRecords {
    fn new(sparse: bool, dynamic: bool, count: usize) -> Self {
        let from = translation_alphabet(sparse);
        let chars: Vec<_> = from.chars().collect();
        let text: String = [
            chars[0], chars[1], chars[0], chars[32], chars[63], '!', chars[31], chars[2],
        ]
        .into_iter()
        .collect();
        let records = format!(r#"<item value="{text}"/>"#).repeat(count);
        let doc = Document::parse(StringEventReader::from_str(&format!(
            "<root>{records}</root>"
        )))
        .unwrap();
        let xp = XPath::compile(translation_expr(&from, dynamic)).unwrap();
        let context = Context::new()
            .with_variable("from", Value::Str(from))
            .with_variable("to", Value::Str(TRANSLATE_TO.into()));
        let input = Self { doc, xp, context };
        assert_eq!(input.run(|text| assert_eq!(text, "ABA!fC")), count * 6);
        input
    }

    fn run(&self, check: impl Fn(&str)) -> usize {
        let mut bytes = 0;
        for item in self
            .doc
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
        {
            let text = self
                .xp
                .evaluate_string_with(item.as_node(), &self.context)
                .unwrap();
            check(&text);
            bytes += black_box(text).len();
        }
        bytes
    }
}

prepared_benchmark!(
    TRANSLATE_RECORDS,
    register_case_translate_records,
    XPATH_GROUP,
    "translate_records",
    gungraun_config = benchmarks::heap_config(),
    [
        dense_literal_1(TranslationRecords::new(false, false, 1)),
        dense_dynamic_1(TranslationRecords::new(false, true, 1)),
        sparse_literal_1(TranslationRecords::new(true, false, 1)),
        sparse_dynamic_1(TranslationRecords::new(true, true, 1)),
        dense_literal_1024(TranslationRecords::new(false, false, 1024)),
        dense_dynamic_1024(TranslationRecords::new(false, true, 1024)),
        sparse_literal_1024(TranslationRecords::new(true, false, 1024)),
        sparse_dynamic_1024(TranslationRecords::new(true, true, 1024)),
    ],
    fn translate_records(input: &TranslationRecords) -> usize {
        black_box(input).run(|_| {})
    }
);

// Each subject is a long Unicode attribute value, so argument coercion can borrow directly from
// the document and the function's codepoint/search work dominates the measured evaluation.
consuming_benchmark!(
    STRING_SEARCH_EVAL,
    register_case_string_search_eval,
    XPATH_GROUP,
    "string_search_eval",
    [
        starts_with(long_unicode_attribute(
            "starts-with(/root/@value, '開始日😀é')"
        )),
        contains(long_unicode_attribute(
            "contains(/root/@value, 'é分割語🦀')"
        )),
        ends_with(long_unicode_attribute(
            "ends-with(/root/@value, '語🦀ß終了')"
        )),
    ],
    fn string_search_eval(input: (Document, XPath)) -> bool {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_boolean()
    }
);

consuming_benchmark!(
    STRING_SLICE_EVAL,
    register_case_string_slice_eval,
    XPATH_GROUP,
    "string_slice_eval",
    [
        substring_before(long_unicode_attribute(
            "substring-before(/root/@value, '分割')"
        )),
        substring_after(long_unicode_attribute(
            "substring-after(/root/@value, '分割')"
        )),
        substring_two_args(long_unicode_attribute("substring(/root/@value, 4097)")),
        substring_three_args(long_unicode_attribute(
            "substring(/root/@value, 3073, 6144)"
        )),
    ],
    fn string_slice_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .into_string(&document)
            .len()
    }
);

/// A document with two sibling sets of equal size, so `//a/x = //b/x` compares every member of one
/// against every member of the other.
fn two_sets_doc(n: usize) -> Document {
    let mut s = String::from("<root><a>");
    for i in 0..n {
        s.push_str(&format!("<x>v{i}</x>"));
    }
    s.push_str("</a><b>");
    for i in 0..n {
        s.push_str(&format!("<x>w{i}</x>"));
    }
    s.push_str("</b></root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Node-set-to-node-set `=`: the nested loop that asks for a string value per node of the inner set
// per node of the outer set, and drops each one immediately. This is the shape that distinguishes
// a borrowed string value from one allocated per call, and it is quadratic in the set size by
// definition, so the per-comparison cost is what the sizes are here to expose. No match, so
// neither side can short-circuit.
consuming_benchmark!(
    NODESET_EQ_NODESET,
    register_case_nodeset_eq_nodeset,
    XPATH_GROUP,
    "nodeset_eq_nodeset",
    [
        x1(precompiled(two_sets_doc(50), "//a/x = //b/x")),
        x4(precompiled(two_sets_doc(100), "//a/x = //b/x")),
    ],
    fn nodeset_eq_nodeset(input: (Document, XPath)) -> bool {
        let (document, xp) = input;
        xp.evaluate(black_box(&document).root().as_node())
            .unwrap()
            .to_boolean()
    }
);

consuming_benchmark!(
    DATA_SIZE_SCALE,
    register_case_data_size_scale,
    XPATH_GROUP,
    "data_size_scale",
    [
        nodes_x1(sequence_function("data", true, 1)),
        nodes_x16(sequence_function("data", true, 16)),
        nodes_x1024(sequence_function("data", true, 1_024)),
        scalars_x1(sequence_function("data", false, 1)),
        scalars_x16(sequence_function("data", false, 16)),
        scalars_x1024(sequence_function("data", false, 1_024)),
    ],
    fn data_size_scale(input: (Document, XPath)) -> usize {
        let (document, xpath) = input;
        let value = black_box(
            xpath
                .evaluate(black_box(&document).root().as_node())
                .unwrap(),
        );
        value_cardinality(&value)
    }
);

consuming_benchmark!(
    STRING_JOIN_SIZE_SCALE,
    register_case_string_join_size_scale,
    XPATH_GROUP,
    "string_join_size_scale",
    [
        nodes_x1(sequence_function("string-join", true, 1)),
        nodes_x16(sequence_function("string-join", true, 16)),
        nodes_x1024(sequence_function("string-join", true, 1_024)),
        scalars_x1(sequence_function("string-join", false, 1)),
        scalars_x16(sequence_function("string-join", false, 16)),
        scalars_x1024(sequence_function("string-join", false, 1_024)),
    ],
    fn string_join_size_scale(input: (Document, XPath)) -> usize {
        let (document, xpath) = input;
        black_box(
            xpath
                .evaluate(black_box(&document).root().as_node())
                .unwrap()
                .into_string(&document),
        )
        .len()
    }
);

consuming_benchmark!(
    DATA_ALLOCATIONS,
    register_case_data_allocations,
    XPATH_GROUP,
    "data_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 133_108),
            (DhatMetric::TotalBlocks, 2_060),
        ])
    ),
    [x1024(sequence_function_pair("data", 1_024)),],
    fn data_allocations(input: (Document, XPath, XPath)) -> usize {
        let (document, nodes, scalars) = input;
        let node_value = black_box(
            nodes
                .evaluate(black_box(&document).root().as_node())
                .unwrap(),
        );
        let scalar_value = black_box(
            scalars
                .evaluate(black_box(&document).root().as_node())
                .unwrap(),
        );
        value_cardinality(&node_value) + value_cardinality(&scalar_value)
    }
);

consuming_benchmark!(
    STRING_JOIN_ALLOCATIONS,
    register_case_string_join_allocations,
    XPATH_GROUP,
    "string_join_allocations",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 148_538),
            (DhatMetric::TotalBlocks, 1_059),
        ])
    ),
    [x1024(sequence_function_pair("string-join", 1_024)),],
    fn string_join_allocations(input: (Document, XPath, XPath)) -> usize {
        let (document, nodes, scalars) = input;
        let node_value = nodes
            .evaluate(black_box(&document).root().as_node())
            .unwrap()
            .into_string(&document);
        let scalar_value = scalars
            .evaluate(black_box(&document).root().as_node())
            .unwrap()
            .into_string(&document);
        black_box(node_value.len() + scalar_value.len())
    }
);
