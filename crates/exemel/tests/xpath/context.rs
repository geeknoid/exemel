#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! The evaluation `Context`: variables, namespaces, focus, and context root.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::doc;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, FunctionRegistry, Value, XPath};
use std::sync::Arc;

#[test]
fn namespace_context_name_test() {
    let d = doc(r#"<r xmlns:p="urn:x"><p:a/><p:a/><b/></r>"#);
    let ctx = Context::new().with_namespace("q", "urn:x");
    let xp = XPath::compile("//q:a").unwrap();
    assert!(
        xp.evaluate_with(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            &ctx
        )
        .unwrap()
        .to_boolean()
    );
    if let Value::Nodes(v) = xp
        .evaluate_with(
            NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            &ctx,
        )
        .unwrap()
    {
        assert_eq!(v.len(), 2);
    } else {
        panic!();
    }
}

#[test]
fn root_confines_absolute_paths_to_a_subtree() {
    // With a context-root override, absolute `/` and `//` start from that node's subtree instead of
    // the document root — the mechanism XSD 1.1 uses to confine an xs:assert to the assessed element.
    let d = doc(r"<root><a><x/></a><x/></root>");
    let a = d
        .cursor_first_child(
            d.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap();
    let xp = XPath::compile("count(//x)").unwrap();
    // Document-rooted: both x elements are visible.
    assert_eq!(
        xp.evaluate(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap()
            .to_number(&d),
        2.0
    );
    // Subtree-confined to `a`: only the nested x is visible.
    let ctx = Context::new().with_context_root(a);
    assert_eq!(
        xp.evaluate_with(
            NavigatorExt::node(&d, a).expect("retained source node"),
            &ctx
        )
        .unwrap()
        .to_number(&d),
        1.0
    );
}

#[test]
fn default_focus_range_and_sequence_cardinality_are_exact() {
    let document = doc("<r/>");
    let root = document.root_handle().as_node();

    assert_eq!(
        XPath::compile("position()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("last()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(1 to 1)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(2 to 4)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Num(3.0)
    );
    assert_eq!(
        XPath::compile("count(2 to 1)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Num(0.0)
    );

    let untyped_value = Context::new().with_variable("value", Value::Str("text".to_string()));
    assert!(
        XPath::compile("$value instance of xs:untypedAtomic")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&document, root).expect("retained source node"),
                &untyped_value
            )
            .unwrap()
            .to_boolean()
    );
}

#[test]
fn root_confines_absolute_child_steps() {
    let document = doc("<doc><scope><inside/></scope><outside/></doc>");
    let scope = document
        .child_elements(
            document
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let context = Context::new().with_context_root(scope);

    assert_eq!(
        XPath::compile("count(/inside)")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&document, scope).expect("retained source node"),
                &context
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(/outside)")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&document, scope).expect("retained source node"),
                &context
            )
            .unwrap(),
        Value::Num(0.0)
    );
}

#[test]
fn explicit_focus_is_checked_and_does_not_modify_context() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let context = Context::new().try_with_position(1, 2).unwrap();
    let query = XPath::compile("position() = 2 and last() = 3").unwrap();
    let bound = XPath::compile("position() = 2 and last() = 3")
        .unwrap()
        .bind(&Arc::new(FunctionRegistry::<()>::new()))
        .unwrap();
    assert_eq!(
        query
            .evaluate_at(doc.root().as_node(), &context, 2, 3)
            .unwrap(),
        Value::Bool(true)
    );
    assert!(
        query
            .evaluate_boolean_at(doc.root().as_node(), &context, 2, 3)
            .unwrap()
    );
    assert_eq!(
        bound
            .evaluate_at(doc.root().as_node(), &context, &(), 2, 3)
            .unwrap(),
        Value::Bool(true)
    );
    assert!(
        bound
            .evaluate_boolean_at(doc.root().as_node(), &context, &(), 2, 3)
            .unwrap()
    );
    assert_eq!((context.position(), context.size()), (1, 2));
    assert!(
        !query
            .evaluate_boolean_with(doc.root().as_node(), &context)
            .unwrap()
    );

    for (position, size) in [(0, 0), (0, 1), (1, 0), (3, 2)] {
        assert!(Context::new().try_with_position(position, size).is_err());
        assert!(
            query
                .evaluate_at(doc.root().as_node(), &context, position, size)
                .is_err()
        );
        assert!(
            query
                .evaluate_boolean_at(doc.root().as_node(), &context, position, size)
                .is_err()
        );
        assert!(
            bound
                .evaluate_at(doc.root().as_node(), &context, &(), position, size)
                .is_err()
        );
        assert!(
            bound
                .evaluate_boolean_at(doc.root().as_node(), &context, &(), position, size)
                .is_err()
        );
    }
    for (position, size) in [(1, 1), (1, 3), (3, 3)] {
        let focus = Context::new().try_with_position(position, size).unwrap();
        assert_eq!((focus.position(), focus.size()), (position, size));
    }
}

#[test]
fn accessors_follow_lookup_shadowing_and_clone_semantics() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let original = Context::new()
        .with_namespace("p", "urn:settings")
        .with_default_element_namespace("urn:elements")
        .with_variable("{urn:settings}limit", Value::Num(20.0))
        .with_context_root(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let changed = original
        .clone()
        .with_namespace("q", "urn:settings")
        .with_variable("p:limit", Value::Num(10.0))
        .with_variable("p:limit", Value::Num(5.0))
        .with_namespace("xml", "urn:ignored");

    assert_eq!(original.namespace("q"), None);
    assert_eq!(changed.namespace("q"), Some("urn:settings"));
    assert_eq!(
        changed.namespace("xml"),
        Some("http://www.w3.org/XML/1998/namespace")
    );
    assert_eq!(original.variable("p:limit"), Some(&Value::Num(20.0)));
    assert_eq!(changed.variable("p:limit"), Some(&Value::Num(5.0)));
    assert_eq!(changed.variable("q:limit"), Some(&Value::Num(20.0)));
    assert_eq!(changed.variable("missing"), None);
    assert_eq!(changed.default_element_namespace(), Some("urn:elements"));
    assert_eq!(
        changed.context_root(),
        doc.document_element_handle().map(ElementHandle::as_node)
    );
    assert_eq!(Context::new().default_element_namespace(), None);
    assert_eq!(Context::new().context_root(), None);
    assert_eq!((Context::new().position(), Context::new().size()), (1, 1));
    assert_eq!(
        XPath::compile("$p:limit + $q:limit")
            .unwrap()
            .evaluate_number_with(doc.root().as_node(), &changed)
            .unwrap(),
        25.0
    );
}
