fn wide_child_doc() -> Document {
    let mut s = String::from("<root>");
    for _ in 0..300 {
        s.push_str("<item>");
        for j in 0..50 {
            s.push_str(&format!("<note>{j}</note>"));
        }
        s.push_str("</item>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn select_len(document: &Document, expr: &str) -> usize {
    XPath::compile(expr)
        .unwrap()
        .select_nodes(
            NavigatorExt::node(document, document.root_handle().as_node())
                .expect("retained source node"),
        )
        .unwrap()
        .len()
}

fn descendant_chain(steps: usize) -> String {
    // Parentheses bypass the simple-path fast path so this ladder isolates `optimize_steps`.
    format!("({})", "//name".repeat(steps))
}

// ---- Evaluate-only: expressions are compiled in setup (unmeasured); the benched call is
// ---- `XPath::select_nodes`/`evaluate` alone. ----

// One benchmark per axis, so a regression in any single axis's evaluation cost shows up as its own
// case rather than being averaged away.
consuming_benchmark!(
    AXIS_EVAL,
    register_case_axis_eval,
    XPATH_GROUP,
    "axis_eval",
    [
        child(precompiled(wide_child_doc(), "/root/item/note")),
        descendant(precompiled(wide_child_doc(), "/root/descendant::note")),
        descendant_or_self(precompiled(wide_child_doc(), "//descendant-or-self::note")),
        parent(precompiled(wide_child_doc(), "//note/parent::item")),
        ancestor(precompiled(wide_child_doc(), "//note/ancestor::item")),
        following_sibling(precompiled(
            wide_child_doc(),
            "/root/item[1]/following-sibling::item"
        )),
        preceding_sibling(precompiled(
            wide_child_doc(),
            "/root/item[last()]/preceding-sibling::item"
        )),
        following(precompiled(
            wide_child_doc(),
            "/root/item[1]/following::note"
        )),
        preceding(precompiled(
            wide_child_doc(),
            "/root/item[last()]/preceding::note"
        )),
        attribute(precompiled(attr_doc(), "//item/attribute::*")),
        self_axis(precompiled(doc(), "//item/self::item")),
        namespace(precompiled(ns_doc(), "//item/namespace::*")),
    ],
    fn axis_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);

// Keep setup (including the reorder and order assertion) out of Callgrind/DHAT's measured region.
// All items are siblings so depth and cardinality can be varied independently.
fn reordered_union(n: usize, depth: usize, mutated: bool) -> (Document, XPath) {
    let mut xml = String::from("<root>");
    for _ in 0..depth {
        xml.push_str("<branch>");
    }
    for index in 0..n {
        xml.push_str(if index % 2 == 0 {
            "<item/>"
        } else {
            "<other/>"
        });
    }
    for _ in 0..depth {
        xml.push_str("</branch>");
    }
    xml.push_str("</root>");
    let mut document =
        Document::parse(StringEventReader::from_str(&xml))
            .unwrap();
    let mut parent = document
        .document_element()
        .map(ElementRef::as_node)
        .unwrap();
    for _ in 0..depth {
        parent = parent
            .child_elements()
            .map(ElementRef::as_node)
            .next()
            .unwrap();
    }
    if mutated {
        let first = parent
            .child_elements()
            .map(|element| element.as_node().handle())
            .next()
            .unwrap();
        let last = parent
            .child_elements()
            .map(|element| element.as_node().handle())
            .last()
            .unwrap();
        document.edit(first).unwrap().insert_before(last).unwrap();
    }
    // Each branch is a linear scan; concatenating the two interleaved name sets requires a
    // genuine document-order sort without an O(n²) preceding-sibling axis masking its cost.
    let xp = XPath::compile("//item | //other").unwrap();
    // Validate on a clone so the first-use benchmark's rank cache stays cold.
    let check = document.clone_deep().unwrap();
    let mut parent = check
        .document_element()
        .map(ElementRef::as_node)
        .unwrap();
    for _ in 0..depth {
        parent = parent
            .child_elements()
            .map(ElementRef::as_node)
            .next()
            .unwrap();
    }
    let expected: Vec<_> = parent
        .child_elements()
        .map(|element| element.as_node().handle())
        .collect();
    assert_eq!(
        xp.select_nodes(
            NavigatorExt::node(&check, check.root_handle().as_node())
                .expect("retained source node")
        )
        .unwrap(),
        expected
    );
    (document, xp)
}

consuming_benchmark!(
    REORDERED_UNION_FIRST,
    register_case_reordered_union_first,
    XPATH_GROUP,
    "reordered_union_first",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 50_000_000),
            (DhatMetric::TotalBlocks, 80_000),
            (DhatMetric::MaximumBytes, 8_000_000),
        ])
    ),
    [
        shallow_100(reordered_union(100, 1, true)),
        shallow_1000(reordered_union(1_000, 1, true)),
        shallow_10000(reordered_union(10_000, 1, true)),
        deep_100(reordered_union(100, 32, true)),
        deep_1000(reordered_union(1_000, 32, true)),
        deep_10000(reordered_union(10_000, 32, true)),
        immutable_1000(reordered_union(1_000, 1, false)),
        immutable_deep_1000(reordered_union(1_000, 32, false)),
    ],
    fn reordered_union_first(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);

fn warmed_union(n: usize, depth: usize, mutated: bool) -> (Document, XPath) {
    let (document, xp) = reordered_union(n, depth, mutated);
    assert_eq!(
        xp.select_nodes(
            NavigatorExt::node(&document, document.root_handle().as_node())
                .expect("retained source node")
        )
        .unwrap()
        .len(),
        n
    );
    (document, xp)
}

consuming_benchmark!(
    REORDERED_UNION_REPEATED,
    register_case_reordered_union_repeated,
    XPATH_GROUP,
    "reordered_union_repeated",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([
            (DhatMetric::TotalBytes, 600_000_000),
            (DhatMetric::TotalBlocks, 500_000),
            (DhatMetric::MaximumBytes, 8_000_000),
        ])
    ),
    [
        shallow_100(warmed_union(100, 1, true)),
        shallow_1000(warmed_union(1_000, 1, true)),
        shallow_10000(warmed_union(10_000, 1, true)),
        deep_100(warmed_union(100, 32, true)),
        deep_1000(warmed_union(1_000, 32, true)),
        deep_10000(warmed_union(10_000, 32, true)),
        immutable_1000(warmed_union(1_000, 1, false)),
        immutable_deep_1000(warmed_union(1_000, 32, false)),
    ],
    fn reordered_union_repeated(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        let mut count = 0;
        for _ in 0..100 {
            count += xp
                .select_nodes(black_box(&document).root().as_node())
                .unwrap()
                .len();
        }
        count
    }
);
