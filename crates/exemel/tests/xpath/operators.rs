#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]
//! Operators: arithmetic, comparisons, boolean logic, and boolean contexts.

use crate::legacy_dom::LegacyNavigatorExt;
use crate::support::{boolean, count, doc, number, string};
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::xpath::{Arity, Context, FunctionRegistry, Value, XPath};
use std::cell::Cell;
use std::sync::Arc;

#[test]
fn datetime_comparison_uses_only_the_selected_branch() {
    let d = doc("<r/>");
    let functions = Arc::new(
        FunctionRegistry::<Cell<usize>>::new()
            .register("check", Arity::Exactly(1), |calls, args, _| {
                calls.set(calls.get() + 1);
                Ok(args[0].clone())
            })
            .unwrap(),
    );
    let choice =
        "(if (check($flag)) then '2026-01-01T12:00:00Z' else xs:dateTime('2026-01-01T12:00:00Z'))";
    let other = "'2026-01-01T14:00:00+02:00'";
    for op in ["eq", "="] {
        for expr in [
            format!("{choice} {op} {other}"),
            format!("{other} {op} {choice}"),
            format!("data({choice}) {op} {other}"),
            format!("({choice}, ()) {op} {other}"),
            format!("some $t in {choice} satisfies $t {op} {other}"),
        ] {
            let xp = XPath::compile(&expr).unwrap().bind(&functions).unwrap();
            for flag in [true, false] {
                let context = Context::new().with_variable("flag", Value::Bool(flag));
                let calls = Cell::new(0);
                let result = xp.evaluate(d.root().as_node(), &context, &calls).unwrap();
                assert_eq!(calls.get(), 1, "{expr}");
                assert_eq!(result, Value::Bool(!flag), "{expr}, flag={flag}");
            }
        }
    }
}

#[test]
fn boolean_logic_and_comparisons() {
    let d = doc("<r><a>5</a></r>");
    assert!(boolean(&d, "/r/a = 5"));
    assert!(boolean(&d, "/r/a > 4 and /r/a < 6"));
    assert!(!boolean(&d, "/r/a != 5"));
    assert!(boolean(&d, "not(/r/b)"));
    assert!(boolean(&d, "true()"));
}

#[test]
fn boolean_context_existence_short_circuit() {
    // Short-circuit boolean contexts must agree with full node-set materialization.
    let d = doc("<r>\
           <item><note>a</note><note>b</note></item>\
           <item>plain</item>\
           <item><note>c</note></item>\
         </r>");
    // item[note]: 2 of 3 items have a note child.
    assert_eq!(count(&d, "/r/item[note]"), 2);
    // Multi-step existence predicate.
    assert_eq!(count(&d, "/r/item[note/text()]"), 2);
    // Positional predicate nested inside an existence predicate still selects correctly.
    assert_eq!(count(&d, "/r/item[note[2]]"), 1);
    // boolean()/not() over a path.
    assert!(boolean(&d, "boolean(//note)"));
    assert!(!boolean(&d, "boolean(//missing)"));
    assert!(boolean(&d, "not(//missing)"));
    assert!(!boolean(&d, "not(//note)"));
    // and/or with path operands.
    assert!(boolean(&d, "//note and //item"));
    assert!(!boolean(&d, "//note and //missing"));
    assert!(boolean(&d, "//missing or //note"));
    assert!(!boolean(&d, "//missing or //absent"));
    // Union predicate existence.
    assert_eq!(count(&d, "/r/item[note | missing]"), 2);
}

