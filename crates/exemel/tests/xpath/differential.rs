#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::float_cmp,
    reason = "test code"
)]
//! Differential checks: `XPath` on the mutable `Document` agrees with the compact
//! `ReadOnlyDocument` store.

use crate::legacy_dom::LegacyNavigator;
use crate::support::ro_document_element;
use bolero::check;
use exemel::dom::Document;
use exemel::dom::{ElementHandle, Navigator, NavigatorExt, NodeHandle, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};
use exemel_test_corpus::generate::{xml_document, xpath_expression};

#[derive(Debug)]
enum ComparableValue {
    Nodes(usize, Vec<String>),
    Bool(bool),
    Num(f64),
    Str(String),
    Seq(Vec<Self>),
    Rtf(String, bool),
}

fn normalize(value: Value, doc: &(impl Navigator + ?Sized)) -> ComparableValue {
    match value {
        Value::Nodes(nodes) => ComparableValue::Nodes(
            nodes.len(),
            nodes
                .iter()
                .map(|&node| doc.string_value(node).into_owned())
                .collect(),
        ),
        Value::Bool(value) => ComparableValue::Bool(value),
        Value::Num(value) => ComparableValue::Num(value),
        Value::Str(value) => ComparableValue::Str(value),
        Value::Seq(items) => {
            ComparableValue::Seq(items.into_iter().map(|item| normalize(item, doc)).collect())
        }
        Value::Rtf(value, node) => ComparableValue::Rtf(value, node.is_some()),
    }
}

fn comparable_values_equal(left: &ComparableValue, right: &ComparableValue) -> bool {
    match (left, right) {
        (ComparableValue::Nodes(left_count, left), ComparableValue::Nodes(right_count, right)) => {
            left_count == right_count && left == right
        }
        (ComparableValue::Bool(left), ComparableValue::Bool(right)) => left == right,
        (ComparableValue::Num(left), ComparableValue::Num(right)) => {
            left == right || (left.is_nan() && right.is_nan())
        }
        (ComparableValue::Str(left), ComparableValue::Str(right)) => left == right,
        (ComparableValue::Seq(left), ComparableValue::Seq(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| comparable_values_equal(left, right))
        }
        (
            ComparableValue::Rtf(left, left_has_node),
            ComparableValue::Rtf(right, right_has_node),
        ) => left == right && left_has_node == right_has_node,
        _ => false,
    }
}

const XML: &str = r#"<?xml version="1.0"?>
<catalog xmlns:p="urn:p">
  <book xml:id="b1" p:kind="fiction"><title>Alpha</title><price>10</price></book>
  <book xml:id="b2"><title>Beta</title><price>25</price><!-- rare --></book>
  <?render fast?>
  <book xml:id="b3"><title>Gamma</title><price>5</price></book>
</catalog>"#;

fn on_document(expr: &str) -> String {
    let doc = Document::parse(StringEventReader::from_str(XML)).unwrap();
    let ctx = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    XPath::compile(expr)
        .unwrap()
        .evaluate(NavigatorExt::node(&doc, ctx).expect("retained source node"))
        .unwrap()
        .into_string(&doc)
}

fn on_read_only(expr: &str) -> String {
    let doc = Document::parse(StringEventReader::from_str(XML)).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let ctx = ro_document_element(&ro);
    XPath::compile(expr)
        .unwrap()
        .evaluate(NavigatorExt::node(&ro, ctx).expect("retained source node"))
        .unwrap()
        .into_string(&ro)
}

/// Build the read-only store *directly* from source (no mutable `Document`) and evaluate on it.
fn on_read_only_direct(expr: &str) -> String {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str(XML)).unwrap();
    let ctx = ro_document_element(&ro);
    XPath::compile(expr)
        .unwrap()
        .evaluate(NavigatorExt::node(&ro, ctx).expect("retained source node"))
        .unwrap()
        .into_string(&ro)
}

/// Assert the expression evaluates to the same string on the mutable DOM and the read-only store
/// (built both by copying a `Document` and by parsing directly into the packed store).
fn both_agree(expr: &str) -> String {
    let d = on_document(expr);
    let r = on_read_only(expr);
    let rd = on_read_only_direct(expr);
    assert_eq!(
        d, r,
        "expr {expr:?} diverged: Document={d:?} ReadOnly(from_document)={r:?}"
    );
    assert_eq!(
        d, rd,
        "expr {expr:?} diverged: Document={d:?} ReadOnly(parse_str)={rd:?}"
    );
    d
}

