#![expect(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! Host functions: `FunctionRegistry`, `BoundXPath`, and function-name resolution.

use crate::support::{doc, root};

use core::hash;
use exemel::dom::Document;
use exemel::dom::NodeRef;
use exemel::dom::{NamespaceAxisView, Navigator, NavigatorExt, NodeHandle};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
use std::cell::Cell;
use std::sync::Arc;

struct HostFunctions {
    origin: NodeHandle,
    context: NodeHandle,
}

#[test]
fn public_function_resolver_entry_points_use_context() {
    let d = doc("<r><a>one</a><b>two</b></r>");
    let a = XPath::compile("/r/a")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    let b = XPath::compile("/r/b")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    let ctx = Context::new().with_position(2, 5);
    let host = HostFunctions {
        origin: a,
        context: a,
    };
    let functions = Arc::new(
        FunctionRegistry::<HostFunctions>::new()
            .register("current", Arity::Exactly(0), |host, _, node| {
                Ok(Value::Bool(node.handle() == host.origin))
            })
            .unwrap()
            .register("ctxnode", Arity::Exactly(0), |host, _, node| {
                Ok(Value::Bool(node.handle() == host.context))
            })
            .unwrap()
            .register("echo", Arity::Exactly(1), |_, args, _| Ok(args[0].clone()))
            .unwrap(),
    );

    let positional = XPath::compile("position() = 2 and last() = 5 and echo('ok') = 'ok'")
        .unwrap()
        .bind(&functions)
        .unwrap();
    assert!(
        positional
            .evaluate(
                NavigatorExt::node(&d, a).expect("retained source node"),
                &ctx,
                &host
            )
            .unwrap()
            .to_boolean()
    );

    let host_b = HostFunctions {
        origin: b,
        context: b,
    };
    let overridden = XPath::compile("position() = 3 and last() = 7 and ctxnode()")
        .unwrap()
        .bind(&functions)
        .unwrap();
    assert!(
        overridden
            .evaluate_at(
                NavigatorExt::node(&d, b).expect("retained source node"),
                &ctx,
                &host_b,
                3,
                7
            )
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("false() or current()")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate_boolean_at(
                NavigatorExt::node(&d, b).expect("retained source node"),
                &ctx,
                &host_b,
                1,
                1
            )
            .unwrap()
    );
    assert!(
        XPath::compile("position() = 2 and last() = 5 and current()")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate_boolean(
                NavigatorExt::node(&d, a).expect("retained source node"),
                &ctx,
                &host
            )
            .unwrap()
    );
    // False-valued expressions must return Ok(false), not a stubbed Ok(true).
    assert!(
        !XPath::compile("current() and false()")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate_boolean_at(
                NavigatorExt::node(&d, b).expect("retained source node"),
                &ctx,
                &host_b,
                1,
                1
            )
            .unwrap()
    );
    assert!(
        !XPath::compile("current() and false()")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate_boolean(
                NavigatorExt::node(&d, a).expect("retained source node"),
                &ctx,
                &host
            )
            .unwrap()
    );
    // `current()` resolves to the ORIGIN node even when evaluated at a different context node
    // (inside a predicate). With origin == root, it holds for every child, so all are selected.
    let host_root = HostFunctions {
        origin: root(&d),
        context: root(&d),
    };
    assert_eq!(
        XPath::compile("count(/r/*[current()])")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &ctx,
                &host_root
            )
            .unwrap()
            .to_number(&d),
        2.0
    );
    assert!(
        XPath::compile("missing()")
            .unwrap()
            .bind(&functions)
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, a).expect("retained source node"),
                &ctx,
                &host
            )
            .is_err()
    );
}

