#![expect(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::assertions_on_result_states,
    clippy::expect_used,
    reason = "test code"
)]
//! The core function library and the `XPath` 2.0 functions.

use crate::legacy_dom::LegacyNavigatorExt;
use crate::support::{boolean, count, doc, nodes, number, root, string, value};
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::xpath::Context;
use exemel::xpath::{Value, XPath};

#[test]
fn date_components_require_a_complete_valid_lexical_value() {
    let d = doc("<r/>");
    for expr in [
        "year-from-date('2008-bad-01')",
        "month-from-date('1900-02-29')",
        "day-from-date('2008-01-01-02')",
        "year-from-date('2008-01-01+14:01')",
        "year-from-date('2008-01-01T00:00:00')",
        "minutes-from-time('12:34:56:78')",
        "hours-from-time('12:34:56+xx:00')",
        "seconds-from-time('25:00:00')",
        "year-from-dateTime('2008-01-01')",
        "day-from-dateTime('2008-01-01T24:00:00.001')",
        "hours-from-dateTime('2008-04-31T24:00:00')",
        "seconds-from-dateTime('2008-04-30T10:60:05Z')",
    ] {
        assert_eq!(value(&d, expr), Value::Seq(vec![]), "{expr}");
    }
    assert_eq!(
        number(&d, "seconds-from-time('13:45:59.125-14:00')"),
        59.125
    );
    assert_eq!(
        number(&d, "year-from-dateTime('-0001-12-31T24:00:00.0Z')"),
        0.0
    );
    assert_eq!(
        number(&d, "day-from-dateTime('9007199254740993-02-28T24:00:00')"),
        1.0
    );
}

#[test]
fn distinct_values_keeps_the_first_value_and_type_in_input_order() {
    let d = doc("<r/>");
    assert_eq!(
        value(
            &d,
            "distinct-values(('z', 1, '1', true(), 'true', '0', 0, 'z'))"
        ),
        Value::Seq(vec![
            Value::Str("z".into()),
            Value::Num(1.0),
            Value::Bool(true),
            Value::Str("0".into()),
        ])
    );
    assert_eq!(
        value(&d, "distinct-values(('z', '', 'a', 'z', '', 'b'))"),
        Value::Seq(["z", "", "a", "b"].map(|s| Value::Str(s.into())).into())
    );
}

#[test]
fn translate_uses_the_current_mapping_for_each_record() {
    let d = doc("<r><i from='aab' to='xy'/><i from='ba' to='z'/></r>");
    let xp = XPath::compile("/r/i/translate('aba!', @from, @to)").unwrap();
    assert_eq!(
        xp.evaluate(d.root().as_node()).unwrap(),
        Value::Seq(vec![Value::Str("xx!".into()), Value::Str("z!".into())])
    );
    let from = "a".repeat(300);
    assert_eq!(
        string(&d, &format!("translate('aba!', '{from}b', 'x')")),
        "xx!"
    );
}

#[test]
fn named_constructors_and_component_extractors_require_one_argument() {
    let d = doc("<r/>");
    let constructors = [
        "string",
        "normalizedString",
        "token",
        "anyURI",
        "boolean",
        "decimal",
        "integer",
        "int",
        "long",
        "short",
        "byte",
        "nonNegativeInteger",
        "positiveInteger",
        "nonPositiveInteger",
        "negativeInteger",
        "unsignedLong",
        "unsignedInt",
        "unsignedShort",
        "unsignedByte",
        "double",
        "float",
        "date",
        "dateTime",
        "time",
        "duration",
        "dayTimeDuration",
        "yearMonthDuration",
        "gYear",
        "gYearMonth",
        "gMonth",
        "gMonthDay",
        "gDay",
        "NCName",
        "Name",
        "QName",
    ];
    let names = constructors
        .into_iter()
        .flat_map(|name| [format!("xs:{name}"), format!("xsd:{name}")])
        .chain(
            [
                "year-from-date",
                "year-from-dateTime",
                "month-from-date",
                "month-from-dateTime",
                "day-from-date",
                "day-from-dateTime",
                "hours-from-time",
                "hours-from-dateTime",
                "minutes-from-time",
                "minutes-from-dateTime",
                "seconds-from-time",
                "seconds-from-dateTime",
                "in-scope-prefixes",
            ]
            .into_iter()
            .map(String::from),
        );
    for name in names {
        for (arguments, count) in [("", 0), ("'2020-01-01', $must_not_be_evaluated", 2)] {
            let expression = format!("{name}({arguments})");
            let error = XPath::compile(&expression)
                .unwrap()
                .evaluate(d.root().as_node())
                .unwrap_err();
            assert_eq!(
                error.context(),
                Some(
                    format!("wrong number of arguments for function '{name}': got {count}")
                        .as_str()
                ),
                "{expression}"
            );
        }
    }
    for expression in [
        "xs:string('ok')",
        "year-from-date('2020-01-01')",
        "in-scope-prefixes(/r)",
    ] {
        XPath::compile(expression)
            .unwrap()
            .evaluate(d.root().as_node())
            .unwrap();
    }
}