#[test]
fn xpath2_value_comparisons_and_current_date() {
    let d = doc("<r/>");
    // Value comparisons compare typed values; ISO date/time strings order correctly.
    assert!(boolean(
        &d,
        "xs:date('2008-05-01') gt xs:date('2007-01-01')"
    ));
    assert!(!boolean(
        &d,
        "xs:date('2008-05-01') lt xs:date('2007-01-01')"
    ));
    assert!(boolean(&d, "5 eq 5") && boolean(&d, "5 ne 6"));
    assert!(boolean(&d, "'a' lt 'b'") && !boolean(&d, "'b' lt 'a'"));
    // An empty operand yields false.
    assert!(!boolean(&d, "() eq 1") && !boolean(&d, "1 lt ()"));
    // current-date() is a fixed present-day sentinel: after "past" dates, before "future" ones.
    assert!(boolean(&d, "xs:date('2008-01-01') lt current-date()"));
    assert!(!boolean(&d, "xs:date('2080-01-01') lt current-date()"));
}

#[test]
fn arithmetic_logic_and_comparisons_coerce_operands() {
    let d = doc("<r><a>5</a><a>7</a><b>5</b><c>x</c></r>");
    assert_eq!(number(&d, "-5 + 12 - 3 * 2 + 8 div 4 + 7 mod 4"), 6.0);
    assert!(boolean(&d, "false() or true()"));
    assert!(boolean(&d, "5 >= 5 and 4 <= 5"));
    assert!(boolean(&d, "'x' = 'x'"));
    assert!(boolean(&d, "'x' != 'y'"));
    assert!(boolean(&d, "true() = 1"));
    assert!(boolean(&d, "1 = '1'"));
    assert!(boolean(&d, "/r/a = /r/b"));
    assert!(!boolean(&d, "/r/a = /r/z"));
    assert!(boolean(&d, "/r/a != /r/c"));
    assert!(boolean(&d, "/r/a < /r/a[2]"));
    assert!(boolean(&d, "5 = /r/a"));
    assert!(boolean(&d, "9 > /r/a"));
    assert!(boolean(&d, "/r/a = true()"));
    assert!(boolean(&d, "/r/a > false()"));
    assert!(boolean(&d, "false() != /r/a"));
    // An empty node-set converts to boolean false, so `empty = false()` is true and
    // `empty = true()` is false (non-existential whole-set boolean comparison).
    assert!(boolean(&d, "/r/missing = false()"));
    assert!(!boolean(&d, "/r/missing = true()"));
    assert!(boolean(&d, "true() != /r/missing"));
    assert!(boolean(&d, "'5' = /r/a"));
    assert!(boolean(&d, "'9' > /r/a"));
    assert_eq!(string(&d, "string(0 div 0)"), "NaN");
    assert_eq!(string(&d, "string(1 div 0)"), "Infinity");
    assert_eq!(string(&d, "string(-1 div 0)"), "-Infinity");
    assert_eq!(string(&d, "string(0)"), "0");
    assert_eq!(string(&d, "string(42)"), "42");
    assert_eq!(string(&d, "string(1.5)"), "1.5");
    assert!(number(&d, "number(' ')").is_nan());
    assert!(number(&d, "number('nope')").is_nan());
    // XPath 1.0 Number grammar: no exponent, no leading '+', no Infinity/NaN spellings.
    assert!(number(&d, "number('1e2')").is_nan());
    assert!(number(&d, "number('+1')").is_nan());
    assert!(number(&d, "number('Infinity')").is_nan());
    assert!(number(&d, "number('NaN')").is_nan());
    assert!(number(&d, "number('1.2.3')").is_nan());
    assert!(number(&d, "number('.')").is_nan());
    // ...but these valid Numbers still parse.
    assert_eq!(number(&d, "number('007')"), 7.0);
    assert_eq!(number(&d, "number('1.')"), 1.0);
    assert_eq!(number(&d, "number('.5')"), 0.5);
    assert_eq!(number(&d, "number('-.5')"), -0.5);
    assert_eq!(number(&d, "number(' -42 ')"), -42.0);
}

