#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_precision_loss,
    clippy::doc_markdown,
    clippy::float_cmp,
    reason = "test code"
)]
//! Property tests for the XPath engine, driven by `bolero`: compilation and evaluation never
//! panic, every node-set result is duplicate-free and in document order, and algebraic identities
//! hold over generated well-formed XML and syntactically valid `XPath`.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use bolero::check;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::{Document, NodeHandle};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};
use exemel_test_corpus::generate::{xml_document, xpath_expression};
use std::cmp::Ordering;
use std::collections::BTreeSet;

const NODE_PATHS: [&str; 20] = [
    ".",
    "*",
    "node()",
    "text()",
    "comment()",
    "processing-instruction()",
    "@*",
    "//node()",
    "//*",
    "//text()",
    "//comment()",
    "//processing-instruction()",
    "//@*",
    "/root",
    "/root/*",
    "/root//a",
    "/root//b",
    "/root//item",
    "/root//@x",
    "descendant-or-self::node()",
];

fn generated_doc(seed: &[u8]) -> Document {
    Document::parse(StringEventReader::from_str(&(xml_document(seed)))).unwrap()
}

fn context_node(doc: &Document) -> NodeHandle {
    doc.document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap()
}

fn generated_path(seed: &[u8], salt: usize) -> &'static str {
    let byte = seed.get(salt % seed.len().max(1)).copied().unwrap_or(0);
    NODE_PATHS[(usize::from(byte) + salt) % NODE_PATHS.len()]
}

fn evaluate(doc: &Document, ctx: NodeHandle, expr: &str) -> Option<Value> {
    XPath::compile(expr)
        .ok()?
        .evaluate_with(
            NavigatorExt::node(doc, ctx).expect("retained source node"),
            &Context::new()
                .with_namespace("ns", "urn:x")
                .with_namespace("p", "urn:p"),
        )
        .ok()
}

fn count(doc: &Document, ctx: NodeHandle, expr: &str) -> Option<usize> {
    match evaluate(doc, ctx, expr)? {
        Value::Nodes(nodes) => Some(nodes.len()),
        _ => None,
    }
}

fn number(doc: &Document, ctx: NodeHandle, expr: &str) -> Option<f64> {
    match evaluate(doc, ctx, expr)? {
        Value::Num(n) => Some(n),
        other => Some(other.to_number(doc)),
    }
}

fn assert_node_set_is_ordered_and_deduped(doc: &Document, nodes: &[NodeHandle], expr: &str) {
    let unique: BTreeSet<_> = nodes.iter().copied().collect();
    assert_eq!(
        unique.len(),
        nodes.len(),
        "node-set contains duplicates: {expr:?}"
    );

    for pair in nodes.windows(2) {
        assert_eq!(
            doc.document_order(pair[0], pair[1]),
            Ordering::Less,
            "node-set is not in document order: {expr:?} -> {nodes:?}"
        );
    }

    assert_eq!(
        doc.cursor_in_document_order(nodes.iter().copied()),
        nodes,
        "node-set differs from engine document-order normalization: {expr:?}"
    );
}

fn values_equal(doc: &Document, left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Nodes(a), Value::Nodes(b)) => a == b,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Num(a), Value::Num(b)) => a == b || (a.is_nan() && b.is_nan()),
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::Seq(a), Value::Seq(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| values_equal(doc, x, y))
        }
        (Value::Rtf(a, an), Value::Rtf(b, bn)) => a == b && an == bn,
        _ => left.to_string_value(doc) == right.to_string_value(doc),
    }
}

/// Compiling an arbitrary expression never panics.
#[test]
fn compile_never_panics() {
    check!().with_type::<String>().for_each(|expr: &String| {
        let _ = XPath::compile(expr);
    });
}

#[test]
fn generated_evaluation_is_stable_and_node_sets_are_deduplicated() {
    check!()
        .with_type::<(Vec<u8>, Vec<u8>)>()
        .for_each(|(xml, expression)| {
            let doc = generated_doc(xml);
            let root = context_node(&doc);
            let source = xpath_expression(expression);
            let expression = XPath::compile(&source).expect("generated XPath must compile");
            let context = Context::new()
                .with_namespace("ns", "urn:x")
                .with_namespace("p", "urn:p");
            let evaluate = || {
                expression.evaluate_with(
                    NavigatorExt::node(&doc, root).expect("retained source node"),
                    &context,
                )
            };
            match (evaluate(), evaluate()) {
                (Ok(first), Ok(second)) => {
                    assert!(
                        values_equal(&doc, &first, &second),
                        "{source}: {first:?} != {second:?}"
                    );
                    if let Value::Nodes(nodes) = first {
                        assert_node_set_is_ordered_and_deduped(&doc, &nodes, &source);
                    }
                }
                (Err(first), Err(second)) => assert_eq!(first, second, "{source}"),
                (first, second) => panic!("unstable result for {source}: {first:?} != {second:?}"),
            }
        });
}

#[test]
fn generated_node_sets_are_deduped_and_in_document_order() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let expr = xpath_expression(seed);

        if let Some(Value::Nodes(nodes)) = evaluate(&doc, ctx, &expr) {
            assert_node_set_is_ordered_and_deduped(&doc, &nodes, &expr);
        }

        let path = generated_path(seed, 3);
        let Value::Nodes(nodes) = evaluate(&doc, ctx, path).unwrap() else {
            panic!("generated node path did not produce a node-set: {path}");
        };
        assert_node_set_is_ordered_and_deduped(&doc, &nodes, path);
    });
}