#[test]
fn oversized_ranges_fail_instead_of_changing_query_results() {
    let d = doc("<r/>");
    for expression in [
        "count(1 to 1000001)",
        "empty(1 to 1000001)",
        "1 to 10000000",
    ] {
        let error = XPath::compile(expression)
            .unwrap()
            .evaluate(d.root().as_node())
            .unwrap_err();
        assert_eq!(
            error.category(),
            ErrorCategory::ResourceLimit,
            "{expression}"
        );
    }
    assert!(boolean(&d, "empty(2 to 1)"));
}

#[test]
fn string_and_number_functions() {
    let d = doc("<r><a>hello</a><n>42</n></r>");
    assert_eq!(string(&d, "concat('a','b','c')"), "abc");
    assert!(boolean(&d, "contains(/r/a, 'ell')"));
    assert!(boolean(&d, "starts-with(/r/a, 'he')"));
    assert_eq!(string(&d, "substring('12345', 2, 3)"), "234");
    assert_eq!(string(&d, "normalize-space('  a   b ')"), "a b");
    // XPath 1.0 whitespace is the XML S set only; a non-breaking space (U+00A0) is not
    // whitespace and must be preserved, not collapsed.
    assert_eq!(string(&d, "normalize-space('a\u{a0}b')"), "a\u{a0}b");
    assert_eq!(number(&d, "string-length(/r/a)"), 5.0);
    assert_eq!(number(&d, "number(/r/n) + 1"), 43.0);
    assert_eq!(string(&d, "translate('bar','abc','ABC')"), "BAr");
}

#[test]
fn count_and_sum() {
    let d = doc("<r><n>1</n><n>2</n><n>3</n></r>");
    assert_eq!(number(&d, "count(/r/n)"), 3.0);
    assert_eq!(number(&d, "sum(/r/n)"), 6.0);
    assert_eq!(number(&d, "floor(2.7)"), 2.0);
    assert_eq!(number(&d, "ceiling(2.1)"), 3.0);
    assert_eq!(number(&d, "round(2.5)"), 3.0);
}