/// Evaluate `xpath` at `node`, with the generated document's prefixes bound.
fn evaluate_generated<N: Navigator + ?Sized>(
    xpath: &XPath,
    doc: &N,
    node: NodeHandle,
) -> Option<ComparableValue> {
    let context = Context::new()
        .with_namespace("ns", "urn:x")
        .with_namespace("p", "urn:p");
    xpath
        .evaluate_with(doc.node(node).expect("retained source node"), &context)
        .ok()
        .map(|value| normalize(value, doc))
}

/// Every element of `doc` in document order.
fn generated_elements<N: Navigator + ?Sized>(
    doc: &N,
    element: Option<ElementHandle>,
) -> Vec<NodeHandle> {
    let element = element.expect("generated document element").as_node();
    match XPath::compile("descendant-or-self::*")
        .unwrap()
        .evaluate(doc.node(element).expect("retained source node"))
        .unwrap()
    {
        Value::Nodes(nodes) => nodes,
        other => panic!("element selection returned {other:?}"),
    }
}

/// A seed for another expression over the same generated document.
fn salted(seed: &[u8], salt: u32) -> Vec<u8> {
    (0u32..)
        .zip(seed)
        .map(|(i, &byte)| {
            byte ^ (salt.wrapping_mul(0x9E37_79B9) ^ i.wrapping_mul(0x85EB_CA6B)).to_le_bytes()[3]
        })
        .collect()
}

/// The namespace bindings in scope at each of `elements`, as sorted `name=uri` pairs.
fn namespace_bindings<N: Navigator + ?Sized>(doc: &N, elements: &[NodeHandle]) -> Vec<Vec<String>> {
    let axis = XPath::compile("namespace::node()").unwrap();
    let binding = XPath::compile("concat(name(), '=', string())").unwrap();
    elements
        .iter()
        .map(|&element| {
            let Value::Nodes(nodes) = axis.evaluate(doc.node(element).unwrap()).unwrap() else {
                panic!("the namespace axis returned a non-node-set");
            };
            let mut pairs: Vec<String> = nodes
                .into_iter()
                .map(
                    |node| match binding.evaluate(doc.node(node).unwrap()).unwrap() {
                        Value::Str(pair) => pair,
                        other => panic!("concat returned {other:?}"),
                    },
                )
                .collect();
            pairs.sort();
            pairs
        })
        .collect()
}

/// The bindings that `ElementRef::namespaces_in_scope` reports at each of `elements`, in the
/// form of [`namespace_bindings`].
fn in_scope_bindings<N: Navigator + ?Sized>(doc: &N, elements: &[NodeHandle]) -> Vec<Vec<String>> {
    elements
        .iter()
        .map(|&element| {
            let element = doc.node(element).unwrap().as_element().unwrap();
            let mut pairs: Vec<String> = element
                .namespaces_in_scope()
                .map(|namespace| {
                    format!(
                        "{}={}",
                        namespace.prefix().unwrap_or_default(),
                        namespace.uri()
                    )
                })
                .collect();
            pairs.sort();
            pairs
        })
        .collect()
}

