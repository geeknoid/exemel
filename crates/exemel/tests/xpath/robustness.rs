//! Robustness tests: complexity guards, stack-depth safety, and edge-case correctness for the
//! `XPath` engine.
//!
//! Where a workload's failure mode is a *stack overflow* the test runs it on a thread with a
//! deliberately small stack: a stack overflow aborts the whole process and cannot be caught with
//! `catch_unwind`, so a small stack is the only way to make the assertion both deterministic and
//! cheap.
//!
//! Traversal budgets and query results are checked without measuring elapsed time.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    reason = "integration test"
)]

use crate::stress_support::{build_chain, chain_document, on_small_stack, sibling_document};
use crate::support::doc;

use exemel::ErrorCategory;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::xpath::XPointerRange;
use exemel::xpath::{Value, XPath, string_range};

// -------------------------------------------------------------------------------------------
// Unbounded left-deep operator chains
// -------------------------------------------------------------------------------------------

/// An operator chain past `MAX_EXPRESSION_OPERATORS` must be a clean `Err`, never a successful
/// parse (which would leave every later AST walk exposed) and never an abort.
#[test]
fn over_long_operator_chain_is_a_clean_error() {
    on_small_stack("c2-reject", || {
        for (label, expr) in [
            ("union", build_chain("a", "|a", 4_100)),
            ("or", build_chain("a", " or a", 4_100)),
            ("additive", build_chain("1", "+1", 4_100)),
            ("equality", build_chain("1", "=1", 4_100)),
            ("predicates", build_chain("a", "[@x]", 4_100)),
        ] {
            let err = XPath::compile(&expr)
                .err()
                .unwrap_or_else(|| panic!("{label} chain of 4100 operators was accepted"));
            let msg = err.to_string();
            assert!(
                msg.contains("too many operators"),
                "{label}: unexpected error {msg}"
            );
        }
    });
}

/// A location path longer than the step cap is a clean error, and an existence test over a path at
/// the cap evaluates without one native stack frame per step.
#[test]
fn long_location_paths_are_capped_and_existence_tests_do_not_recurse_per_step() {
    on_small_stack("path-steps", || {
        let over = format!("1 and {}.", "./".repeat(4_096));
        let err = XPath::compile(&over).expect_err("a path of 4097 steps was accepted");
        assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
        assert!(err.to_string().contains("too many steps"), "{err}");

        let d = doc("<r/>");
        let r = d
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let node = NavigatorExt::node(&d, r).expect("retained source node");
        for steps in [1_000, 4_096] {
            let hops = "./".repeat(steps - 1);
            for (expr, expected) in [
                (format!("1 and {hops}."), true),
                (format!("self::r[{hops}.]"), true),
                (format!("1 and {hops}x"), false),
                (format!("self::r[{hops}x]"), false),
            ] {
                let value = XPath::compile(&expr)
                    .unwrap_or_else(|e| panic!("{steps} steps: {e}"))
                    .evaluate(node)
                    .unwrap_or_else(|e| panic!("{steps} steps: {e}"))
                    .to_boolean();
                assert_eq!(value, expected, "{steps} steps, expected {expected}");
            }
        }
    });
}

#[test]
fn binding_lists_and_simple_map_tails_share_the_operator_limit() {
    on_small_stack("binding-map-limits", || {
        for keyword in ["for", "some", "every"] {
            let tail = if keyword == "for" {
                "return"
            } else {
                "satisfies"
            };
            let bindings = vec!["$v in 1"; 4_100].join(", ");
            let error = XPath::compile(format!("{keyword} {bindings} {tail} 1")).unwrap_err();
            assert!(error.to_string().contains("too many operators"), "{error}");
        }
        let error = XPath::compile(build_chain("/r/n", "/(self::node())", 4_100)).unwrap_err();
        assert!(error.to_string().contains("too many operators"), "{error}");
    });
}