#[test]
fn name_functions() {
    let d = doc(r#"<r xmlns:p="urn:x"><p:a/></r>"#);
    let root = d
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let a = d
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let xp = XPath::compile("local-name()").unwrap();
    assert_eq!(
        xp.evaluate_string(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap(),
        "a"
    );
    let xp2 = XPath::compile("namespace-uri()").unwrap();
    assert_eq!(
        xp2.evaluate_string(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap(),
        "urn:x"
    );
    let xp3 = XPath::compile("name()").unwrap();
    assert_eq!(
        xp3.evaluate_string(NavigatorExt::node(&d, a).expect("retained source node"))
            .unwrap(),
        "p:a"
    );
}

#[test]
fn xpath10_rounding_arity_ids_and_names_follow_the_specification() {
    let d = doc(r#"<r xml:lang="en"><a id="plain"/><b xml:id="typed"/><?target data?></r>"#);

    assert_eq!(string(&d, "string(1 div round(-0.4))"), "-Infinity");
    assert_eq!(string(&d, "string(round(1 div 0))"), "Infinity");
    assert_eq!(string(&d, "string(round(-1 div 0))"), "-Infinity");
    assert_eq!(string(&d, "string(round(0 div 0))"), "NaN");

    assert!(
        XPath::compile("not()")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .is_err()
    );
    assert!(
        XPath::compile("$missing")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node")
            )
            .is_err()
    );

    assert_eq!(count(&d, "id('plain')"), 0);
    assert_eq!(count(&d, "id('typed')"), 1);

    assert_eq!(string(&d, "name(/r/processing-instruction())"), "target");
    assert_eq!(
        string(&d, "local-name(/r/processing-instruction())"),
        "target"
    );

    assert_eq!(string(&d, "/r/@xml:lang"), "en");
    assert_eq!(count(&d, "/r/@xml:lang"), 1);
}

#[test]
fn lang_function_matches_inherited_xml_lang() {
    let d = doc(r#"<r xml:lang="en"><p>hi</p><q xml:lang="fr-CA">bonjour</q></r>"#);
    assert!(boolean(&d, "/r/p[lang('en')]"));
    assert!(boolean(&d, "/r/p[lang('EN')]"));
    assert!(!boolean(&d, "/r/p[lang('fr')]"));
    // sublanguage match: fr-CA matches lang('fr')
    assert!(boolean(&d, "/r/q[lang('fr')]"));
    assert!(boolean(&d, "/r/q[lang('fr-CA')]"));
    // no xml:lang anywhere -> false
    let d2 = doc("<r><p>x</p></r>");
    assert!(!boolean(&d2, "/r/p[lang('en')]"));
}

#[test]
fn id_function_uses_xml_id_index() {
    let d = doc(r#"<r><a xml:id="x1"/><b xml:id="x2"/></r>"#);
    assert_eq!(count(&d, "id('x1')"), 1);
    assert_eq!(count(&d, "id('x1 x2')"), 2);
}

#[test]
fn datetime_component_extraction_functions() {
    let d = doc("<r/>");
    // year/month/day-from-date parse the ISO lexical date (with optional timezone / negative year).
    assert_eq!(number(&d, "year-from-date('2008-07-28')"), 2008.0);
    assert_eq!(number(&d, "month-from-date('2008-07-28')"), 7.0);
    assert_eq!(number(&d, "day-from-date('2008-07-28Z')"), 28.0);
    assert_eq!(number(&d, "day-from-date('2008-07-28-05:00')"), 28.0);
    assert_eq!(number(&d, "year-from-date('-0045-01-01')"), -45.0);
    // dateTime and time components.
    assert_eq!(
        number(&d, "year-from-dateTime('2008-07-28T13:45:59')"),
        2008.0
    );
    assert_eq!(
        number(&d, "hours-from-dateTime('2008-07-28T13:45:59')"),
        13.0
    );
    assert_eq!(number(&d, "minutes-from-time('13:45:59')"), 45.0);
    assert_eq!(number(&d, "seconds-from-time('13:45:59Z')"), 59.0);
    // A value comparison over an extracted component.
    assert!(boolean(&d, "year-from-date('2008-07-28') eq 2008"));
}

#[test]
fn end_of_day_rolls_over_before_component_extraction() {
    let d = doc("<r/>");
    assert_eq!(number(&d, "hours-from-time(xs:time('24:00:00'))"), 0.0);
    assert_eq!(number(&d, "minutes-from-time('24:00:00.000Z')"), 0.0);
    assert_eq!(number(&d, "seconds-from-time('24:00:00')"), 0.0);
    let end = "xs:dateTime('1999-12-31T24:00:00')";
    assert_eq!(number(&d, &format!("year-from-dateTime({end})")), 2000.0);
    assert_eq!(number(&d, &format!("month-from-dateTime({end})")), 1.0);
    assert_eq!(number(&d, &format!("day-from-dateTime({end})")), 1.0);
    assert_eq!(number(&d, &format!("hours-from-dateTime({end})")), 0.0);
    assert_eq!(number(&d, "day-from-dateTime('2000-02-28T24:00:00')"), 29.0);
    assert_eq!(
        number(&d, "month-from-dateTime('1900-02-28T24:00:00')"),
        3.0
    );
    assert_eq!(
        number(&d, "month-from-dateTime('2008-04-30T24:00:00Z')"),
        5.0
    );
    // An end-of-day value with no date or with a date outside the calendar has no component.
    for invalid in [
        "year-from-dateTime('24:00:00')",
        "month-from-dateTime('2020-13-01T24:00:00')",
        "day-from-dateTime('2020-01-00T24:00:00')",
        "day-from-dateTime('2020-01-32T24:00:00')",
    ] {
        assert_eq!(value(&d, invalid), Value::Seq(Vec::new()), "{invalid}");
    }
}

#[test]
fn sum_of_nothing_is_positive_zero() {
    let d = doc("<r/>");
    assert!(boolean(&d, "1 div sum(/r/missing) = 1 div 0"));
    assert!(boolean(&d, "1 div sum(()) = 1 div 0"));
    assert_eq!(string(&d, "string(1 div sum(/r/missing))"), "Infinity");
}

#[test]
fn min_and_max_return_nan_when_any_input_is_nan() {
    let d = doc("<r><n>1</n><n>x</n><n>3</n></r>");
    assert_eq!(string(&d, "string(max((1, number('x'))))"), "NaN");
    assert_eq!(string(&d, "string(min((number('x'), 1)))"), "NaN");
    assert_eq!(string(&d, "string(max(/r/n))"), "NaN");
    assert_eq!(string(&d, "string(min(/r/n))"), "NaN");
}

/// `substring()` must round its arguments with the same `round()` the function library
/// exposes (`XPath` 1.0 §4.2).
///
/// `0.499_999_999_999_999_94` is the largest `f64` below `0.5`. It is the value that separates a
/// correct `floor(x)`-plus-correction rounding from the naive `floor(x + 0.5)`, because
/// `0.499_999_999_999_999_94 + 0.5` is not representable and rounds to exactly `1.0`. `substring()`
/// used a private naive helper while `round()` used the careful one, so the two disagreed here.
#[test]
fn substring_rounds_identically_to_round_at_the_largest_f64_below_half() {
    let d = doc("<r/>");

    // The premise: `round()` itself is correct on this value.
    assert_eq!(number(&d, "round(0.49999999999999994)"), 0.0);

    // Rounding 0.49999999999999994 to 0 gives from=0, to=2, so only position 1 qualifies
    // (rounding up to 1 would give from=1, to=3 and "12").
    assert_eq!(
        string(&d, "substring('12345', 0.49999999999999994, 2)"),
        "1"
    );

    // The same value as a length argument, for the third-argument path.
    assert_eq!(string(&d, "substring('12345', 1, 0.49999999999999994)"), "");
}

#[test]
fn string_functions_accept_long_unicode_attributes_and_substring_numeric_edges() {
    let left = "日😀é".repeat(2048);
    let right = "語🦀ß".repeat(2048);
    let value = format!("開始{left}分割{right}終了");
    let d = doc(&format!(r#"<r value="{value}"/>"#));

    assert!(boolean(&d, "starts-with(/r/@value, '開始日😀é')"));
    assert!(boolean(&d, "contains(/r/@value, 'é分割語🦀')"));
    assert!(boolean(&d, "ends-with(/r/@value, '語🦀ß終了')"));
    assert_eq!(
        string(&d, "substring-before(/r/@value, '分割')"),
        format!("開始{left}")
    );
    assert_eq!(
        string(&d, "substring-after(/r/@value, '分割')"),
        format!("{right}終了")
    );
    assert_eq!(string(&d, "substring(/r/@value, 3, 3)"), "日😀é");
    assert_eq!(
        string(&d, "substring(/r/@value, 6147)"),
        format!("分割{right}終了")
    );

    assert_eq!(string(&d, "substring('12345', 1 div 0)"), "");
    assert_eq!(string(&d, "substring('12345', -1 div 0)"), "12345");
    assert_eq!(string(&d, "substring('12345', 1, 0 div 0)"), "");
    assert_eq!(string(&d, "substring('12345', -42, 1 div 0)"), "12345");
    assert_eq!(string(&d, "substring('12345', -1 div 0, 1 div 0)"), "");
}

#[test]
fn substring_matches_a_per_character_reference_across_byte_blocks() {
    fn round(n: f64) -> f64 {
        if n.is_nan() || n.is_infinite() {
            n
        } else {
            (n + 0.5).floor()
        }
    }
    fn reference(s: &str, start: f64, length: Option<f64>) -> String {
        let from = round(start);
        let to = length.map(|length| from + round(length));
        s.chars()
            .enumerate()
            .filter(|&(i, _)| {
                let position = (i + 1) as f64;
                position >= from && to.is_none_or(|to| position < to)
            })
            .map(|(_, c)| c)
            .collect()
    }
    fn literal(n: f64) -> String {
        if n.is_nan() {
            String::from("(0 div 0)")
        } else if n.is_infinite() {
            String::from(if n > 0.0 { "(1 div 0)" } else { "(-1 div 0)" })
        } else {
            format!("{n}")
        }
    }

    let text = "ab日😀é".repeat(30);
    let d = doc("<r/>");
    let chars = text.chars().count() as f64;
    let starts = [
        -2.0,
        -0.5,
        0.0,
        0.4,
        1.0,
        1.5,
        2.0,
        33.0,
        64.0,
        65.0,
        chars - 1.0,
        chars,
        chars + 1.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ];
    let lengths = [
        None,
        Some(0.0),
        Some(1.0),
        Some(2.5),
        Some(30.0),
        Some(70.0),
        Some(chars),
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(f64::NEG_INFINITY),
    ];
    for start in starts {
        for length in lengths {
            let expr = match length {
                Some(length) => {
                    format!(
                        "substring('{text}', {}, {})",
                        literal(start),
                        literal(length)
                    )
                }
                None => format!("substring('{text}', {})", literal(start)),
            };
            assert_eq!(
                string(&d, &expr),
                reference(&text, start, length),
                "start {start}, length {length:?}"
            );
        }
    }
}

#[test]
fn translate_long_mapping_keeps_first_duplicate_and_deletes_missing_replacements() {
    let mapping: String = (0..96)
        .map(|index| char::from_u32(0x100 + index).unwrap())
        .collect();
    let first = mapping.chars().next().unwrap();
    let removed = mapping.chars().nth(80).unwrap();
    let source = format!("{first}{removed}{first}").repeat(200);
    let mut from = mapping;
    from.push(first);
    let xml = format!(r#"<root value="{source}"/>"#);
    let document = doc(&xml);
    let expression = format!("translate(/root/@value, '{from}', '{}')", "Z".repeat(48));
    assert_eq!(string(&document, &expression), "ZZ".repeat(200));
    assert_eq!(
        string(&document, "translate('aabccd', 'aacd', 'XY')"),
        "XXb"
    );
    assert_eq!(string(&document, "translate('Abz', 'b', 'c')"), "Acz");
    assert_eq!(
        string(&document, "translate('a😀éa€b', 'a😀a€', 'xy')"),
        "xyéxb"
    );
    assert_eq!(
        string(&document, "translate('a😀éa€b', 'a😀a€', 'x')"),
        "xéxb"
    );
}

#[test]
fn string_number_name_and_id_functions() {
    let d = doc(
        r#"<r id="r1"><item xml:id="i1" refs="i1 i2">  ab cd  </item><item xml:id="i2">3</item><empty/></r>"#,
    );
    let item = XPath::compile("/r/item[1]")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    assert_eq!(
        XPath::compile("string()")
            .unwrap()
            .evaluate_string(NavigatorExt::node(&d, item).expect("retained source node"))
            .unwrap(),
        "  ab cd  "
    );
    assert_eq!(string(&d, "string(/r/item[2])"), "3");
    assert_eq!(string(&d, "concat('a', '-', 'b')"), "a-b");
    assert_eq!(string(&d, "substring-before('abc-def', '-')"), "abc");
    assert_eq!(string(&d, "substring-before('abcdef', '-')"), "");
    assert_eq!(string(&d, "substring-after('abc-def', '-')"), "def");
    assert_eq!(string(&d, "substring-after('abcdef', '-')"), "");
    assert_eq!(string(&d, "substring('abcdef', 3)"), "cdef");
    assert_eq!(string(&d, "substring('abcdef', 0 div 0)"), "");
    assert_eq!(number(&d, "string-length()"), 10.0);
    assert_eq!(number(&d, "string-length('abcd')"), 4.0);
    assert_eq!(
        XPath::compile("normalize-space()")
            .unwrap()
            .evaluate_string(NavigatorExt::node(&d, item).expect("retained source node"))
            .unwrap(),
        "ab cd"
    );
    assert_eq!(string(&d, "normalize-space(' a   b  c ')"), "a b c");
    assert_eq!(string(&d, "translate('abcxyz', 'axz', 'A')"), "Abcy");
    assert!(number(&d, "number()").is_nan());
    assert_eq!(number(&d, "sum(/r/item[2])"), 3.0);
    assert_eq!(number(&d, "floor(2.9)"), 2.0);
    assert_eq!(number(&d, "ceiling(2.1)"), 3.0);
    assert!(number(&d, "round(0 div 0)").is_nan());
    assert_eq!(string(&d, "local-name(/r/nope)"), "");
    assert_eq!(string(&d, "namespace-uri(/r/nope)"), "");
    assert_eq!(string(&d, "name(/r/nope)"), "");
    assert_eq!(nodes(&d, "id('i1 i2')").len(), 2);
    assert_eq!(nodes(&d, "id(/r/item[1]/@refs)").len(), 2);
    let error = XPath::compile("unknown-function('x')")
        .unwrap()
        .evaluate_string(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap_err();
    assert!(error.to_string().contains("undeclared host function"));
}

#[test]
fn in_scope_prefixes_returns_declared_and_xml() {
    fn prefixes(document: &Document, expression: &str) -> Vec<String> {
        let mut prefixes: Vec<_> = match value(document, expression) {
            Value::Seq(values) => values
                .into_iter()
                .map(|v| v.into_string(document))
                .collect(),
            value => vec![value.into_string(document)],
        };
        prefixes.sort();
        prefixes
    }

    let d = doc(r#"<r xmlns:a="urn:a"><c/></r>"#);
    assert_eq!(prefixes(&d, "in-scope-prefixes(/r)"), ["a", "xml"]);
    assert_eq!(prefixes(&d, "in-scope-prefixes(/r/c)"), ["a", "xml"]);
    let d2 = doc(r#"<r xmlns="urn:def"/>"#);
    assert_eq!(prefixes(&d2, "in-scope-prefixes(/*)"), ["", "xml"]);
}

#[test]
fn xpath2_functions_and_type_errors_have_observable_results() {
    let d = doc("<r><a>2</a><a>4</a><b>same</b><b>same</b></r>");

    assert!(boolean(&d, "exists(/r/a)"));
    assert!(boolean(&d, "exists((1, 2))"));
    assert!(boolean(&d, "exists('scalar')"));
    assert!(boolean(&d, "empty(/r/missing)"));
    assert!(boolean(&d, "empty(())"));
    assert!(!boolean(&d, "empty('scalar')"));
    assert_eq!(number(&d, "count(data(/r/a))"), 2.0);
    assert_eq!(string(&d, "data('already atomic')"), "already atomic");
    assert_eq!(string(&d, "upper-case('MiXeD')"), "MIXED");
    assert_eq!(string(&d, "lower-case('MiXeD')"), "mixed");
    assert_eq!(number(&d, "abs(-7)"), 7.0);
    assert_eq!(number(&d, "sum(5)"), 5.0);
    assert_eq!(number(&d, "avg(8)"), 8.0);
    assert_eq!(number(&d, "min(8)"), 8.0);
    assert_eq!(number(&d, "max(8)"), 8.0);
    assert_eq!(number(&d, "count(/r/missing)"), 0.0);
    assert_eq!(number(&d, "count(1 to 0)"), 0.0);
    assert!(matches!(value(&d, "avg(())"), Value::Seq(v) if v.is_empty()));
    assert_eq!(number(&d, "min((5, 2, 8))"), 2.0);
    assert!(matches!(value(&d, "min(())"), Value::Seq(v) if v.is_empty()));
    assert_eq!(number(&d, "max((5, 2, 8))"), 8.0);
    assert!(matches!(value(&d, "max(())"), Value::Seq(v) if v.is_empty()));
    assert_eq!(string(&d, "string-join(('a', 'b', 'c'), '|')"), "a|b|c");
    assert_eq!(string(&d, "string-join(/r/b)"), "samesame");
    assert_eq!(string(&d, "string-join('solo')"), "solo");
    assert_eq!(string(&d, "local-name('not a node')"), "");
    assert_eq!(
        string(&d, "string-join(in-scope-prefixes('not a node'), '|')"),
        "xml"
    );
    assert!(boolean(&d, "() instance of xs:string?"));
    assert!(!boolean(&d, "(1, 2) instance of xs:decimal"));
    assert!(boolean(&d, "1 instance of item()"));
    assert!(!boolean(&d, "/r/a instance of xs:string"));
    assert!(!boolean(&d, "(1, 2) castable as xs:int"));
    assert!(boolean(&d, "5 le 5"));
    assert!(boolean(&d, "4 lt 5"));
    assert!(boolean(&d, "'a' eq 'a'"));
    assert!(boolean(&d, "'a' le 'b'"));
    assert!(boolean(&d, "'b' ge 'a'"));
    assert!(boolean(&d, "'a' ne 'b'"));
    assert_eq!(string(&d, "'42' cast as xs:integer"), "42");
    assert_eq!(string(&d, "'kept' treat as xs:string"), "kept");
    assert!(
        XPath::compile("'nope' cast as xs:integer")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .is_err()
    );
    assert!(
        XPath::compile("xs:date('not-a-date')")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .is_err()
    );
    assert!(
        XPath::compile("10 div xs:integer('0')")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .is_err()
    );
    assert!(
        XPath::compile("10 mod xs:integer('0')")
            .unwrap()
            .evaluate(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
            .is_err()
    );
    let error = XPath::compile("not-a-constructor:date('x')")
        .unwrap()
        .evaluate_string(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap_err();
    assert!(error.to_string().contains("undeclared host function"));
}

/// `XPath` 1.0 §4.2 measures strings in characters. BMP cases distinguish characters from bytes;
/// astral cases also distinguish characters from UTF-16 code units.
#[test]
fn string_functions_count_characters_not_bytes_or_code_units() {
    let d = doc("<r><a>日本語</a><b>a😀b</b></r>");

    // Three characters, nine bytes.
    assert_eq!(number(&d, "string-length('日本語')"), 3.0);
    assert_eq!(number(&d, "string-length(/r/a)"), 3.0);
    // Three characters, seven bytes, four UTF-16 code units.
    assert_eq!(number(&d, "string-length('a😀b')"), 3.0);
    assert_eq!(number(&d, "string-length(/r/b)"), 3.0);

    // Indices and lengths are in characters, and a byte-sliced implementation cannot even return
    // the middle character here without splitting one.
    assert_eq!(string(&d, "substring('日本語', 2, 1)"), "本");
    assert_eq!(string(&d, "substring('日本語', 2)"), "本語");
    assert_eq!(string(&d, "substring(/r/a, 1, 2)"), "日本");
    assert_eq!(string(&d, "substring('a😀b', 2, 1)"), "😀");
    assert_eq!(string(&d, "substring('a😀b', 2)"), "😀b");
    assert_eq!(string(&d, "substring(/r/b, 3, 1)"), "b");

    // Out-of-range indices clamp in characters too, so a byte-based bound would over- or
    // under-shoot rather than simply returning the tail.
    assert_eq!(string(&d, "substring('日本語', 0, 2)"), "日");
    assert_eq!(string(&d, "substring('日本語', 4)"), "");

    // The search-based functions split on a character boundary rather than a byte one.
    assert_eq!(string(&d, "substring-before('日本語', '本')"), "日");
    assert_eq!(string(&d, "substring-after('日本語', '本')"), "語");
    assert!(boolean(&d, "contains('日本語', '本')"));
    assert!(boolean(&d, "starts-with('日本語', '日')"));

    // `translate` maps character-for-character, so a multi-byte source and a single-byte
    // replacement must not corrupt the surrounding text.
    assert_eq!(string(&d, "translate('日本語', '本', 'X')"), "日X語");
    assert_eq!(string(&d, "translate('a😀b', '😀', 'Z')"), "aZb");
    // Deletion: a source character with no replacement is dropped whole.
    assert_eq!(string(&d, "translate('日本語', '本', '')"), "日語");

    assert_eq!(string(&d, "normalize-space('  日 本  語 ')"), "日 本 語");
    assert_eq!(string(&d, "concat('日', '本', '語')"), "日本語");
}

#[test]
fn sequence_string_and_substring_functions_preserve_each_item() {
    let document = doc("<r><n>one</n><n>two</n></r>");

    assert_eq!(
        XPath::compile("data(/r/n)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Seq(vec![
            Value::Str("one".to_string()),
            Value::Str("two".to_string())
        ])
    );
    assert_eq!(string(&document, "string-join(data(/r/n), '-')"), "one-two");
    assert_eq!(string(&document, "substring('aé日z', 2, 2)"), "é日");
    assert_eq!(string(&document, "substring('abc', 4, 2)"), "");
    assert_eq!(string(&document, "substring-before('abc', 'b')"), "a");
    assert_eq!(string(&document, "substring-after('abc', 'b')"), "c");
    assert_eq!(string(&document, "substring-before('abc', 'z')"), "");
    assert_eq!(string(&document, "substring-after('abc', 'z')"), "");
    assert!(!boolean(&document, "starts-with('ab', 'b')"));
    let error = XPath::compile("unknown-function()")
        .unwrap()
        .evaluate_string(
            NavigatorExt::node(&document, document.root_handle().as_node())
                .expect("retained source node"),
        )
        .unwrap_err();
    assert!(error.to_string().contains("undeclared host function"));
}

#[test]
fn date_time_components_strip_exact_timezone_suffixes() {
    let document = doc("<r/>");

    assert_eq!(
        XPath::compile("year-from-date(xs:date('2026-08-26-07:00'))")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2026.0)
    );
    assert_eq!(
        XPath::compile("seconds-from-time(xs:time('21:31:54.5Z'))")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(54.5)
    );
    assert_eq!(
        XPath::compile("seconds-from-time(xs:time('21:31:54.5-07:00'))")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(54.5)
    );
}

#[test]
fn defaulted_core_functions_use_the_context_node() {
    let document = doc("<r><n> 12 </n></r>");
    let n = document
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
        XPath::compile("string-length()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, n).expect("retained source node"))
            .unwrap(),
        Value::Num(4.0)
    );
    assert_eq!(
        XPath::compile("normalize-space()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, n).expect("retained source node"))
            .unwrap(),
        Value::Str("12".to_string())
    );
    assert_eq!(
        XPath::compile("number()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, n).expect("retained source node"))
            .unwrap(),
        Value::Num(12.0)
    );
    assert_eq!(
        XPath::compile("local-name()")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, n).expect("retained source node"))
            .unwrap(),
        Value::Str("n".to_string())
    );
    assert_eq!(string(&document, "local-name(/r/n/text())"), "");
    assert_eq!(string(&document, "namespace-uri(/r/n)"), "");
}

#[test]
fn language_ids_xsd_alias_and_rounding_boundaries_are_exact() {
    let document =
        doc("<r xml:lang='en' xml:id='root'><n>root</n><m>other</m><target xml:id='other'/></r>");

    assert!(boolean(&document, "/r/lang('en')"));
    assert!(!boolean(&document, "/r/lang('e')"));
    assert_eq!(
        XPath::compile("count(id('root root'))")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(
        XPath::compile("count(id(/r/n | /r/m))")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap(),
        Value::Num(2.0)
    );
    assert!(boolean(&document, "'12' castable as xs:decimal"));
    assert!(boolean(&document, "'12' castable as xsd:integer"));
    assert_eq!(
        XPath::compile("round(-0.5)")
            .unwrap()
            .evaluate(
                NavigatorExt::node(&document, document.root_handle().as_node())
                    .expect("retained source node")
            )
            .unwrap()
            .to_number(&document)
            .to_bits(),
        (-0.0_f64).to_bits()
    );
}

#[test]
fn round_preserves_non_finite_and_signed_zero_values() {
    let document = doc("<r/>");
    let root = document.root_handle().as_node();

    assert!(
        XPath::compile("round(number('not-a-number'))")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap()
            .to_number(&document)
            .is_nan()
    );
    assert!(
        XPath::compile("round(1 div 0)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap()
            .to_number(&document)
            .is_infinite()
    );
    assert_eq!(
        XPath::compile("round(-0)")
            .unwrap()
            .evaluate(NavigatorExt::node(&document, root).expect("retained source node"))
            .unwrap()
            .to_number(&document)
            .to_bits(),
        (-0.0_f64).to_bits()
    );
}

/// De-duplication must still be by *value*, order-preserving, and cross-type-aware.
#[test]
fn distinct_values_keeps_its_semantics() {
    let d = doc("<r><a>b</a><a>a</a><a>b</a><a>c</a><a>a</a></r>");
    let v = XPath::compile("string-join(distinct-values(//a), ',')")
        .unwrap()
        .evaluate(NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"))
        .unwrap();
    assert_eq!(v.to_string_value(&d), "b,a,c");
    assert_eq!(string(&d, "string-join(distinct-values('a'), ',')"), "a");
}

#[test]
fn string_join_reads_a_variable_separator() {
    let d = doc("<r/>");
    let context = Context::new().with_variable("sep", Value::Str("-".into()));
    assert_eq!(
        XPath::compile("string-join(('a', 'b'), $sep)")
            .unwrap()
            .evaluate_string_with(
                NavigatorExt::node(&d, root(&d)).expect("retained source node"),
                &context
            )
            .unwrap(),
        "a-b"
    );
}

/// `round()` must not use `floor(x + 0.5)`: `0.499_999_999_999_999_94 + 0.5` rounds to exactly
/// `1.0` in IEEE-754, so that naive form returns 1 where the spec requires 0.
#[test]
fn round_does_not_round_up_the_largest_double_below_a_half() {
    let d = doc("<r/>");
    let round = |e: &str| {
        XPath::compile(e)
            .unwrap()
            .evaluate(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap()
            .to_number(&d)
    };

    assert_eq!(round("round(0.49999999999999994)"), 0.0);
    assert_eq!(round("round(-0.49999999999999994)"), -0.0);

    // Documented behaviour that must not regress.
    assert_eq!(round("round(0.5)"), 1.0);
    assert_eq!(round("round(-0.5)"), -0.0);
    assert_eq!(round("round(2.5)"), 3.0);
    assert_eq!(round("round(-2.5)"), -2.0);
    assert_eq!(round("round(1.5)"), 2.0);
    assert_eq!(round("round(-1.5)"), -1.0);
    assert_eq!(round("round(4503599627370497)"), 4_503_599_627_370_497.0);
}

/// `id()` is strict: it only recognizes attributes actually declared of type `ID` (via a DTD
/// `ATTLIST … ID` or the `xml:id` attribute), not any attribute merely named `id`. The
/// conformance corpus, which relies on DTD-declared IDs, depends on this behavior.
#[test]
fn id_is_strict_about_untyped_id_attributes() {
    let d = doc(r#"<r><a id="x1"/><b xml:id="x2"/></r>"#);
    let count = |e: &str| {
        XPath::compile(e)
            .unwrap()
            .select_nodes(
                NavigatorExt::node(&d, d.root_handle().as_node()).expect("retained source node"),
            )
            .unwrap()
            .len()
    };
    assert_eq!(count("id('x1')"), 0, "plain @id must not be an ID");
    assert_eq!(count("id('x2')"), 1, "xml:id must be an ID");

    let dtd = doc(
        r#"<!DOCTYPE r [<!ELEMENT r ANY><!ELEMENT a EMPTY><!ATTLIST a id ID #IMPLIED>]>
           <r><a id="x1"/></r>"#,
    );
    let n = XPath::compile("id('x1')")
        .unwrap()
        .select_nodes(
            NavigatorExt::node(&dtd, dtd.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap()
        .len();
    assert_eq!(n, 1, "a DTD-declared ID attribute must be an ID");
}

#[test]
fn cor66_in_scope_prefixes_does_not_duplicate_explicit_xml_binding() {
    let d = doc(r#"<r xmlns:xml="http://www.w3.org/XML/1998/namespace" xmlns:a="urn:a"/>"#);
    let result = value(&d, "in-scope-prefixes(/r)");
    assert!(matches!(result, Value::Seq(_)));
    if let Value::Seq(prefixes) = result {
        assert_eq!(prefixes.len(), 2);
        assert_eq!(
            prefixes
                .iter()
                .filter(|v| matches!(v, Value::Str(s) if s == "xml"))
                .count(),
            1
        );
        assert!(
            prefixes
                .iter()
                .any(|v| matches!(v, Value::Str(s) if s == "a"))
        );
    }
}

#[test]
fn cor106_current_datetime_agrees_with_current_date_and_time() {
    let d = doc("<r/>");
    assert!(boolean(
        &d,
        "hours-from-dateTime(current-dateTime()) = hours-from-time(current-time())"
    ));
    assert!(boolean(
        &d,
        "current-dateTime() = concat(current-date(), 'T', current-time())"
    ));
}