#[test]
fn union_count_is_bounded_by_operand_counts() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let a = generated_path(seed, 5);
        let b = generated_path(seed, 11);
        let union = format!("{a} | {b}");

        let count_a = count(&doc, ctx, a).unwrap();
        let count_b = count(&doc, ctx, b).unwrap();
        let count_union = count(&doc, ctx, &union).unwrap();

        assert!(
            count_union <= count_a + count_b,
            "union too large for {a:?} | {b:?}: {count_union} > {count_a} + {count_b}"
        );
        assert!(
            count_union >= count_a.max(count_b),
            "union too small for {a:?} | {b:?}: {count_union} < max({count_a}, {count_b})"
        );
    });
}

#[test]
fn node_set_boolean_equals_count_positive() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let path = generated_path(seed, 17);
        let bool_expr = format!("boolean({path})");
        let count_expr = format!("count({path})");

        let Some(Value::Bool(actual_bool)) = evaluate(&doc, ctx, &bool_expr) else {
            panic!("boolean() did not produce a boolean for {path:?}");
        };
        let Some(actual_count) = number(&doc, ctx, &count_expr) else {
            panic!("count() did not produce a number for {path:?}");
        };

        assert_eq!(
            actual_bool,
            actual_count > 0.0,
            "boolean/count law failed for {path:?}: boolean={actual_bool}, count={actual_count}"
        );
    });
}

#[test]
fn evaluating_same_expression_twice_is_stable() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let expr = xpath_expression(seed);
        let Some(first) = evaluate(&doc, ctx, &expr) else {
            return;
        };
        let second = evaluate(&doc, ctx, &expr).unwrap();

        assert!(
            values_equal(&doc, &first, &second),
            "re-evaluating {expr:?} changed result: {first:?} vs {second:?}"
        );
    });
}

#[test]
fn self_identity_and_node_count_dominates_element_count() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);

        let all_nodes = number(&doc, ctx, "count(//node())").unwrap();
        let all_elements = number(&doc, ctx, "count(//*)").unwrap();
        assert!(
            all_nodes >= all_elements,
            "count(//node())={all_nodes} must dominate count(//*)={all_elements}"
        );

        let Value::Nodes(self_nodes) = evaluate(&doc, ctx, ".").unwrap() else {
            panic!("self expression did not return a node-set");
        };
        assert_eq!(
            self_nodes,
            vec![ctx],
            "self expression did not select the context node"
        );
    });
}

#[test]
fn finite_numbers_round_trip_through_string() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let expr = xpath_expression(seed);
        let Some(Value::Num(n)) = evaluate(&doc, ctx, &expr) else {
            return;
        };
        if !n.is_finite() {
            return;
        }

        let round_trip = format!("number(string({expr}))");
        let Some(round_tripped) = number(&doc, ctx, &round_trip) else {
            return;
        };

        assert_eq!(
            round_tripped, n,
            "number/string round-trip failed for {expr:?}: {round_tripped} != {n}"
        );
    });
}

#[test]
fn union_is_commutative() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let a = generated_path(seed, 7);
        let b = generated_path(seed, 13);

        let Some(Value::Nodes(left)) = evaluate(&doc, ctx, &format!("{a} | {b}")) else {
            panic!("union did not produce a node-set: {a:?} | {b:?}");
        };
        let Some(Value::Nodes(right)) = evaluate(&doc, ctx, &format!("{b} | {a}")) else {
            panic!("union did not produce a node-set: {b:?} | {a:?}");
        };

        // A union is a set in document order, so operand order cannot show through. Deduplication
        // that keeps the first-seen node rather than the document-order-first one, or a merge
        // correct only when its left operand is already the earlier, shows up here and nowhere
        // else: both spellings have the same count, so the existing bound property cannot see it.
        assert_eq!(
            left, right,
            "union is not commutative: {a:?} | {b:?} = {left:?} but {b:?} | {a:?} = {right:?}"
        );

        // Idempotence is the same merge run against itself, which is where a merge that assumes
        // disjoint operands fails.
        let Some(Value::Nodes(doubled)) = evaluate(&doc, ctx, &format!("{a} | {a}")) else {
            panic!("union did not produce a node-set: {a:?} | {a:?}");
        };
        let Some(Value::Nodes(single)) = evaluate(&doc, ctx, a) else {
            panic!("path did not produce a node-set: {a:?}");
        };
        assert_eq!(
            doubled, single,
            "union is not idempotent for {a:?}: {doubled:?} vs {single:?}"
        );
    });
}

#[test]
fn count_agrees_with_the_length_of_the_node_set_it_counts() {
    check!().with_type::<Vec<u8>>().for_each(|seed: &Vec<u8>| {
        let doc = generated_doc(seed);
        let ctx = context_node(&doc);
        let a = generated_path(seed, 19);
        let b = generated_path(seed, 23);

        // `count(x)` is pinned against the traversal that produces `x` rather than against itself,
        // so a count that short-circuits, over-counts a shared subtree, or misses the dedup step
        // disagrees with the node-set the same expression returns.
        for expr in [a.to_owned(), format!("{a} | {b}")] {
            let Some(Value::Nodes(nodes)) = evaluate(&doc, ctx, &expr) else {
                panic!("expression did not produce a node-set: {expr:?}");
            };
            let Some(counted) = number(&doc, ctx, &format!("count({expr})")) else {
                panic!("count() did not produce a number for {expr:?}");
            };
            assert_eq!(
                counted,
                nodes.len() as f64,
                "count({expr}) = {counted} but the node-set has {} members",
                nodes.len()
            );
        }
    });
}