#[test]
fn legal_binding_and_map_spines_compile_but_cannot_exhaust_the_native_stack() {
    on_small_stack("binding-map-evaluation", || {
        let d = doc("<r><n>7</n><n>11</n></r>");
        let root = d.root().as_node();
        for keyword in ["for", "some", "every"] {
            let tail = if keyword == "for" {
                "return"
            } else {
                "satisfies"
            };
            let bindings = vec!["$v in 1"; 256].join(", ");
            let compiled = XPath::compile(format!("{keyword} {bindings} {tail} 1")).unwrap();
            let error = compiled.evaluate(root).unwrap_err();
            assert!(error.is_depth_limit_exceeded(), "{error}");
        }
        let compiled = XPath::compile(build_chain("/r/n", "/(self::node())", 256)).unwrap();
        assert!(
            compiled
                .evaluate(root)
                .unwrap_err()
                .is_depth_limit_exceeded()
        );

        for (expression, expected) in [
            ("count(for $a in 1 to 128, $b in 1 to 2 return $a)", 256.0),
            ("for $a in 1, $b in $a + 2 return $b", 3.0),
            ("some $a in 1 to 128, $b in 1 to 2 satisfies $a = 128", 1.0),
            ("every $a in 1 to 128, $b in 1 to 2 satisfies $b > 0", 1.0),
        ] {
            assert_eq!(
                XPath::compile(expression)
                    .unwrap()
                    .evaluate(root)
                    .unwrap()
                    .to_number(&d),
                expected
            );
        }
        let value = XPath::compile(build_chain("/r/n", "/(self::node())", 1))
            .unwrap()
            .evaluate(root)
            .unwrap();
        let Value::Seq(items) = value else {
            panic!("a generic map must produce a sequence");
        };
        assert_eq!(
            items
                .iter()
                .map(|item| item.to_number(&d))
                .collect::<Vec<_>>(),
            [7.0, 11.0]
        );
    });
}

// -------------------------------------------------------------------------------------------
// `string_range` offset/length arithmetic
// -------------------------------------------------------------------------------------------

/// Caller-supplied offset/length saturate instead of overflowing, so out-of-range inputs produce
/// an empty or clamped range rather than a panic (debug) or a silently wrong range (release).
#[test]
fn string_range_saturates_instead_of_overflowing() {
    let d = doc("<r>hello hello</r>");
    let holder = d
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    // An offset past the end of the text yields no range instead of overflowing.
    assert_eq!(
        string_range(
            NavigatorExt::node(&d, holder).expect("retained source position"),
            "hello",
            Some(usize::MAX),
            Some(4)
        ),
        [] as [XPointerRange; 0]
    );
    assert_eq!(
        string_range(
            NavigatorExt::node(&d, holder).expect("retained source position"),
            "hello",
            Some(usize::MAX),
            Some(usize::MAX)
        ),
        [] as [XPointerRange; 0]
    );

    // A saturating length clamps to the end of the text rather than wrapping to a short range.
    let ranges = string_range(
        NavigatorExt::node(&d, holder).expect("retained source position"),
        "hello",
        Some(1),
        Some(usize::MAX),
    );
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start().offset(), 0);
    assert_eq!(ranges[0].end().offset(), "hello hello".len());
    assert_eq!(ranges[1].start().offset(), 6);
    assert_eq!(ranges[1].end().offset(), "hello hello".len());

    // The ordinary case must be untouched.
    let ranges = string_range(
        NavigatorExt::node(&d, holder).expect("retained source position"),
        "hello",
        None,
        None,
    );
    assert_eq!(ranges.len(), 2);
    assert_eq!(ranges[0].start().offset(), 0);
    assert_eq!(ranges[0].end().offset(), 5);
    assert_eq!(ranges[1].start().offset(), 6);
    assert_eq!(ranges[1].end().offset(), 11);
}

#[test]
fn operator_chains_preserve_union_arithmetic_and_boolean_results() {
    let d = doc("<r><a/><a/></r>");
    let root = d.document_element_handle().unwrap().as_node();
    let node = NavigatorExt::node(&d, root).unwrap();
    assert_eq!(
        XPath::compile(build_chain("a", "|a", 24))
            .unwrap()
            .select_nodes(node)
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        XPath::compile(build_chain("1", "+1", 24))
            .unwrap()
            .evaluate(node)
            .unwrap()
            .to_number(&d),
        25.0
    );
    assert!(
        XPath::compile(build_chain("a", " or a", 24))
            .unwrap()
            .evaluate(node)
            .unwrap()
            .to_boolean()
    );
}