/// `XPath` 1.0 §3.4 comparisons against a node-set are **existential**, per member, and that makes
/// `=` and `!=` non-exclusive: for `{5, 7}`, both `5 = ns` and `5 != ns` are true, because some
/// member equals 5 and some member does not.
///
/// The surrounding tests cannot tell that apart from `!=` implemented as `!(=)`.
/// `boolean_logic_and_comparisons` asserts against a single-node set, where the two readings
/// agree; the test above compares `{5, 7}` against `{x}`, where every pair differs and both
/// readings yield true. The separating case needs a heterogeneous node-set one of whose members
/// equals the scalar, which is what this pins.
///
/// This mixed set distinguishes existential `!=` from the negation of existential `=`.
#[test]
fn nodeset_equality_and_inequality_are_independently_existential() {
    let d = doc("<r><a>5</a><a>7</a></r>");

    assert!(boolean(&d, "5 = /r/a"), "some member equals 5");
    assert!(
        boolean(&d, "5 != /r/a"),
        "some member differs from 5; this fails under !(=) semantics"
    );

    // Symmetric in operand order.
    assert!(boolean(&d, "/r/a = 5"));
    assert!(boolean(&d, "/r/a != 5"));

    // The string forms take the same path and must agree.
    assert!(boolean(&d, "'5' = /r/a"));
    assert!(boolean(&d, "'5' != /r/a"));

    // A homogeneous set is where the two readings coincide, so pin it as the control: with every
    // member equal to the scalar, `!=` must be false.
    let same = doc("<r><a>5</a><a>5</a></r>");
    assert!(boolean(&same, "5 = /r/a"));
    assert!(!boolean(&same, "5 != /r/a"));

    // A literal on the left of a one-step relative path compares in the written direction.
    assert!(boolean(&d, "'57' = r"));
    assert!(!boolean(&d, "'5' = r"));
    assert!(boolean(&d, "'5' != r"));
    assert!(!boolean(&d, "'57' != r"));
}

#[test]
fn comparisons_preserve_operand_direction_and_inclusive_string_boundaries() {
    let document = doc("<r><n>05</n></r>");

    assert!(boolean(&document, "'a' le 'a'"));
    assert!(boolean(&document, "'a' ge 'a'"));
    assert!(boolean(&document, "4 < /r/n"));
    assert!(boolean(&document, "/r/n > 4"));
    assert!(boolean(&document, "/r/n = 5"));
    assert!(boolean(&document, "5 = /r/n"));
}

