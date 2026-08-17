//! Large workloads retained outside mutation testing.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    reason = "integration test"
)]

use crate::stress_support::{build_chain, chain_document, on_small_stack, sibling_document};
use crate::support::doc;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;

/// A long-but-legal chain must compile, evaluate, *and drop* on a small stack.
///
/// The drop matters independently: the derived `Drop` glue for `Expr` recurses once per nesting
/// level, so even a capped tree could overflow on the way out if drop were not made iterative.
#[test]
fn long_chain_under_the_cap_compiles_evaluates_and_drops() {
    on_small_stack("c2-accept", || {
        let d = doc("<r><a/><a/></r>");
        let r = d
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let compiled = XPath::compile(build_chain("a", "|a", 3_000)).unwrap();
        assert_eq!(
            compiled
                .select_nodes(NavigatorExt::node(&d, r).expect("retained source node"))
                .unwrap()
                .len(),
            2
        );
        drop(compiled);

        let compiled = XPath::compile(build_chain("1", "+1", 3_000)).unwrap();
        assert_eq!(
            compiled
                .evaluate(NavigatorExt::node(&d, r).expect("retained source node"))
                .unwrap()
                .to_number(&d),
            3001.0
        );

        let compiled = XPath::compile(build_chain("a", " or a", 3_000)).unwrap();
        assert!(
            compiled
                .evaluate(NavigatorExt::node(&d, r).expect("retained source node"))
                .unwrap()
                .to_boolean()
        );
    });
}