#[test]
fn nested_for_ranges_preserve_the_cartesian_product_and_values() {
    let d = doc("<r/>");
    let value = XPath::compile("for $a in 1 to 3 return (for $b in 1 to 2 return $a * 10 + $b)")
        .unwrap()
        .evaluate(d.root().as_node())
        .unwrap();
    let Value::Seq(values) = value else {
        panic!("nested for must produce a sequence");
    };
    assert_eq!(
        values.iter().map(|v| v.to_number(&d)).collect::<Vec<_>>(),
        [11.0, 12.0, 21.0, 22.0, 31.0, 32.0]
    );
}

#[test]
fn following_and_preceding_axes_ignore_unrelated_subtrees() {
    for xml in [
        "<r><head><p/><p/></head><big/><tail><q/><q/></tail></r>",
        "<r><head><p/><p/></head><big><x><y/></x><x/></big><tail><q/><q/></tail></r>",
    ] {
        let d = doc(xml);
        for expression in [
            "count(/r/tail/q/following::*)",
            "count(/r/head/p/preceding::*)",
        ] {
            assert_eq!(
                XPath::compile(expression)
                    .unwrap()
                    .evaluate(d.root().as_node())
                    .unwrap()
                    .to_number(&d),
                1.0,
                "{expression}"
            );
        }
    }
}

#[test]
fn distinct_values_preserve_values_when_numeric_ranges_overlap() {
    let d = doc("<r/>");
    for end in [4, 129] {
        let value = XPath::compile(format!("distinct-values((1 to {end}, 1 to {end}))"))
            .unwrap()
            .evaluate(d.root().as_node())
            .unwrap();
        let Value::Seq(values) = value else {
            panic!("distinct-values must produce a sequence");
        };
        assert_eq!(
            values.iter().map(|v| v.to_number(&d)).collect::<Vec<_>>(),
            (1..=end).map(f64::from).collect::<Vec<_>>()
        );
    }
}

