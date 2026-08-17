#![expect(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! The `XPath` evaluation API: selection and conversion helpers, the `evaluate` convenience
//! function, and input validation.

#[cfg(feature = "readonly-dom")]
use crate::support::ro_document_element;
use crate::support::{count, doc, nodes, number, root, string};
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "readonly-dom")]
use exemel::xpath::string_range;
use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath, evaluate};
use std::sync::Arc;

#[test]
fn string_conversion_skips_retained_text_nodes_emptied_by_public_edits() {
    for (empty_first, empty_last, expected) in [
        (false, false, "headtail"),
        (true, false, "tail"),
        (false, true, "head"),
        (true, true, ""),
    ] {
        let mut d = doc("<r>head<a/>tail</r>");
        let texts = XPath::compile("/r/text()")
            .unwrap()
            .select_nodes(d.root().as_node())
            .unwrap();
        assert_eq!(texts.len(), 2);
        for (text, empty) in texts.into_iter().zip([empty_first, empty_last]) {
            if empty {
                d.edit(text).unwrap().set_value("").unwrap();
            }
        }
        assert_eq!(count(&d, "/r/text()"), 2);
        assert_eq!(string(&d, "string(/r)"), expected);
    }
}

#[test]
fn xpath10_whitespace_is_xml_s_only_and_operand_errors_propagate() {
    let d = doc(r#"<r><a xml:id="a"/><b xml:id="b"/></r>"#);

    // XPath expression whitespace is XML S only; NBSP is not a token separator.
    assert!(XPath::compile("1\u{a0}+1").is_err());

    // id() also tokenizes IDREFS on XML S only, not Unicode whitespace such as NBSP.
    assert_eq!(count(&d, "id('a b')"), 2);
    assert_eq!(count(&d, "id('a\u{a0}b')"), 0);

    // Boolean use of union is not a short-circuiting boolean OR: both operands are evaluated.
    assert!(
        XPath::compile("boolean(/r/a | $missing)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .is_err()
    );
    assert!(
        XPath::compile("/r/a[/r/a | $missing]")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .is_err()
    );

    // Extension-function fallback still evaluates arguments, so variable errors are not hidden.
    assert!(
        XPath::compile("unknown-function($missing)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .is_err()
    );
}

#[test]
fn variables_filters_and_library_entry_points() {
    let d = doc("<r><a><b>one</b></a><a><b>two</b></a></r>");
    let ctx = Context::new()
        .with_variable("flag", Value::Bool(true))
        .with_variable("which", Value::Num(2.0));
    let xp = XPath::compile("$flag and $which = 2").unwrap();
    assert!(
        xp.evaluate_with(
            NavigatorExt::node(&d, root(&d)).expect("retained source node"),
            &ctx
        )
        .unwrap()
        .to_boolean()
    );
    assert!(
        XPath::compile("$missing")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .is_err()
    );

    assert_eq!(nodes(&d, "(/r/a)[2]").len(), 1);
    assert_eq!(string(&d, "(/r/a)[2]/b"), "two");
    assert_eq!(string(&d, "(/r/a)"), "one");
    for expression in [
        "'not nodes'/a",
        "count('not nodes')",
        "1",
        "1 | /r",
        "/r | 'not nodes'",
        "(true())[1]",
    ] {
        let error = XPath::compile(expression)
            .unwrap()
            .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap_err();
        assert!(
            error.context().unwrap().contains("node-set"),
            "{expression}: {error}"
        );
    }
    assert_eq!(nodes(&d, "/r/missing").len(), 0);
    assert_eq!(number(&d, "count('not nodes')"), 1.0);

    assert!(evaluate(&d, "self::r").unwrap().to_boolean());
    assert!(evaluate(&d, "(").is_err());
    assert_eq!(
        evaluate(&Document::new().unwrap(), "string()")
            .unwrap()
            .into_string(&d),
        "",
    );
}

#[test]
fn node_selection_distinguishes_empty_sets_from_every_other_value_kind() {
    let doc = Document::parse(StringEventReader::from_str("<root><item/></root>")).unwrap();
    let query = XPath::compile("$result").unwrap();
    let bound = XPath::compile("$result")
        .unwrap()
        .bind(&Arc::new(FunctionRegistry::<()>::new()))
        .unwrap();

    for (value, kind) in [
        (Value::Bool(false), "boolean"),
        (Value::Num(42.0), "number"),
        (Value::Str(String::new()), "string"),
        (Value::Seq(Vec::new()), "sequence"),
        (Value::Rtf(String::new(), None), "result-tree fragment"),
    ] {
        let context = Context::new().with_variable("result", value);
        let error = query
            .select_nodes_with(doc.root().as_node(), &context)
            .unwrap_err();
        assert!(error.to_string().contains(&format!("got {kind}")));
        let error = bound
            .select_nodes(doc.root().as_node(), &context, &())
            .unwrap_err();
        assert!(error.to_string().contains(&format!("got {kind}")));
    }

    for nodes in [
        Vec::new(),
        vec![
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ],
    ] {
        let context = Context::new().with_variable("result", Value::Nodes(nodes.clone()));
        assert_eq!(
            query
                .select_nodes_with(doc.root().as_node(), &context)
                .unwrap(),
            nodes
        );
        assert_eq!(
            bound
                .select_nodes(doc.root().as_node(), &context, &())
                .unwrap(),
            nodes
        );
    }
    assert_eq!(
        XPath::compile("/root/missing")
            .unwrap()
            .select_nodes(doc.root().as_node())
            .unwrap(),
        Vec::new()
    );
    assert!(
        XPath::compile("42")
            .unwrap()
            .select_nodes(doc.root().as_node())
            .is_err()
    );
}

#[test]
fn bound_and_unbound_helpers_use_the_same_conversion_rules() {
    let doc = Document::parse(StringEventReader::from_str(
        "<root><item>12</item><item>30</item></root>",
    ))
    .unwrap();
    let context = Context::new().with_variable("value", Value::Num(7.0));
    let registry = Arc::new(FunctionRegistry::<()>::new());
    for expression in [
        "/root/item",
        "/root/missing",
        "'invalid'",
        "$value",
        "false()",
    ] {
        let query = XPath::compile(expression).unwrap();
        let bound = XPath::compile(expression).unwrap().bind(&registry).unwrap();
        let value = query.evaluate_with(doc.root().as_node(), &context).unwrap();
        assert_eq!(
            query
                .evaluate_string_with(doc.root().as_node(), &context)
                .unwrap(),
            value.to_string_value(&doc)
        );
        assert_eq!(
            bound
                .evaluate_string(doc.root().as_node(), &context, &())
                .unwrap(),
            value.to_string_value(&doc)
        );
        assert_eq!(
            query
                .evaluate_boolean_with(doc.root().as_node(), &context)
                .unwrap(),
            value.to_boolean()
        );
        assert_eq!(
            bound
                .evaluate_boolean(doc.root().as_node(), &context, &())
                .unwrap(),
            value.to_boolean()
        );
        let expected = value.to_number(&doc);
        for actual in [
            query
                .evaluate_number_with(doc.root().as_node(), &context)
                .unwrap(),
            bound
                .evaluate_number(doc.root().as_node(), &context, &())
                .unwrap(),
        ] {
            assert!(actual == expected || (actual.is_nan() && expected.is_nan()));
        }
    }
    let items = XPath::compile("/root/item").unwrap();
    assert_eq!(items.evaluate_number(doc.root().as_node()).unwrap(), 12.0);
    assert!(items.evaluate_boolean(doc.root().as_node()).unwrap());
    let selected = items.select_nodes(doc.root().as_node()).unwrap();
    assert_eq!(
        XPath::compile("/root/item")
            .unwrap()
            .bind(&registry)
            .unwrap()
            .select_nodes(doc.root().as_node(), &context, &())
            .unwrap(),
        selected
    );
}

#[test]
fn helpers_preserve_dynamic_and_host_errors_and_boolean_short_circuiting() {
    let doc = Document::parse(StringEventReader::from_str("<root/>")).unwrap();
    let context = Context::new();
    let registry = Arc::new(
        FunctionRegistry::<()>::new()
            .register("fail", Arity::Exactly(0), |(), _, _| {
                Err(Error::well_formedness(Position::START).with_context("host failure"))
            })
            .unwrap(),
    );
    for expression in ["$missing", "fail()"] {
        let bound = XPath::compile(expression).unwrap().bind(&registry).unwrap();
        for error in [
            bound
                .select_nodes(doc.root().as_node(), &context, &())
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
            let message = error.to_string();
            assert!(message.contains(if expression == "fail()" {
                "host failure"
            } else {
                "unbound variable"
            }));
        }
    }
    for (expression, expected) in [
        ("false() and $missing", false),
        ("true() or $missing", true),
    ] {
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .evaluate_boolean(doc.root().as_node())
                .unwrap(),
            expected
        );
        assert_eq!(
            XPath::compile(expression)
                .unwrap()
                .bind(&registry)
                .unwrap()
                .evaluate_boolean(doc.root().as_node(), &context, &())
                .unwrap(),
            expected
        );
    }
    assert!(
        XPath::compile("true() and $missing")
            .unwrap()
            .evaluate_boolean(doc.root().as_node())
            .is_err()
    );
    assert!(
        XPath::compile("$missing")
            .unwrap()
            .evaluate_number(doc.root().as_node())
            .is_err()
    );
}

#[test]
fn foreign_retained_inputs_return_errors() -> exemel::Result<()> {
    let document = Document::parse(StringEventReader::from_str("<r/>"))?;
    let foreign = Document::parse(StringEventReader::from_str("<other/>"))?;
    let foreign_root = foreign.root().as_node().handle();
    let expression = XPath::compile("$nodes")?;
    for value in [
        Value::Nodes(vec![foreign_root]),
        Value::Seq(vec![Value::Seq(vec![Value::Nodes(vec![foreign_root])])]),
        Value::Rtf(String::new(), Some(foreign_root)),
    ] {
        let context = Context::new().with_variable("nodes", value);
        let error = expression
            .evaluate_with(document.root().as_node(), &context)
            .expect_err("foreign retained values must be rejected");
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
    }
    let context = Context::new().with_context_root(foreign_root);
    let error = XPath::compile("/")?
        .evaluate_with(document.root().as_node(), &context)
        .expect_err("foreign context roots must be rejected");
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    let functions = Arc::new(FunctionRegistry::<()>::new().register(
        "foreign",
        Arity::Exactly(0),
        move |(), _, _| Ok(Value::Nodes(vec![foreign_root])),
    )?);
    let expression = XPath::compile("foreign()")?.bind(&functions)?;
    let error = expression
        .evaluate(document.root().as_node(), &Context::new(), &())
        .expect_err("foreign callback results must be rejected");
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    Ok(())
}

#[cfg(feature = "readonly-dom")]
#[test]
fn convenience_evaluation_and_string_ranges_accept_read_only_documents() {
    let ro = ReadOnlyDocument::parse(StringEventReader::from_str("<p>café café</p>")).unwrap();
    let element = ro_document_element(&ro);
    assert_eq!(
        evaluate(&ro, "string(/p)").unwrap().into_string(&ro),
        "café café"
    );

    let ranges = string_range(
        NavigatorExt::node(&ro, element).expect("retained source position"),
        "café",
        None,
        None,
    );
    assert_eq!(ranges.len(), 2);
    assert_eq!(
        (ranges[0].start().offset(), ranges[0].end().offset()),
        (0, 4)
    );
    assert_eq!(
        (ranges[1].start().offset(), ranges[1].end().offset()),
        (5, 9)
    );
}

#[cfg(feature = "xpath")]
#[test]
fn nodeset_equality_does_not_cache_values_from_a_custom_provider() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::Navigator as _;
    use exemel::dom::SourceDocument;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let xml = format!(
        "<r>{}{}</r>",
        "<a>match</a>".repeat(32),
        "<b>inner</b>".repeat(8)
    );
    let mut provider = TinyDocument::parse_provider(&xml);
    provider.changing_text_reads = Some(AtomicUsize::new(0));
    let source = SourceDocument::new(&provider).unwrap();
    let reads = provider.changing_text_reads.as_ref().unwrap();
    reads.store(0, AtomicOrdering::Relaxed);
    assert_eq!(
        XPath::compile("/r/a = /r/b")
            .unwrap()
            .evaluate(source.root())
            .unwrap(),
        Value::Bool(true)
    );
    assert_eq!(reads.load(AtomicOrdering::Relaxed), 9);
}

#[cfg(feature = "xpath")]
#[test]
fn custom_nodes_work_through_trait_objects() {
    use crate::tiny_document::TinyDocument;
    use exemel::dom::NavigatorExt as _;

    use exemel::dom::Navigator;
    const XML: &str = "<r><item id='a'>42</item></r>";

    let tiny = TinyDocument::parse(XML);
    let source: &dyn Navigator = &tiny;
    let xpath = XPath::compile("string(/r/item[@id='a'])").unwrap();
    assert_eq!(xpath.evaluate_string(source.root()).unwrap(), "42");
    let nodes = XPath::compile("/r/item")
        .unwrap()
        .select_nodes(source.root())
        .unwrap();
    assert_eq!(
        nodes,
        vec![
            source
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .as_node()
                .handle()
        ]
    );
}