#[test]
fn host_current_function_receives_the_evaluation_origin() {
    let functions = Arc::new(
        FunctionRegistry::<()>::new()
            .register("current", Arity::Exactly(0), |(), _, node| {
                Ok(Value::Nodes(vec![node.handle()]))
            })
            .unwrap()
            .register("here", Arity::Exactly(0), |(), _, node| {
                Ok(Value::Nodes(vec![node.handle()]))
            })
            .unwrap(),
    );
    let document = doc("<r><a/><a/></r>");
    let selected = XPath::compile("count(/r/a[count(. | current()) = 2])")
        .unwrap()
        .bind(&functions)
        .unwrap()
        .evaluate(
            NavigatorExt::node(&document, document.root_handle().as_node())
                .expect("retained source node"),
            &Context::new(),
            &(),
        )
        .unwrap();

    assert_eq!(selected, Value::Num(2.0));

    let contextual = XPath::compile("count(/r/a[count(. | here()) = 1])")
        .unwrap()
        .bind(&functions)
        .unwrap()
        .evaluate(
            NavigatorExt::node(&document, document.root_handle().as_node())
                .expect("retained source node"),
            &Context::new(),
            &(),
        )
        .unwrap();
    assert_eq!(contextual, Value::Num(2.0));
}

#[test]
fn function_names_are_validated_but_resolved_lexically() {
    fn assert_hash<T: hash::Hash>() {}
    assert_hash::<Arity>();
    for name in [
        "", "1bad", "bad name", ":local", "prefix:", "a:b:c", "prefix:*",
    ] {
        assert!(
            FunctionRegistry::<()>::new()
                .register(name, Arity::Any, |(), _, _| Ok(Value::Bool(true)))
                .is_err()
        );
    }

    let registry = Arc::new(
        FunctionRegistry::<f64>::new()
            .register(
                String::from("ext:scale"),
                Arity::Exactly(0),
                |host, _, _| Ok(Value::Num(*host)),
            )
            .unwrap()
            .register("café", Arity::Exactly(0), |_, _, _| Ok(Value::Num(1.0)))
            .unwrap(),
    );
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let context = Context::new()
        .with_namespace("ext", "urn:host")
        .with_namespace("other", "urn:host");
    assert_eq!(
        XPath::compile("ext:scale() + café()")
            .unwrap()
            .bind(&registry)
            .unwrap()
            .evaluate_number(doc.root().as_node(), &context, &4.0)
            .unwrap(),
        5.0
    );
    assert!(
        XPath::compile("other:scale()")
            .unwrap()
            .bind(&registry)
            .unwrap()
            .evaluate_number(doc.root().as_node(), &context, &4.0)
            .is_err()
    );
}

#[test]
fn undeclared_functions_fail_consistently_without_hiding_argument_errors() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let context = Context::new();
    let registry = Arc::new(FunctionRegistry::<()>::new());
    let unbound = XPath::compile("missing()").unwrap();
    let bound = XPath::compile("missing()")
        .unwrap()
        .bind(&registry)
        .unwrap();
    for error in [
        unbound.evaluate(doc.root().as_node()).unwrap_err(),
        unbound.evaluate_string(doc.root().as_node()).unwrap_err(),
        unbound.evaluate_number(doc.root().as_node()).unwrap_err(),
        unbound.evaluate_boolean(doc.root().as_node()).unwrap_err(),
        bound
            .evaluate(doc.root().as_node(), &context, &())
            .unwrap_err(),
        bound
            .evaluate_string(doc.root().as_node(), &context, &())
            .unwrap_err(),
        bound
            .evaluate_number(doc.root().as_node(), &context, &())
            .unwrap_err(),
        bound
            .evaluate_boolean(doc.root().as_node(), &context, &())
            .unwrap_err(),
    ] {
        assert!(
            error
                .to_string()
                .contains("undeclared host function 'missing'")
        );
    }
    for expression in ["false() and missing()", "true() or missing()"] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate_boolean(doc.root().as_node())
                .unwrap(),
            XPath::compile(expression)
                .unwrap()
                .bind(&registry)
                .unwrap()
                .evaluate_boolean(doc.root().as_node(), &context, &())
                .unwrap()
        );
    }
    let error = XPath::compile("missing($unbound)")
        .unwrap()
        .evaluate(doc.root().as_node())
        .unwrap_err();
    assert!(error.to_string().contains("unbound variable '$unbound'"));
    let error = XPath::compile("missing($unbound)")
        .unwrap()
        .bind(&registry)
        .unwrap()
        .evaluate(doc.root().as_node(), &context, &())
        .unwrap_err();
    assert!(error.to_string().contains("unbound variable '$unbound'"));
}