#[test]
fn predicate_chains_preserve_matching_nodes() {
    let d = doc("<r><a x='1'/><a/></r>");
    let compiled = XPath::compile(build_chain("a", "[@x]", 24)).unwrap();
    let root = d.document_element_handle().unwrap().as_node();
    assert_eq!(
        compiled
            .select_nodes(NavigatorExt::node(&d, root).unwrap())
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn deep_axis_results_are_exact() {
    let d = chain_document(32);
    for (expression, expected) in [
        ("count(//a)", 32.0),
        ("count(/descendant::a[last()]/preceding::node())", 0.0),
        ("count(/descendant::a[last()]/ancestor::a)", 31.0),
        ("string-length(string(/))", 0.0),
        ("count(//a/following::node())", 0.0),
    ] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate(d.root().as_node())
                .unwrap()
                .to_number(&d),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn leading_positional_predicate_preserves_the_nearest_sibling() {
    let d = sibling_document(4);
    for (expression, expected) in [
        ("count(//a/following-sibling::a[1])", 3.0),
        ("count(//a/following-sibling::a[2])", 2.0),
        ("count(//a/preceding-sibling::a[1])", 3.0),
    ] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate(d.root().as_node())
                .unwrap()
                .to_number(&d),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn nested_predicate_counts_preserve_materialized_node_sets() {
    let d = chain_document(6);
    for (expression, expected) in [
        ("count(//*[count(.//*[count(.//*) > 0]) > 0])", 4.0),
        (
            "count(//*[count(.//*[count(.//*[count(.//*[count(.//*) > 0]) > 0]) > 0]) > 0])",
            2.0,
        ),
    ] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate(d.root().as_node())
                .unwrap()
                .to_number(&d),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn realistic_traversal_results_are_preserved() {
    let d = sibling_document(3);
    for (expression, expected) in [
        ("count(//*)", 7.0),
        ("count(//a[b])", 3.0),
        ("count(//a[.//b[not(*)]])", 3.0),
        ("count(//a/following-sibling::a[1])", 2.0),
        ("count(//b/ancestor::a)", 3.0),
    ] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate(d.root().as_node())
                .unwrap()
                .to_number(&d),
            expected,
            "{expression}"
        );
    }
}

#[test]
fn compiled_xpath_does_not_retain_the_previous_evaluation_state() {
    let compiled = XPath::compile("count(//a[.//b])").unwrap();
    for count in [3, 5, 3] {
        let d = sibling_document(count);
        assert_eq!(
            compiled.evaluate(d.root().as_node()).unwrap().to_number(&d),
            f64::from(u32::try_from(count).unwrap())
        );
    }
}

#[test]
fn sec50_linear_sequence_and_nodeset_comparisons() {
    use std::fmt::Write as _;
    let d = doc("<r/>");
    let root = d.root().as_node();
    assert!(
        !XPath::compile("(1 to 5000) = (5001 to 10000)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        XPath::compile("(1 to 5000) = (5000 to 10000)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        XPath::compile("(1 to 5000) != (1 to 5000)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        !XPath::compile("(1, 1, 1) != (1, 1)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        XPath::compile("(10 to 5000) < (1 to 11)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        !XPath::compile("(10 to 5000) < (1 to 10)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );
    assert!(
        XPath::compile("(10 to 5000) <= (1 to 10)")
            .unwrap()
            .evaluate_boolean(root)
            .unwrap()
    );

    let mut xml = String::from("<r>");
    for i in 0..1000 {
        let _ = write!(xml, "<a k='a{i}'>{i}</a><b k='b{i}'>{i}</b>");
    }
    xml.push_str("</r>");
    let big = doc(&xml);
    let big_root = big.root().as_node();
    assert!(
        !XPath::compile("/r/a/@k = /r/b/@k")
            .unwrap()
            .evaluate_boolean(big_root)
            .unwrap()
    );
    assert!(
        XPath::compile("/r/a != /r/b")
            .unwrap()
            .evaluate_boolean(big_root)
            .unwrap()
    );
    assert!(
        XPath::compile("/r/a < /r/b")
            .unwrap()
            .evaluate_boolean(big_root)
            .unwrap()
    );
    assert!(
        !XPath::compile("/r/a > /r/b[last()]")
            .unwrap()
            .evaluate_boolean(big_root)
            .unwrap()
    );
}

#[test]
fn sec51_parser_global_predicate_and_comma_caps() {
    let over_predicates = format!("a{}/b{}", "[@x]".repeat(2049), "[@y]".repeat(2049));
    let err = XPath::compile(&over_predicates).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("XPath expression has too many operators")
    );

    let over_seq = format!("({})", vec!["1"; 4098].join(","));
    let err = XPath::compile(&over_seq).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("XPath expression has too many operators")
    );

    let over_args = format!("concat({})", vec!["'a'"; 4098].join(","));
    let err = XPath::compile(&over_args).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("XPath expression has too many operators")
    );
}

#[test]
fn sec51_for_sequence_fanout_fails_within_budget() {
    let d = doc("<r/>");
    let seq_body = format!("({})", vec!["1"; 1000].join(","));
    let expr = XPath::compile(format!("for $x in 1 to 10000 return {seq_body}")).unwrap();
    let err = expr.evaluate(d.root().as_node()).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
}

#[test]
fn sec71_repeated_borrowed_text_reads_hit_read_budget() {
    let payload = "a".repeat(4 * 1024 * 1024);
    let xml = format!("<d>{payload}</d>");
    let d = doc(&xml);
    let root = d.root().as_node();

    for call in [
        "contains(/d/text(), 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaba')",
        "string-length(/d/text()) < 0",
        "substring(/d/text(), 1, 1) = 'b'",
        "number(/d/text()) = 1",
    ] {
        // 20 evaluations of a 4 MiB borrowed text node = 80 MiB > 64 MiB borrowed read cap.
        let expr_src = vec![call; 20].join(" or ");
        let err = XPath::compile(&expr_src)
            .unwrap()
            .evaluate(root)
            .unwrap_err();
        assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{call}");
        assert_eq!(
            err.context(),
            Some("XPath evaluation exceeded its borrowed-read byte budget"),
            "{call}"
        );
    }
}

#[test]
fn sec73_deep_type_operator_chain_compiles_without_stack_overflow() {
    let d = doc("<r/>");
    let chain = build_chain("1", " cast as xs:integer", 4000);
    let compiled = XPath::compile(&chain).unwrap();
    // Compilation and optimization succeed iteratively without stack overflow; evaluation is
    // bounded by MAX_EVALUATION_DEPTH.
    let err = compiled.evaluate(d.root().as_node()).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert_eq!(
        err.context(),
        Some("maximum XPath evaluation depth exceeded")
    );

    let shallow = build_chain("1", " cast as xs:integer", 16);
    assert_eq!(
        XPath::compile(&shallow)
            .unwrap()
            .evaluate(d.root().as_node())
            .unwrap(),
        Value::Num(1.0)
    );
}
