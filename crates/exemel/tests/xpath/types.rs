//! `XPath` 2.0 type operators: `cast`, `castable`, `instance of`, constructors, and lexical checks.

use crate::support::{boolean, doc, number, value};
use exemel::xpath::Value;
use exemel::xpath::XPath;

#[test]
fn xpath2_type_operators_and_constructors() {
    let d = doc("<r><day>2008-01-01</day><n>42</n></r>");
    // castable as (lexical validity).
    assert!(boolean(&d, "/r/day castable as xs:date"));
    assert!(!boolean(&d, "/r/n castable as xs:date"));
    assert!(boolean(&d, "/r/n castable as xs:integer"));
    assert!(!boolean(&d, "'1.5' castable as xs:integer"));
    // instance of: a node-derived (untyped) value is untypedAtomic, not a specific type.
    assert!(boolean(&d, "data(/r/day) instance of xs:untypedAtomic"));
    assert!(boolean(&d, "not(data(/r/day) instance of xs:date)"));
    // xs: constructor functions produce typed values.
    assert!(boolean(&d, "xs:date(/r/day) = xs:date('2008-01-01')"));
    assert!(boolean(&d, "xs:integer(/r/n) gt 40"));
    // occurrence indicator: an empty sequence is castable as T? but not T.
    assert!(boolean(&d, "/r/missing castable as xs:date?"));
    assert!(!boolean(&d, "/r/missing castable as xs:date"));
}

#[test]
fn xpath2_lexical_type_checks_accept_and_reject_real_forms() {
    let d = doc("<r/>");
    for (ty, good, bad) in [
        ("int", "42", "4.2"),
        ("long", "-42", "long"),
        ("short", "7", "7.0"),
        ("byte", "+7", ""),
        ("nonNegativeInteger", "0", "-"),
        ("positiveInteger", "1", "one"),
        ("nonPositiveInteger", "-1", "."),
        ("negativeInteger", "-1", "+"),
        ("unsignedLong", "7", "seven"),
        ("unsignedInt", "7", "7.1"),
        ("unsignedShort", "7", " "),
        ("unsignedByte", "7", "NaN"),
        ("decimal", "+7.5", "."),
        ("dateTime", "2008-07-28T13:45:59Z", "2008-07-28"),
        ("time", "13:45:59-05:00", "13:45"),
        ("gYear", "-2008Z", "abc"),
        ("gYearMonth", "2008-07+05:00", "2008"),
        ("NCName", "valid_name", "1bad"),
        ("Name", "_name", ":bad"),
    ] {
        assert!(
            boolean(&d, &format!("'{good}' castable as xs:{ty}")),
            "{good:?} should be castable as {ty}"
        );
        assert!(
            !boolean(&d, &format!("'{bad}' castable as xs:{ty}")),
            "{bad:?} should not be castable as {ty}"
        );
    }
    assert!(boolean(
        &d,
        "'not checked strictly' castable as xs:duration"
    ));

    assert!(matches!(
        value(&d, "year-from-date('not-a-date')"),
        Value::Seq(v) if v.is_empty()
    ));
    assert!(matches!(
        value(&d, "minutes-from-time('bad')"),
        Value::Seq(v) if v.is_empty()
    ));
}

#[test]
fn lexical_cast_checks_require_every_character() {
    let document = doc("<r/>");

    assert!(!boolean(&document, "'1.2x' castable as xs:decimal"));
    assert!(!boolean(&document, "'12x' castable as xs:integer"));
    assert!(!boolean(&document, "'abcd!' castable as xs:NCName"));
    assert!(!boolean(&document, "'a:b' castable as xs:NCName"));
    assert!(boolean(&document, "'abcd' castable as xs:NCName"));
    assert!(boolean(&document, "'2026' castable as xs:gYear"));
    assert!(!boolean(&document, "'20x6' castable as xs:gYear"));
    assert!(!boolean(&document, "'123' castable as xs:gYear"));
}