#[test]
fn boolean_short_circuit_and_function_defaults_are_observable() {
    let document = doc("<r><a>text</a></r>");

    assert!(
        XPath::compile("false() and $missing")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_ok()
    );
    assert!(
        XPath::compile("boolean(false() and $missing)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_ok()
    );
    assert!(
        XPath::compile("boolean(true() and $missing)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_err()
    );
    assert!(!boolean(&document, "boolean(/r/a/missing)"));
    assert_eq!(string(&document, "string(/r/a)"), "text");

    let a = document
        .child_elements(
            document
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(
        XPath::compile("string()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, a).expect("retained source node"))
            .unwrap()
            .into_string(&document),
        "text"
    );
    assert_eq!(string(&document, "string-join(('a', 'b'))"), "ab");
    assert_eq!(string(&document, "data(/r/a)"), "text");
}

#[test]
fn exact_numeric_division_errors_and_number_lexing_are_stable() {
    let document = doc("<r/>");

    assert!(
        XPath::compile("xs:integer(1) div xs:integer(0)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_err()
    );
    assert!(
        XPath::compile("true() and $missing")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_err()
    );
    assert!(
        XPath::compile("false() or $missing")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .is_err()
    );
    assert!(
        XPath::compile("number('')")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_number(&document)
            .is_nan()
    );
    assert!(
        XPath::compile("number('.')")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_number(&document)
            .is_nan()
    );
    assert_eq!(
        XPath::compile("number('.5')")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(0.5)
    );
}

#[test]
fn exact_numeric_divide_and_modulo_report_the_right_operation() {
    let document = doc("<r/>");
    let root = document.root_handle().as_node();

    let division = XPath::compile("xs:integer(1) div xs:integer(0)")
        .unwrap()
        .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
        .unwrap_err()
        .to_string();
    assert!(division.contains("division by zero"));

    let modulo = XPath::compile("xs:integer(1) mod xs:integer(0)")
        .unwrap()
        .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
        .unwrap_err()
        .to_string();
    assert!(modulo.contains("mod by zero"));

    assert!(
        XPath::compile("xs:double(1) div xs:integer(0)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap()
            .to_number(&document)
            .is_infinite()
    );
}

#[test]
fn boolean_paths_do_not_hide_errors_or_accept_incomplete_chains() {
    let document = doc("<r><a><b/></a><a/></r>");
    let root = document.root_handle().as_node();

    assert!(
        XPath::compile("boolean(/r/a | $missing)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .is_err()
    );
    assert!(boolean(&document, "boolean(/r/a/b)"));
    assert!(!boolean(&document, "boolean(/r/a/missing/b)"));
    assert!(!boolean(&document, "boolean(/r/a[2]/b)"));
}

#[test]
fn dynamic_comparisons_cover_inclusive_and_operand_direction_cases() {
    let document = doc("<r><n>5</n><m>6</m></r>");

    assert!(boolean(&document, "/r/n <= 5"));
    assert!(boolean(&document, "/r/n >= 5"));
    assert!(boolean(&document, "5 <= /r/n"));
    assert!(boolean(&document, "5 >= /r/n"));
    assert!(boolean(&document, "(/r/n)[1] le (/r/n)[1]"));
    assert!(boolean(&document, "(/r/n)[1] le (/r/m)[1]"));
    assert!(boolean(&document, "(/r/n)[1] ge (/r/n)[1]"));
    assert!(boolean(&document, "(/r/n)[1] eq 5"));
    assert!(boolean(&document, "(/r/n)[1] ne (/r/m)[1]"));
    assert!(!boolean(&document, "/r/n = /r/m"));
    assert!(boolean(&document, "/r/missing < true()"));
    assert!(boolean(&document, "false() < /r/n"));
    assert!(boolean(&document, "/r/n < '6'"));
}

#[test]
fn cor65_range_variables_are_visible_inside_path_and_filter_predicates() {
    let d = doc("<r><item id='a'>10</item><item id='b'>20</item><item id='c'>30</item></r>");
    assert_eq!(
        string(
            &d,
            "string-join(for $k in ('a', 'c') return string(//item[@id = $k]), ',')"
        ),
        "10,30"
    );
    assert!(boolean(
        &d,
        "some $k in ('b') satisfies exists(//item[@id = $k])"
    ));
    assert!(!boolean(
        &d,
        "some $k in ('z') satisfies exists(//item[@id = $k])"
    ));
    assert_eq!(
        string(
            &d,
            "string-join(for $k in ('a', 'z', 'b') return string(count(//item[@id = $k])), ',')"
        ),
        "1,0,1"
    );
    assert_eq!(
        string(&d, "string(for $k in ('b') return (//item)[@id = $k])"),
        "20"
    );
    assert_eq!(
        string(
            &d,
            "string-join(for $i in 1 to 2 return string(//item[$i]), ',')"
        ),
        "10,20"
    );
    assert_eq!(
        string(
            &d,
            "string(for $k in ('b') return if (//item[@id = $k]) then 'found' else 'missing')"
        ),
        "found"
    );
}

#[test]
fn cor126_nan_value_comparisons_follow_ieee754_and_preserve_strings() {
    let d = doc("<r/>");
    assert!(!boolean(&d, "number('x') eq number('x')"));
    assert!(boolean(&d, "number('x') ne number('x')"));
    assert!(!boolean(&d, "number('x') lt 1"));
    assert!(!boolean(&d, "number('x') le 1"));
    assert!(!boolean(&d, "number('x') gt 1"));
    assert!(!boolean(&d, "number('x') ge 1"));
    assert!(!boolean(&d, "number('x') eq 0"));
    assert!(boolean(&d, "number('x') ne 0"));
    assert!(!boolean(&d, "xs:double('NaN') eq xs:double('NaN')"));
    assert!(boolean(&d, "xs:double('NaN') ne xs:double('NaN')"));
    assert!(!boolean(&d, "(number('x')) eq (number('x'))"));
    assert!(boolean(&d, "(number('x')) ne (number('x'))"));
    // String comparisons must remain unaffected.
    assert!(boolean(&d, "'NaN' eq 'NaN'"));
    assert!(!boolean(&d, "'NaN' ne 'NaN'"));
    assert!(boolean(&d, "1 eq 1.0"));
}

#[test]
fn cor127_datetime_comparisons_normalize_timezones_and_fractional_seconds() {
    let d = doc("<r/>");
    assert!(boolean(
        &d,
        "xs:dateTime('2026-01-01T12:00:00Z') eq xs:dateTime('2026-01-01T14:00:00+02:00')"
    ));
    assert!(!boolean(
        &d,
        "xs:dateTime('2026-01-01T12:00:00Z') ne xs:dateTime('2026-01-01T14:00:00+02:00')"
    ));
    assert!(boolean(
        &d,
        "xs:dateTime('2026-01-01T12:00:00Z') = xs:dateTime('2026-01-01T14:00:00+02:00')"
    ));
    assert!(boolean(
        &d,
        "xs:dateTime('2026-01-01T12:00:00Z') lt xs:dateTime('2026-01-01T13:00:00-01:00')"
    ));
    assert!(boolean(
        &d,
        "xs:dateTime('2026-01-01T12:00:00.500Z') eq xs:dateTime('2026-01-01T12:00:00.5Z')"
    ));
    assert!(boolean(
        &d,
        "xs:dateTime('2026-01-01T24:00:00Z') eq xs:dateTime('2026-01-02T00:00:00Z')"
    ));
    assert!(boolean(
        &d,
        "xs:dateTime('2025-12-31T23:30:00-01:00') eq xs:dateTime('2026-01-01T00:30:00Z')"
    ));
    // Range variable binding propagates dateTime typing.
    assert!(boolean(
        &d,
        "some $t in xs:dateTime('2026-01-01T12:00:00Z') satisfies $t eq xs:dateTime('2026-01-01T14:00:00+02:00')"
    ));
    // Plain string comparisons remain lexicographical.
    assert!(!boolean(
        &d,
        "'2026-01-01T12:00:00Z' eq '2026-01-01T14:00:00+02:00'"
    ));
}

#[test]
fn datetime_and_value_comparisons_cover_all_operators() {
    let d = doc("<r><ts>2026-01-01T12:00:00Z</ts></r>");

    // Sequence string/number coercions (first item, or empty -> "" / NaN).
    assert_eq!(string(&d, "string(('abc', 'def'))"), "abc");
    assert_eq!(string(&d, "string(())"), "");
    assert_eq!(number(&d, "number((42, 99))"), 42.0);
    assert!(number(&d, "number(())").is_nan());

    // Value comparisons with single-item and multi-item sequences, and NaN against non-numeric.
    assert!(boolean(&d, "(1 to 1) eq 1"));
    assert!(boolean(&d, "(1, 2) eq 1"));
    assert!(!boolean(&d, "number('x') eq 'foo'"));
    assert!(boolean(&d, "number('x') ne 'foo'"));
    assert!(!boolean(&d, "'foo' eq number('x')"));
    assert!(boolean(&d, "'foo' ne number('x')"));

    // All six value and general comparison operators on xs:dateTime, including negative years,
    // `if`/`sequence` typing propagation, non-datetime fallback, and node-vs-dateTime.
    for (expr, expected) in [
        (
            "xs:dateTime('2026-01-01T12:00:00Z') le xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T13:00:00Z') gt xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T12:00:00Z') ge xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T12:00:00Z') != xs:dateTime('2026-01-01T15:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T12:00:00Z') <= xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T13:00:00Z') > xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T12:00:00Z') >= xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "xs:dateTime('2026-01-01T12:00:00Z') = 'not-a-datetime'",
            false,
        ),
        (
            "xs:dateTime('-0004-01-01T00:00:00Z') lt xs:dateTime('0001-01-01T00:00:00Z')",
            true,
        ),
        (
            "(if (true()) then xs:dateTime('2026-01-01T12:00:00Z') else 'x') eq xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "(if (false()) then 'x' else xs:dateTime('2026-01-01T12:00:00Z')) eq xs:dateTime('2026-01-01T14:00:00+02:00')",
            true,
        ),
        (
            "(xs:dateTime('2026-01-01T12:00:00Z'), xs:dateTime('2026-01-02T00:00:00Z')) = (xs:dateTime('2026-01-01T14:00:00+02:00'), xs:dateTime('2026-01-03T00:00:00Z'))",
            true,
        ),
        ("/r/ts = xs:dateTime('2026-01-01T14:00:00+02:00')", true),
        ("/r/ts != xs:dateTime('2026-01-01T15:00:00+02:00')", true),
        ("/r/ts < xs:dateTime('2026-01-01T15:00:00+02:00')", true),
        ("/r/ts <= xs:dateTime('2026-01-01T14:00:00+02:00')", true),
        ("/r/ts > xs:dateTime('2026-01-01T13:00:00+02:00')", true),
        ("/r/ts >= xs:dateTime('2026-01-01T14:00:00+02:00')", true),
    ] {
        assert_eq!(boolean(&d, expr), expected, "{expr}");
    }
}

#[test]
fn flat_sequence_and_nodeset_ne_comparisons_cover_all_operators() {
    let d = doc("<r/>");

    // Flat numeric, string, empty, NaN, signed-zero, and heterogeneous sequence comparisons.
    for (expr, expected) in [
        ("() = (1, 2)", false),
        ("(1, 2) = ()", false),
        ("(1, 2, 3) = (3, 4)", true),
        ("(-0, 1) = (0, 2)", true),
        ("(number('x'), 1) = (1, 2)", true),
        ("(number('x'), 1) != (1, 1)", true),
        ("(1, 1) != (number('x'), 1)", true),
        ("(1, 5) > (4, 6)", true),
        ("(number('x'), 5) > (4, 6)", true),
        ("(number('x'), number('y')) < (1, 2)", false),
        ("('a', 'b') = ('b', 'c')", true),
        ("('a', 'b', 'c') = ('d', 'e')", false),
        ("('a', 'a') != ('a', 'b')", true),
        ("('a', 'a') != ('a', 'a')", false),
        ("('a', 'b') != ('a', 'a')", true),
        ("('2', '10') < ('3', '1')", true),
        ("('2', '10') > ('3', '1')", true),
        ("('10', '20') <= ('1', '2')", false),
        ("('1', '2') >= ('10', '20')", false),
        ("('a', 'b') < ('c', 'd')", false),
        ("(1, 'b') = ('b', 2)", true),
        ("(1, 'a') = ('b', 2)", false),
    ] {
        assert_eq!(boolean(&d, expr), expected, "{expr}");
    }

    // Node-set `!=` fast path with uniform one-handle children and non-uniform nested children
    // both below and above the 64-node scan crossover.
    let uniform_eq = doc("<r><a>x</a><a>x</a><b>x</b><b>x</b></r>");
    assert!(!boolean(&uniform_eq, "/r/a != /r/b"));
    let uniform_ne = doc("<r><a>x</a><a>y</a><b>x</b><b>x</b></r>");
    assert!(boolean(&uniform_ne, "/r/a != /r/b"));
    let nested_small = doc("<r><a>x</a><a>x</a><b><c>x</c></b><b><c>x</c></b></r>");
    assert!(!boolean(&nested_small, "/r/a != /r/b"));
    let nested_large = doc(&format!(
        "<r><a>x</a><a>x</a>{}</r>",
        "<b><c>x</c></b>".repeat(65)
    ));
    assert!(!boolean(&nested_large, "/r/a != /r/b"));
}