#[test]
fn registered_function_argument_errors_skip_the_callback() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let registry = Arc::new(
        FunctionRegistry::<Cell<u32>>::new()
            .register("echo", Arity::Exactly(1), |calls, args, _| {
                calls.set(calls.get() + 1);
                Ok(args[0].clone())
            })
            .unwrap(),
    );
    let calls = Cell::new(0);
    let error = XPath::compile("echo($unbound)")
        .unwrap()
        .bind(&registry)
        .unwrap()
        .evaluate(doc.root().as_node(), &Context::new(), &calls)
        .unwrap_err();
    assert!(error.to_string().contains("unbound variable '$unbound'"));
    assert_eq!(calls.get(), 0);
}

#[test]
fn callbacks_keep_the_namespace_source_of_the_context() -> exemel::Result<()> {
    let document = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:p'><child/></r>",
    ))?;
    let source = NamespaceAxisView::new(&document)?;
    let child = source
        .document_element()
        .and_then(|root| root.as_node().child_elements().next())
        .expect("child fixture");
    let functions = Arc::new(FunctionRegistry::<()>::new().register(
        "inherited",
        Arity::Exactly(0),
        |(), _, context| {
            let namespace = context
                .as_element()
                .expect("element context")
                .namespaces_in_scope()
                .find(|namespace| namespace.as_node().namespace_node_name() == Some("p"))
                .expect("inherited namespace");
            Ok(Value::Nodes(vec![namespace.as_node().handle()]))
        },
    )?);
    let expression = XPath::compile("inherited()")?.bind(&functions)?;
    let nodes = expression.select_nodes(child.as_node(), &Context::new(), &())?;
    assert_eq!(nodes.len(), 1);
    let namespace = source.resolve(nodes[0])?;
    assert_eq!(namespace.namespace_node_name(), Some("p"));
    assert_eq!(
        namespace.parent().map(NodeRef::handle),
        Some(child.as_node().handle())
    );
    document
        .resolve(nodes[0])
        .expect_err("namespace identities belong to the namespace view");
    Ok(())
}

#[test]
fn filters_sort_a_host_function_node_set_into_document_order() {
    let document = doc("<r><a/><b/></r>");
    let at = NavigatorExt::node(&document, root(&document)).expect("retained source node");
    let children = XPath::compile("/r/*").unwrap().select_nodes(at).unwrap();
    let (a, b) = (children[0], children[1]);
    let functions = Arc::new(
        FunctionRegistry::<()>::new()
            .register("shuffled", Arity::Exactly(0), move |(), _, _| {
                Ok(Value::Nodes(vec![b, a, b]))
            })
            .unwrap(),
    );
    let filtered = XPath::compile("shuffled()[name()]")
        .unwrap()
        .bind(&functions)
        .unwrap()
        .evaluate(at, &Context::new(), &())
        .unwrap();
    assert_eq!(filtered, Value::Nodes(vec![a, b]));
}

#[test]
fn function_registry_iter_formats_debug_and_exhausts_in_reverse() {
    let registry = FunctionRegistry::<()>::new()
        .register("alpha", Arity::Exactly(0), |(), _, _| Ok(Value::Num(1.0)))
        .unwrap()
        .register("beta", Arity::Exactly(0), |(), _, _| Ok(Value::Num(2.0)))
        .unwrap();
    let mut iter = registry.iter();
    assert_eq!(
        format!("{iter:?}"),
        "FunctionRegistryIter { remaining: 2, .. }"
    );
    assert_eq!(iter.next_back(), Some("beta"));
    assert_eq!(
        format!("{iter:?}"),
        "FunctionRegistryIter { remaining: 1, .. }"
    );
    assert_eq!(iter.next_back(), Some("alpha"));
    assert_eq!(iter.next_back(), None);
    assert_eq!(iter.next_back(), None);
    assert_eq!(
        format!("{iter:?}"),
        "FunctionRegistryIter { remaining: 0, .. }"
    );
}
