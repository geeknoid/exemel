#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! Expression parsing: tokenizer and parser errors, lexical boundaries, and syntax extensions.

use crate::support::{doc, nodes, number, root};
use exemel::dom::NavigatorExt;
use exemel::xpath::{Context, Value, XPath};

#[test]
fn incomplete_expressions_fail_to_compile() {
    assert!(XPath::compile("/r/").is_err());
    assert!(XPath::compile("1 +").is_err());
    assert!(XPath::compile("foo(").is_err());
}

#[test]
fn tokenizer_and_parser_reject_malformed_expressions() {
    for bad in [
        "/r/[",
        "/r/unknown-axis::*",
        "/r/text(",
        "($)",
        "$",
        "(1",
        "1 2",
        "1 foo",
        "!",
        ":",
        "'unterminated",
        "#",
        "p:",
        "1 + ,",
    ] {
        assert!(XPath::compile(bad).is_err(), "{bad}");
    }
    let d = doc("<r><a>1</a></r>");
    assert_eq!(number(&d, "(.5 + 1)"), 1.5);
    let a = XPath::compile("/r/a")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    assert!(
        XPath::compile("..")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile(".")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap()
            .to_boolean()
    );
    assert_eq!(nodes(&d, "/r//a").len(), 1);
}

#[test]
fn syntax_extensions_evaluate_through_the_public_api() {
    let d = doc(r#"<r><a code="x1"/><a code="x2"/></r>"#);
    let ctx = Context::new()
        .with_variable("step", Value::Str("v".into()))
        .with_namespace("v", "urn:var")
        .with_variable("{urn:var}answer", Value::Num(42.0));

    assert_eq!(number(&d, "5 le 5"), 1.0);
    assert_eq!(
        XPath::compile("count(/r/a/'literal')")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap()
            .to_number(&d),
        2.0
    );
    assert_eq!(
        XPath::compile("count(/r/a/$step)")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_number(&d),
        2.0
    );
    assert_eq!(
        XPath::compile("for $x in (1), $y in (2) return $x + $y")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .unwrap()
            .to_number(&d),
        3.0
    );
    assert_eq!(
        XPath::compile("$v:answer")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &ctx
            )
            .unwrap()
            .to_number(&d),
        42.0
    );
    let error = XPath::compile("count(/r/a/@code/substring-after(., 'x')[1])")
        .unwrap()
        .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap_err();
    assert_eq!(error.context(), Some("expected XPath node-set, got string"));

    for bad in [
        "if (true()) 1 else 2",
        "for $ in (1) return 1",
        "1 instance of",
        "1 instance of element(",
    ] {
        assert!(XPath::compile(bad).is_err(), "{bad}");
    }
    assert!(XPath::compile("1 instance of element(*, xs:integer)+").is_ok());
    assert!(XPath::compile("'x' cast as xs:string").is_ok());
    assert!(XPath::compile("'x' treat as xs:string").is_ok());
}

#[test]
fn lexical_boundaries_are_not_widened() {
    let document = doc(r#"<r xmlns:p="urn:p"><p:a/><p:b/></r>"#);
    let context = Context::new().with_namespace("p", "urn:p");

    assert_eq!(
        XPath::compile("count(//p:a)")
            .unwrap()
            .evaluate_with(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node"),
                &context
            )
            .unwrap()
            .to_number(&document),
        1.0
    );
    assert!(
        !XPath::compile("'123-01-01' castable as xs:date")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_boolean()
    );
    assert!(
        XPath::compile("'1234-01-01' castable as xs:date")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_boolean()
    );

    let variable_error = XPath::compile("$").unwrap_err().to_string();
    assert!(variable_error.contains("expected variable name after '$'"));
    let bracket_error = XPath::compile("(/r/a)[1").unwrap_err().to_string();
    assert!(bracket_error.contains("expected ']'"));
    assert!(XPath::compile("string('ok')").is_ok());
}
