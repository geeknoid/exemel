// A document whose `<item n="...">` values run 0..n, for predicate-selectivity scaling: a
// `< threshold` predicate's selected fraction is controlled purely by `threshold`, at fixed
// document size.

fn selectivity_doc() -> Document {
    let mut s = String::from("<root>");
    for i in 0..2000 {
        s.push_str(&format!("<item n=\"{i}\">{i}</item>"));
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

fn nesting_doc() -> Document {
    let mut s = String::from("<root>");
    for _ in 0..FAN {
        s.push_str("<a>");
        for _ in 0..FAN {
            s.push_str("<b>");
            for _ in 0..FAN {
                s.push_str("<c><d/></c>");
            }
            s.push_str("</b>");
        }
        s.push_str("</a>");
    }
    s.push_str("</root>");
    Document::parse(StringEventReader::from_str(&s)).unwrap()
}

// Each rung wraps the previous one in another `.//` step inside a predicate, so evaluating rung
// `k` rescans a subtree at `k` levels. All three select the same `FAN` nodes over the same
// document; only the work needed to prove it differs, so the rungs expose how the cost grows with
// predicate nesting.
fn nested_predicate(depth: usize) -> (Document, XPath) {
    let expr = match depth {
        1 => "//a[.//d]",
        2 => "//a[.//b[.//d]]",
        _ => "//a[.//b[.//c[.//d]]]",
    };
    let document = nesting_doc();
    // A ladder that selected nothing would measure the absence of work and would not notice a
    // regression in the traversal it exists to guard.
    assert_eq!(select_len(&document, expr), FAN, "{expr} selected nothing");
    precompiled(document, expr)
}

// Predicate filtering: adjacent non-positional predicates (merged into one `and` filter by the
// optimizer), an existence predicate (short-circuiting), a leading positional predicate, and
// `last()` (which must count the axis first). Without the fused path-to-literal comparison,
// `multi_predicate` allocates about 1,800 blocks: a node-set and a literal copy for each of its
// 900 comparisons. The limit is the largest case, `last`.
consuming_benchmark!(
    PREDICATE_EVAL,
    register_case_predicate_eval,
    XPATH_GROUP,
    "predicate_eval",
    gungraun_config = LibraryBenchmarkConfig::default().tool(
        Dhat::with_args(["--num-callers=256"]).hard_limits([(DhatMetric::TotalBlocks, 16)])
    ),
    [
        multi_predicate(precompiled(attr_doc(), "//item[@a='1'][@b='2'][@c='3']")),
        existence(precompiled(wide_child_doc(), "//item[note]")),
        positional(precompiled(doc(), "/root/item[1]")),
        last(precompiled(wide_child_doc(), "//item/note[last()]")),
    ],
    fn predicate_eval(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);

// Predicate-selectivity scaling: `//item[@n < threshold]` at fixed document size (2,000 items),
// with the selected fraction moved from ~1% to ~50% to ~99% by `threshold` alone, so a
// selectivity-dependent complexity change is visible independent of document size.
fn selectivity(threshold: usize) -> (Document, XPath) {
    precompiled(selectivity_doc(), &format!("//item[@n < {threshold}]"))
}

consuming_benchmark!(
    PREDICATE_SELECTIVITY_SCALE,
    register_case_predicate_selectivity_scale,
    XPATH_GROUP,
    "predicate_selectivity_scale",
    [
        low(selectivity(20)),
        mid(selectivity(1_000)),
        high(selectivity(1_980)),
    ],
    fn predicate_selectivity_scale(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);

// Nested-predicate depth scaling at fixed document size catches repeated full rescans.
consuming_benchmark!(
    NESTED_PREDICATE_DEPTH_SCALE,
    register_case_nested_predicate_depth_scale,
    XPATH_GROUP,
    "nested_predicate_depth_scale",
    [
        d1(nested_predicate(1)),
        d2(nested_predicate(2)),
        d3(nested_predicate(3)),
    ],
    fn nested_predicate_depth_scale(input: (Document, XPath)) -> usize {
        let (document, xp) = input;
        xp.select_nodes(black_box(&document).root().as_node())
            .unwrap()
            .len()
    }
);