#[test]
fn cor67_strict_xsd_integer_float_and_calendar_cast_validation() {
    let d = doc("<r/>");
    // Integer subtype bounds and -0 handling.
    for (expr, expected) in [
        ("127 castable as xs:byte", true),
        ("128 castable as xs:byte", false),
        ("(-128) castable as xs:byte", true),
        ("(-129) castable as xs:byte", false),
        ("32767 castable as xs:short", true),
        ("32768 castable as xs:short", false),
        ("(-32768) castable as xs:short", true),
        ("(-32769) castable as xs:short", false),
        ("2147483647 castable as xs:int", true),
        ("2147483648 castable as xs:int", false),
        ("'9223372036854775807' castable as xs:long", true),
        ("'9223372036854775808' castable as xs:long", false),
        ("'-0' castable as xs:unsignedByte", true),
        ("(-1) castable as xs:unsignedByte", false),
        ("255 castable as xs:unsignedByte", true),
        ("256 castable as xs:unsignedByte", false),
        ("65535 castable as xs:unsignedShort", true),
        ("65536 castable as xs:unsignedShort", false),
        ("4294967295 castable as xs:unsignedInt", true),
        ("4294967296 castable as xs:unsignedInt", false),
        ("'18446744073709551615' castable as xs:unsignedLong", true),
        ("'18446744073709551616' castable as xs:unsignedLong", false),
        ("0 castable as xs:positiveInteger", false),
        ("1 castable as xs:positiveInteger", true),
        ("0 castable as xs:negativeInteger", false),
        ("(-1) castable as xs:negativeInteger", true),
        ("0 castable as xs:nonPositiveInteger", true),
        ("1 castable as xs:nonPositiveInteger", false),
        ("'-0' castable as xs:nonNegativeInteger", true),
        ("(-1) castable as xs:nonNegativeInteger", false),
        // Float / double XSD lexical forms.
        ("'INF' castable as xs:double", true),
        ("'+INF' castable as xs:double", true),
        ("'-INF' castable as xs:float", true),
        ("'NaN' castable as xs:double", true),
        ("'1.5e2' castable as xs:double", true),
        ("'inf' castable as xs:double", false),
        ("'Infinity' castable as xs:double", false),
        ("'nan' castable as xs:double", false),
        // Calendar dates, leap years, times, dateTimes, and timezones.
        ("'2024-02-29' castable as xs:date", true),
        ("'2023-02-29' castable as xs:date", false),
        ("'2000-02-29' castable as xs:date", true),
        ("'1900-02-29' castable as xs:date", false),
        ("'2026-04-31' castable as xs:date", false),
        ("'2026-00-01' castable as xs:date", false),
        ("'2026-13-01' castable as xs:date", false),
        ("'2026-01-01ZT12:00:00' castable as xs:dateTime", false),
        ("'2026-01-01T12:00:00Z' castable as xs:dateTime", true),
        ("'2026-01-01T24:00:00Z' castable as xs:dateTime", true),
        ("'2026-01-01T24:01:00Z' castable as xs:dateTime", false),
        ("'12:00:00.' castable as xs:time", false),
        ("'12:00:00.5' castable as xs:time", true),
        ("'12:00:00+14:00' castable as xs:time", true),
        ("'12:00:00+14:01' castable as xs:time", false),
        ("'12:00:00+05:60' castable as xs:time", false),
        ("'24:00:00' castable as xs:time", true),
        ("'24:00:01' castable as xs:time", false),
        ("'2026-13' castable as xs:gYearMonth", false),
        ("'2026-12Z' castable as xs:gYearMonth", true),
        ("'0000' castable as xs:gYear", true),
        ("'00001' castable as xs:gYear", false),
        ("'999' castable as xs:gYear", false),
        ("'2026+15:00' castable as xs:gYear", false),
        ("'0' castable as xs:int", true),
        ("'999999999999999999999999999' castable as xs:long", false),
        ("'Z' castable as xs:date", false),
        ("'2026-01-01+ab:00' castable as xs:date", false),
        ("'2026-01-01+25:00' castable as xs:date", false),
        ("'2026-01-01T12:00:00+25:00' castable as xs:dateTime", false),
        ("'2026-01+25:00' castable as xs:gYearMonth", false),
    ] {
        assert_eq!(boolean(&d, expr), expected, "{expr}");
    }
    assert_eq!(number(&d, "xs:double('INF')"), f64::INFINITY);
    assert_eq!(number(&d, "xs:double('+INF')"), f64::INFINITY);
    assert_eq!(number(&d, "xs:double('-INF')"), f64::NEG_INFINITY);

    for invalid_cast in [
        "'128' cast as xs:byte",
        "'2023-02-29' cast as xs:date",
        "'inf' cast as xs:double",
        "'2026-01-01ZT12:00:00' cast as xs:dateTime",
    ] {
        assert!(
            XPath::compile(invalid_cast)
                .expect("invalid cast syntax compiles")
                .evaluate(d.root().as_node())
                .is_err(),
            "{invalid_cast}"
        );
    }
}