/// Nesting two ranges multiplies out to a cartesian product far past `MAX_RANGE_SPAN`; a
/// materialization budget rejects it before the sequence can exhaust memory.
#[test]
fn nested_for_ranges_hit_the_materialization_budget() {
    let d = doc("<r/>");
    let compiled =
        XPath::compile("count(for $a in 1 to 999999 return (for $b in 1 to 999999 return 1))")
            .unwrap();
    let result = compiled
        .evaluate(NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"));

    let err = result.expect_err("nested for/to product was not capped");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert!(
        err.context() == Some("XPath materialization budget exceeded"),
        "unexpected error: {err}"
    );
}

/// The budget must not reject sequences a real query would produce.
#[test]
fn reasonable_nested_for_stays_within_the_iteration_budget() {
    let d = doc("<r/>");
    let v = XPath::compile("count(for $a in 1 to 300 return (for $b in 1 to 300 return 1))")
        .unwrap()
        .evaluate(NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"))
        .unwrap();
    assert_eq!(v.to_number(&d), 90_000.0);
}

/// A full range fits, but copying its items through a for-expression exceeds the byte allowance.
#[test]
fn a_million_item_range_fits_but_its_materialized_copy_is_bounded() {
    let d = doc("<r/>");
    let node = NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node");
    let v = XPath::compile("count(1 to 1000000)")
        .unwrap()
        .evaluate(node)
        .unwrap();
    assert_eq!(v.to_number(&d), 1_000_000.0);
    let error = XPath::compile("count(for $a in 1 to 1000000 return $a)")
        .unwrap()
        .evaluate(node)
        .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        error.context(),
        Some("XPath materialization budget exceeded")
    );
}

/// Both axes are walked once per context node without rescanning the whole document each time, so
/// the cost stays proportional to the axis's own output size and the tree depth, not the total
/// document size.
///
/// A large subtree lies outside the range of either axis from the chosen context nodes.
#[test]
fn following_and_preceding_axes_exclude_unrelated_subtrees() {
    let probes = 100_u32;
    let build = |bulk: u32| {
        let mut xml = String::from("<r><head>");
        for _ in 0..probes {
            xml.push_str("<p/>");
        }
        xml.push_str("</head><big>");
        for _ in 0..bulk {
            xml.push_str("<x/>");
        }
        xml.push_str("</big><tail>");
        for _ in 0..probes {
            xml.push_str("<q/>");
        }
        xml.push_str("</tail></r>");
        doc(&xml)
    };
    let (large, small) = (build(50_000), build(0));
    // Child steps reach the probes without walking the big subtree.
    let following = XPath::compile("count(/r/tail/q/following::*)").unwrap();
    let preceding = XPath::compile("count(/r/head/p/preceding::*)").unwrap();
    let evaluate = |document: &Document, expression: &XPath| {
        expression
            .evaluate(
                NavigatorExt::node(document, document.root_handle().as_node())
                    .expect("retained source node"),
            )
            .unwrap()
            .to_number(document)
    };

    // The axis is walked once per context node (Θ(probes²) steps), but the result is a *set*: the
    // union over all `q` of "the `q`s after it" is every `q` but the first.
    let expected = f64::from(probes - 1);
    for document in [&large, &small] {
        assert_eq!(
            evaluate(document, &following),
            expected,
            "following:: yielded the wrong node count"
        );
        assert_eq!(
            evaluate(document, &preceding),
            expected,
            "preceding:: yielded the wrong node count"
        );
    }
}

#[test]
fn distinct_values_counts_large_numeric_ranges() {
    let d = doc("<r/>");
    let small = XPath::compile("count(distinct-values(1 to 20000))").unwrap();
    let large = XPath::compile("count(distinct-values(1 to 80000))").unwrap();
    let evaluate = |expression: &XPath| {
        expression
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap()
            .to_number(&d)
    };
    assert_eq!(evaluate(&small), 20_000.0);
    assert_eq!(evaluate(&large), 80_000.0);
}

/// `merge_predicates`'s `position_free` check must stay linear in the predicate count and must
/// not recurse proportionally to it. 4000 predicates stays under `MAX_EXPRESSION_OPERATORS`.
#[test]
fn many_predicates_compile_on_a_small_stack() {
    on_small_stack("m10", || {
        let large = build_chain("a", "[@x]", 4_000);
        let compiled = XPath::compile(&large).unwrap();
        let d = doc("<r><a x='1'/><a/></r>");
        let r = d
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        assert_eq!(
            compiled
                .select_nodes(NavigatorExt::node(&d, r).expect("retained source node"))
                .unwrap()
                .len(),
            1
        );
    });
}

/// `XPath` evaluation carries no depth-proportional stack cost: every step here works over a
/// document nested 20000 levels deep on a 1 MiB stack.
#[test]
fn deep_document_evaluation_has_no_depth_proportional_stack_cost() {
    on_small_stack("m11", || {
        let depth = 20_000;
        let mut xml = String::with_capacity(depth * 8);
        for _ in 0..depth {
            xml.push_str("<a>");
        }
        for _ in 0..depth {
            xml.push_str("</a>");
        }
        let opts = ReaderOptions::default().with_max_depth(depth + 10);
        let d = {
            let load_options: &DocumentLoadOptions =
                &DocumentLoadOptions::from(DocumentOptions::from(opts));
            Document::parse_with_options(
                StringEventReader::from_str_with_options(
                    &xml,
                    load_options.document_options().reader_options(),
                ),
                load_options,
                None,
            )
        }
        .unwrap();

        for expr in [
            "count(//a)",
            "count(/descendant::a[last()]/preceding::node())",
            "count(/descendant::a[last()]/ancestor::a)",
            "string-length(string(/))",
            "count(//a/following::node())",
        ] {
            let v = XPath::compile(expr)
                .unwrap()
                .evaluate(
                    NavigatorExt::node(&d, d.root_handle().as_node())
                        .expect("retained source node"),
                )
                .unwrap();
            assert!(v.to_number(&d) >= 0.0, "{expr} -> {v:?}");
        }
    });
}

/// A leading constant positional predicate (`item[k]`) on a forward axis selects the k-th match in
/// document order, so only the first k matches need collecting. The fixed traversal budget is the
/// oracle: with the early stop, the query visits a few nodes per sibling, but a full sibling-list
/// walk per context node visits about `width² / 2` = 2×10⁹ nodes, far past the 10⁷ visits that
/// one evaluation may make, so it fails with a budget error.
#[test]
fn leading_positional_predicate_stops_the_axis_walk_early() {
    let width = 64_000;
    let document = sibling_document(width);
    let compiled = XPath::compile("count(//a/following-sibling::a[1])").unwrap();

    let result = compiled.evaluate(
        NavigatorExt::node(&document, document.root_handle().as_node())
            .expect("retained source node"),
    );
    assert_eq!(
        result
            .expect("following-sibling::a[1] must stay within the traversal budget")
            .to_number(&document),
        63_999.0
    );
}

/// `apply_predicate` evaluates its predicate once per node of the list it is given, so a predicate
/// whose value forces its own location path to be *materialized* re-walks a subtree per node —
/// recursively. For `N` nodes and nesting depth `d` the work is on the order of `N^d`, and the
/// parser permits `d` up to 64. Nothing here allocates, so no memory limit intervenes either:
/// without a traversal meter this expression simply never returns, and there is nothing for an
/// operator to observe but a wedged thread.
///
/// A bare location-path predicate (`[.//*]`) has the same truth value as its materialized
/// node-set. The `count(…) > 0` wrapper below keeps that materialization explicit while testing
/// the cumulative traversal meter.
///
/// The oracle is deliberately *not* a wall-clock guard. A timeout is a symptom rather than a
/// contract and is flaky under load; the assertion is that the engine returns a traversal-budget
/// `Err`. The budget is a fixed count of node visits, so the error itself bounds the work done.
#[test]
fn nested_predicate_expression_hits_the_traversal_budget() {
    let d = chain_document(400);
    let compiled = XPath::compile("count(//*[count(.//*[count(.//*) > 0]) > 0])").unwrap();

    let err = compiled
        .evaluate(NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"))
        .expect_err("nested-predicate traversal was not capped");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert!(
        err.to_string().contains("node-traversal budget"),
        "unexpected error: {err}"
    );
}

/// Deeper nesting must be capped too — the budget is cumulative across the whole evaluation, so
/// adding levels can only make it trip sooner, never later. Each level again wraps its inner path
/// in `count(…) > 0` so the set is materialized rather than short-circuited.
#[test]
fn deeper_nested_predicate_expression_is_capped_at_least_as_fast() {
    let d = chain_document(400);
    let compiled = XPath::compile(
        "count(//*[count(.//*[count(.//*[count(.//*[count(.//*) > 0]) > 0]) > 0]) > 0])",
    )
    .unwrap();

    let err = compiled
        .evaluate(NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"))
        .expect_err("deeper nested-predicate traversal was not capped");
    assert!(
        err.to_string().contains("budget"),
        "unexpected error: {err}"
    );
}

/// The traversal meter must not reject anything a real query does. These run over documents far
/// larger than the one above, at the nesting depths real schemas and Schematron rules use.
#[test]
fn realistic_traversals_stay_well_inside_the_traversal_budget() {
    let d = sibling_document(20_000);
    let root = d.root_handle().as_node();

    for (expr, expected) in [
        ("count(//*)", 40_001.0),
        ("count(//a[b])", 20_000.0),
        ("count(//a[.//b[not(*)]])", 20_000.0),
        ("count(//a/following-sibling::a[1])", 19_999.0),
        ("count(//b/ancestor::a)", 20_000.0),
    ] {
        let value = XPath::compile(expr)
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root).expect("retained source node"))
            .unwrap_or_else(|e| panic!("{expr} was rejected: {e}"))
            .to_number(&d);
        assert_eq!(value, expected, "{expr}");
    }

    // A single deep chain is the other shape a real document takes, and `//*` over it visits every
    // node from every ancestor's descendant axis.
    let deep = chain_document(400);
    assert_eq!(
        XPath::compile("count(//a[a])")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&deep, deep.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_number(&deep),
        399.0
    );
}

/// The budget is per evaluation, not per process: an expression that fits must keep fitting however
/// many times it is run, or a long-lived process would degrade into spurious failures after enough
/// traffic. A budget stored on the compiled expression rather than the evaluation would fail this.
#[test]
fn traversal_budget_is_restored_for_each_evaluation() {
    let d = sibling_document(2_000);
    let root = d.root_handle().as_node();
    let compiled = XPath::compile("count(//a[.//b])").unwrap();

    for _ in 0..200 {
        assert_eq!(
            compiled
                .evaluate(NavigatorExt::node(&d, root).expect("retained source node"))
                .unwrap()
                .to_number(&d),
            2_000.0
        );
    }
}