/// Compare generated expressions over one generated document across every store and build path:
/// the parsed mutable document, a read-only copy of it, a read-only store parsed directly, and the
/// mutable document with materialized namespace nodes. Each expression runs at every element, so
/// relative steps reach the namespace declarations and resets deep in the document.
///
/// Without materialization, an element's namespace nodes are the declarations it inherits, so
/// `//namespace::*` visits each declaration once and two elements can share a namespace node. The
/// materialized arm therefore skips expressions with a `namespace::` step and compares the
/// namespace bindings in scope at each element instead.
fn assert_generated_stores_agree(seed: &[u8]) {
    let xml = xml_document(seed);
    let parse = || StringEventReader::from_str(&xml);
    let doc = Document::parse(parse()).unwrap();
    let copied = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let direct = ReadOnlyDocument::parse(parse()).unwrap();
    let mut materialized = Document::parse(parse()).unwrap();
    materialized.materialize_namespace_nodes().unwrap();
    let contexts = [
        generated_elements(&doc, doc.document_element_handle()),
        generated_elements(&copied, copied.document_element_handle()),
        generated_elements(&direct, direct.document_element_handle()),
        generated_elements(&materialized, materialized.document_element_handle()),
    ];
    assert!(
        contexts
            .iter()
            .all(|nodes| nodes.len() == contexts[0].len())
    );

    let bindings = namespace_bindings(&doc, &contexts[0]);
    for (name, actual) in [
        (
            "ReadOnly(from_document)",
            namespace_bindings(&copied, &contexts[1]),
        ),
        ("ReadOnly(parse)", namespace_bindings(&direct, &contexts[2])),
        (
            "materialized Document",
            namespace_bindings(&materialized, &contexts[3]),
        ),
    ] {
        assert_eq!(
            actual, bindings,
            "namespace bindings diverged on {name} for doc {xml:?}"
        );
    }
    for (name, actual) in [
        ("Document", in_scope_bindings(&doc, &contexts[0])),
        (
            "ReadOnly(from_document)",
            in_scope_bindings(&copied, &contexts[1]),
        ),
        ("ReadOnly(parse)", in_scope_bindings(&direct, &contexts[2])),
        (
            "materialized Document",
            in_scope_bindings(&materialized, &contexts[3]),
        ),
    ] {
        assert_eq!(
            actual, bindings,
            "namespaces_in_scope diverged from the namespace axis on {name} for doc {xml:?}"
        );
    }

    for salt in 0..16 {
        let expr = xpath_expression(&salted(seed, salt));
        let xpath = XPath::compile(&expr).unwrap();
        let compare_materialized = !expr.contains("namespace::");
        for (k, &context) in contexts[0].iter().enumerate() {
            let expected = evaluate_generated(&xpath, &doc, context);
            let arms = [
                (
                    "ReadOnly(from_document)",
                    evaluate_generated(&xpath, &copied, contexts[1][k]),
                ),
                (
                    "ReadOnly(parse)",
                    evaluate_generated(&xpath, &direct, contexts[2][k]),
                ),
            ]
            .into_iter()
            .chain(compare_materialized.then(|| {
                (
                    "materialized Document",
                    evaluate_generated(&xpath, &materialized, contexts[3][k]),
                )
            }));
            for (name, actual) in arms {
                let agree = match (&expected, &actual) {
                    (Some(expected), Some(actual)) => comparable_values_equal(expected, actual),
                    (None, None) => true,
                    _ => false,
                };
                assert!(
                    agree,
                    "XPath results diverged for expr {expr:?} at element {k} of doc {xml:?}: Document={expected:?}, {name}={actual:?}"
                );
            }
        }
    }
}

#[test]
fn generated_xpath_agrees_across_stores() {
    check!()
        .with_type::<Vec<u8>>()
        .for_each(|seed: &Vec<u8>| assert_generated_stores_agree(seed));
}

/// The same differential over a fixed set of seeds, so every run reaches the same namespace shapes.
#[test]
fn generated_xpath_agrees_across_stores_for_fixed_seeds() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..2_000 {
        let seed: Vec<u8> = (0..48)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_le_bytes()[0]
            })
            .collect();
        assert_generated_stores_agree(&seed);
    }
}

/// An attribute node has no children, so `attribute::node()//a` selects nothing.
///
/// The name-indexed path must not escape from attribute or namespace nodes into the owner's
/// descendants.
#[test]
fn descendants_of_attribute_and_namespace_nodes_are_empty_in_both_stores() {
    let xml = r#"<root xml:lang="en" xmlns:ns="urn:x"><c>t<!--cm--><?pi v?><a/></c></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let dom_ctx = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ro_ctx = read_only
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    for expr in [
        "attribute::node()//a",
        "attribute::node()/descendant::a",
        "attribute::node()/descendant-or-self::a",
        "attribute::node()/descendant::node()",
        "namespace::node()//a",
        "namespace::node()/descendant::a",
        "namespace::node()/descendant-or-self::a",
    ] {
        let xpath = XPath::compile(expr).unwrap();
        let dom_value = xpath
            .evaluate(NavigatorExt::node(&doc, dom_ctx).expect("retained source node"))
            .unwrap();
        let ro_value = xpath
            .evaluate(NavigatorExt::node(&read_only, ro_ctx).expect("retained source node"))
            .unwrap();

        let Value::Nodes(dom_nodes) = &dom_value else {
            panic!("{expr} did not evaluate to a node-set on the mutable store");
        };
        assert!(
            dom_nodes.is_empty(),
            "{expr} found {} descendants of a node that cannot have any",
            dom_nodes.len()
        );
        assert!(
            comparable_values_equal(
                &normalize(dom_value, &doc),
                &normalize(ro_value, &read_only)
            ),
            "{expr} diverged between the mutable and read-only stores"
        );
    }
}

