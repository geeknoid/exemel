//! Adversarial expressions must stop at parser, evaluation, and allocation limits.
#![expect(clippy::unwrap_used, reason = "integration assertions")]

use crate::stress_support::{build_chain, on_small_stack};
use crate::support::doc;
use exemel::ErrorCategory;
use exemel::xpath::{Context, Value, XPath};

#[test]
fn parser_rejects_excessive_nesting_and_operator_counts() {
    on_small_stack("xpath-security-parse", || {
        let error = XPath::compile(format!("{}1{}", "(".repeat(64), ")".repeat(64))).unwrap_err();
        assert!(error.is_depth_limit_exceeded(), "{error}");
        assert_eq!(error.context(), Some("XPath expression nested too deeply"));
        for expression in [
            build_chain("1", "+1", 4_097),
            build_chain("a", "[1]", 4_097),
        ] {
            let error = XPath::compile(expression).unwrap_err();
            assert_eq!(error.category(), ErrorCategory::ResourceLimit);
            assert_eq!(
                error.context(),
                Some("XPath expression has too many operators")
            );
        }
        XPath::compile(format!("{}1{}", "(".repeat(63), ")".repeat(63))).unwrap();
    });
}

#[test]
fn compiled_binding_spines_cannot_exhaust_the_evaluation_stack() {
    on_small_stack("xpath-security-evaluate", || {
        let document = doc("<r/>");
        let bindings = vec!["$x in 1"; 100].join(", ");
        let query = XPath::compile(format!("for {bindings} return $x")).unwrap();
        let error = query.evaluate(document.root().as_node()).unwrap_err();
        assert!(error.is_depth_limit_exceeded(), "{error}");
        assert_eq!(
            error.context(),
            Some("maximum XPath evaluation depth exceeded")
        );
        assert_eq!(
            XPath::compile("sum(for $x in 1 to 3 return $x)")
                .unwrap()
                .evaluate(document.root().as_node())
                .unwrap()
                .to_number(&document),
            6.0,
        );
    });
}

#[test]
fn sequences_and_predicates_share_the_materialization_limit() {
    let document = doc("<r><a/></r>");
    let context = Context::new().with_variable("payload", Value::Str("x".repeat(131_072)));
    for expression in [
        "for $x in 1 to 1000 return $payload",
        "/r/a[count(for $x in 1 to 1000 return $payload) > 0]",
    ] {
        let query = XPath::compile(expression).unwrap();
        let error = query
            .evaluate_with(document.root().as_node(), &context)
            .unwrap_err();
        assert_eq!(
            error.category(),
            ErrorCategory::ResourceLimit,
            "{expression}: {error}"
        );
        assert_eq!(
            error.context(),
            Some("XPath materialization budget exceeded")
        );
    }
    let value = XPath::compile("count(for $x in 1 to 3 return $payload)")
        .unwrap()
        .evaluate_with(document.root().as_node(), &context)
        .unwrap();
    assert_eq!(value.to_number(&document), 3.0);
}

#[test]
fn sec99_deep_variable_frame_chain_drops_iteratively_without_stack_overflow() {
    on_small_stack("sec99-xpath-variable-frames", || {
        let mut context = Context::new();
        for i in 0..20_000 {
            context = context.with_variable(format!("v{i}"), Value::Num(f64::from(i)));
        }
        let document = doc("<r/>");
        let value = XPath::compile("$v19999")
            .unwrap()
            .evaluate_with(document.root().as_node(), &context)
            .unwrap();
        assert_eq!(value.to_number(&document), 19_999.0);
        drop(context);
    });
}
