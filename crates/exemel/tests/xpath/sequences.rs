#![expect(clippy::unwrap_used, reason = "test code")]
//! `XPath` 2.0 sequence expressions: ranges, `for`, `if`, quantified expressions, simple maps, and
//! function calls as path steps.

use crate::support::{boolean, doc, number, string};
use exemel::dom::NavigatorExt;
use exemel::xpath::{Value, XPath};

#[test]
fn xpath2_sequences_ranges_and_general_comparison() {
    let d = doc("<r><n>3</n><n>7</n></r>");
    // Range + sequence construction with general comparison (XSD 1.1 assertion idiom).
    assert!(boolean(&d, "3 = (1 to 10, 20, 30)"));
    assert!(!boolean(&d, "15 = (1 to 10, 20, 30)"));
    assert!(boolean(&d, "'b' = ('a', 'b', 'c')"));
    assert!(!boolean(&d, "'z' = ('a', 'b', 'c')"));
    // A node-set compared against a sequence: existential across both.
    assert!(boolean(&d, "//n = (7, 99)"));
    // count / sum / distinct-values / avg over sequences.
    assert_eq!(number(&d, "count((1, 2, 3))"), 3.0);
    assert_eq!(number(&d, "count(())"), 0.0);
    assert_eq!(number(&d, "sum((1, 2, 3, 4))"), 10.0);
    assert_eq!(number(&d, "count(distinct-values((1, 1, 2, 2, 3)))"), 3.0);
    assert_eq!(number(&d, "avg((2, 4, 6))"), 4.0);
    // ends-with (XPath 2.0 string function).
    assert!(boolean(&d, "ends-with('abcxyz', 'xyz')"));
}

#[test]
fn xpath2_if_quantified_and_for() {
    let d = doc("<r type='triangle'><a>2</a><b>2</b></r>");
    // if/then/else (XSD 1.1 conditional-type-assignment idiom).
    assert!(boolean(
        &d,
        "if (/r/@type = 'triangle') then (/r/a = /r/b) else false()"
    ));
    assert!(!boolean(
        &d,
        "if (/r/@type = 'square') then true() else false()"
    ));
    // some / every quantified expressions with a range variable.
    assert!(boolean(
        &d,
        "every $x in (2, 4, 6) satisfies ($x mod 2 = 0)"
    ));
    assert!(!boolean(
        &d,
        "every $x in (2, 4, 5) satisfies ($x mod 2 = 0)"
    ));
    assert!(boolean(&d, "some $x in (1, 3, 4) satisfies ($x mod 2 = 0)"));
    assert!(!boolean(
        &d,
        "some $x in (1, 3, 5) satisfies ($x mod 2 = 0)"
    ));
    // every over an empty sequence is vacuously true; some is false.
    assert!(boolean(&d, "every $x in () satisfies false()"));
    assert!(!boolean(&d, "some $x in () satisfies true()"));
    // for ... return builds a sequence (mapped per item).
    assert_eq!(
        number(&d, "count(for $x in (1, 2, 3) return ($x + 10))"),
        3.0
    );
    assert!(boolean(&d, "20 = (for $x in (1, 2, 3) return ($x * 10))"));
    // A range variable may be used as a path primary.
    assert!(boolean(&d, "some $n in /r/a satisfies ($n = 2)"));
}

#[test]
fn function_call_as_path_step_maps_over_nodes() {
    // XPath 2.0: a function call may be a path step; `E/f(.)` evaluates f with each node of E as the
    // context item, concatenating the results into a sequence (assert_015 shape).
    let d = doc(r#"<r><x a="pfx-1"/><x a="pfx-22"/><x a="pfx-333"/></r>"#);
    // A single-node function step yields the mapped atomic value.
    assert_eq!(string(&d, "r/x[1]/@a/substring-after(., 'pfx-')"), "1");
    assert_eq!(
        number(&d, "number(r/x[2]/@a/substring-after(., 'pfx-'))"),
        22.0
    );
    // every ... satisfies with a function step inside the body.
    assert!(boolean(
        &d,
        "every $n in r/x satisfies number($n/@a/substring-after(., 'pfx-')) ge 1"
    ));
    assert!(!boolean(
        &d,
        "every $n in r/x satisfies number($n/@a/substring-after(., 'pfx-')) gt 100"
    ));
}

#[test]
fn singleton_atomization_and_simple_maps_have_exact_public_values() {
    let document = doc("<r><n>one</n><n>two</n></r>");
    let root = document.root_handle().as_node();

    assert_eq!(
        XPath::compile("data(/r/n[1])")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Str("one".to_string())
    );
    assert_eq!(
        XPath::compile("(/r/n)/string()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Seq(vec![
            Value::Str("one".to_string()),
            Value::Str("two".to_string())
        ])
    );
    assert_eq!(
        XPath::compile("(/r/n)/position()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Seq(vec![Value::Num(1.0), Value::Num(2.0)])
    );
    assert_eq!(
        XPath::compile("(/r/n[1])/string()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap(),
        Value::Str("one".to_string())
    );
}