/// The fix above must not blind the element-name index to real descendants: an element context
/// still resolves through the fast path, and the indexed and unindexed spellings must agree.
#[test]
fn element_contexts_find_named_descendants_through_the_index() {
    let xml = r#"<root xml:lang="en"><c><a/><b><a/></b></c></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let dom_ctx = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ro_ctx = read_only
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    for (expr, want) in [
        ("//c/descendant::a", 2),
        ("//c//a", 2),
        ("descendant::a", 2),
        ("descendant-or-self::root", 1),
        ("//b/descendant::a", 1),
    ] {
        let xpath = XPath::compile(expr).unwrap();
        let dom_value = xpath
            .evaluate(NavigatorExt::node(&doc, dom_ctx).expect("retained source node"))
            .unwrap();
        let ro_value = xpath
            .evaluate(NavigatorExt::node(&read_only, ro_ctx).expect("retained source node"))
            .unwrap();

        let Value::Nodes(dom_nodes) = &dom_value else {
            panic!("{expr} did not evaluate to a node-set on the mutable store");
        };
        assert_eq!(dom_nodes.len(), want, "{expr} matched the wrong node count");
        assert!(
            comparable_values_equal(
                &normalize(dom_value, &doc),
                &normalize(ro_value, &read_only)
            ),
            "{expr} diverged between the mutable and read-only stores"
        );
    }
}

/// `XPath` 1.0 §2.2 makes both sibling axes empty for attribute and namespace nodes because they are
/// owned by, rather than children of, their element.
#[test]
fn sibling_axes_are_empty_for_attribute_and_namespace_nodes() {
    let xml = r#"<root xmlns:ns="urn:x"><b y="two" ns:z="z" xml:lang="en-US">t</b></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let dom_ctx = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ro_ctx = read_only
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    for expr in [
        "//b/attribute::node()/following-sibling::node()",
        "//b/attribute::node()/preceding-sibling::node()",
        "//b/namespace::node()/following-sibling::node()",
        "//b/namespace::node()/preceding-sibling::node()",
        "node()//attribute::node()/following-sibling::node()[position()>1]",
    ] {
        let xpath = XPath::compile(expr).unwrap();
        let dom_value = xpath
            .evaluate(NavigatorExt::node(&doc, dom_ctx).expect("retained source node"))
            .unwrap();
        let ro_value = xpath
            .evaluate(NavigatorExt::node(&read_only, ro_ctx).expect("retained source node"))
            .unwrap();

        let Value::Nodes(dom_nodes) = &dom_value else {
            panic!("{expr} did not evaluate to a node-set on the mutable store");
        };
        assert!(
            dom_nodes.is_empty(),
            "{expr} found {} siblings of a node that cannot have any",
            dom_nodes.len()
        );
        assert!(
            comparable_values_equal(
                &normalize(dom_value, &doc),
                &normalize(ro_value, &read_only)
            ),
            "{expr} diverged between the mutable and read-only stores"
        );
    }
}

/// The sibling-axis guard must not affect ordinary element and text siblings.
#[test]
fn sibling_axes_work_for_element_and_text_nodes() {
    let xml = "<root><a/>t<b/><c/></root>";
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let read_only = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let dom_ctx = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let ro_ctx = read_only
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();

    for (expr, want) in [
        ("a/following-sibling::node()", 3),
        ("c/preceding-sibling::node()", 3),
        ("a/following-sibling::b", 1),
        ("text()/following-sibling::node()", 2),
        ("text()/preceding-sibling::node()", 1),
    ] {
        let xpath = XPath::compile(expr).unwrap();
        let dom_value = xpath
            .evaluate(NavigatorExt::node(&doc, dom_ctx).expect("retained source node"))
            .unwrap();
        let ro_value = xpath
            .evaluate(NavigatorExt::node(&read_only, ro_ctx).expect("retained source node"))
            .unwrap();

        let Value::Nodes(dom_nodes) = &dom_value else {
            panic!("{expr} did not evaluate to a node-set on the mutable store");
        };
        assert_eq!(dom_nodes.len(), want, "{expr} matched the wrong node count");
        assert!(
            comparable_values_equal(
                &normalize(dom_value, &doc),
                &normalize(ro_value, &read_only)
            ),
            "{expr} diverged between the mutable and read-only stores"
        );
    }
}

#[test]
fn identical_results_on_document_and_read_only() {
    for expr in [
        "count(//book)",
        "//book[2]/title",
        "//book[price > 8]/title",
        "sum(//price)",
        "//book[@id='b3']/title",
        "name(//book[1])",
        "namespace-uri(//book[1])",
        "local-name(//book[1])",
        "normalize-space(//title[1])",
        "//title[last()]",
        "count(//book/@xml:id)",
        "id('b2')/title",
        "count(//comment())",
        "count(//processing-instruction())",
        "count(//title/ancestor::book)",
        "count(/catalog//*)",
        "count(//node())",
        "count(//book[1]/following::book)",
        "string((//price)[3])",
        "count(descendant-or-self::book)",
    ] {
        both_agree(expr);
    }
}

#[test]
fn spot_check_known_values() {
    assert_eq!(both_agree("count(//book)"), "3");
    assert_eq!(both_agree("//book[2]/title"), "Beta");
    assert_eq!(both_agree("sum(//price)"), "40");
    assert_eq!(both_agree("id('b2')/title"), "Beta");
    assert_eq!(both_agree("name(//book[1])"), "book");
    assert_eq!(both_agree("count(//comment())"), "1");
    assert_eq!(both_agree("string((//price)[3])"), "5");
}

/// The in-scope walk of an element without materialized namespace nodes starts at the nearest
/// declaration. The namespace axis is a forward axis, so its proximity positions still follow
/// document order and agree with the positions of the sorted node-set.
#[test]
fn namespace_axis_positions_follow_document_order_in_every_store() {
    const XML: &str =
        "<a xmlns:x='urn:x' xmlns:y='urn:y'><b xmlns:p='urn:p'><c xmlns:q='urn:q'/></b></a>";
    let parse = || StringEventReader::from_str(XML);
    let document = Document::parse(parse()).unwrap();
    let copied =
        ReadOnlyDocument::from_document(&document).expect("document fits read-only storage");
    let direct = ReadOnlyDocument::parse(parse()).unwrap();
    let mut materialized = Document::parse(parse()).unwrap();
    materialized.materialize_namespace_nodes().unwrap();

    assert_namespace_positions(&document, document.document_element_handle());
    assert_namespace_positions(&copied, copied.document_element_handle());
    assert_namespace_positions(&direct, direct.document_element_handle());
    assert_namespace_positions(&materialized, materialized.document_element_handle());
}

fn assert_namespace_positions<N: Navigator + ?Sized>(doc: &N, element: Option<ElementHandle>) {
    let evaluate = |context: NodeHandle, expr: &str| {
        XPath::compile(expr)
            .unwrap()
            .evaluate(doc.node(context).expect("retained source node"))
            .unwrap()
    };
    let Value::Nodes(found) = evaluate(element.unwrap().as_node(), "descendant::c") else {
        panic!("descendant::c selects nodes");
    };
    let c = found[0];
    let Value::Num(size) = evaluate(c, "count(namespace::node())") else {
        panic!("count returns a number");
    };
    let mut uris = Vec::new();
    for k in (1u32..).take_while(|&k| f64::from(k) <= size) {
        assert_eq!(
            evaluate(
                c,
                &format!("count(namespace::node()[{k}] | (namespace::node())[{k}])")
            ),
            Value::Num(1.0),
            "namespace::node()[{k}] differs from (namespace::node())[{k}]"
        );
        let uri = evaluate(c, &format!("string(namespace::node()[{k}])")).into_string(doc);
        if uri.starts_with("urn:") {
            uris.push(uri);
        }
    }
    assert_eq!(uris, ["urn:x", "urn:y", "urn:p", "urn:q"]);
}
