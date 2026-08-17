//! Constraining facets on simple types: enumeration, range, length, digit and pattern facets.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::too_many_lines,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::{
    bad, bad_schema, compile_and_validate, compile_str, invalid_messages, ok, order_errors,
    order_ok, schema_with_type,
};
use core::fmt::Write as _;
use exemel::ErrorCategory;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn derived_enumerations_replace_atomic_list_and_simple_content_base_sets() {
    for (base, derived, element) in [
        (
            r#"<xs:simpleType name="Base"><xs:restriction base="xs:string"><xs:enumeration value="a"/><xs:enumeration value="b"/><xs:enumeration value="c"/></xs:restriction></xs:simpleType>"#,
            r#"<xs:simpleType name="Derived"><xs:restriction base="Base"><xs:enumeration value="a"/></xs:restriction></xs:simpleType>"#,
            "Derived",
        ),
        (
            r#"<xs:simpleType name="Words"><xs:list itemType="xs:string"/></xs:simpleType><xs:simpleType name="Base"><xs:restriction base="Words"><xs:enumeration value="a a"/><xs:enumeration value="b b"/></xs:restriction></xs:simpleType>"#,
            r#"<xs:simpleType name="Derived"><xs:restriction base="Base"><xs:enumeration value="a a"/></xs:restriction></xs:simpleType>"#,
            "Derived",
        ),
        (
            r#"<xs:simpleType name="Codes"><xs:restriction base="xs:string"><xs:enumeration value="a"/><xs:enumeration value="b"/></xs:restriction></xs:simpleType><xs:complexType name="Base"><xs:simpleContent><xs:extension base="Codes"/></xs:simpleContent></xs:complexType>"#,
            r#"<xs:complexType name="Derived"><xs:simpleContent><xs:restriction base="Base"><xs:enumeration value="a"/></xs:restriction></xs:simpleContent></xs:complexType>"#,
            "Derived",
        ),
        (
            r#"<xs:simpleType name="Base"><xs:restriction base="xs:string"><xs:enumeration value="a"/><xs:enumeration value="b"/></xs:restriction></xs:simpleType>"#,
            r#"<xs:simpleType name="Narrow"><xs:restriction base="Base"><xs:enumeration value="a"/></xs:restriction></xs:simpleType><xs:complexType name="Derived"><xs:simpleContent><xs:extension base="Narrow"/></xs:simpleContent></xs:complexType>"#,
            "Derived",
        ),
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">{base}{derived}<xs:element name="v" type="{element}"/></xs:schema>"#
        );
        let list = base.contains("<xs:list");
        ok(&schema, if list { "<v>a a</v>" } else { "<v>a</v>" });
        bad(&schema, if list { "<v>b b</v>" } else { "<v>b</v>" });
    }
}

#[test]
fn fixed_facets_compare_values_instead_of_lexical_spellings() {
    for (base, facet, original, equivalent, changed) in [
        ("xs:int", "maxInclusive", "10", "010", "9"),
        ("xs:decimal", "maxInclusive", "1.0", "1", "0.9"),
        ("xs:string", "maxLength", "10", "+010", "9"),
    ] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:simpleType name="Base"><xs:restriction base="{base}"><xs:{facet} value="{original}" fixed="true"/></xs:restriction></xs:simpleType>
              <xs:simpleType name="Derived"><xs:restriction base="Base"><xs:{facet} value="{equivalent}"/></xs:restriction></xs:simpleType>
              <xs:element name="v" type="Derived"/>
            </xs:schema>"#
        );
        ok(&schema, "<v>1</v>");
        bad_schema(
            &schema.replace(
                &format!(r#"value="{equivalent}""#),
                &format!(r#"value="{changed}""#),
            ),
            "is fixed in the base type",
        );
    }
}

#[test]
fn malformed_patterns_only_blame_unknown_blocks_under_error_policy() {
    use exemel::xsd::{SchemaOptions, UnknownBlockPolicy};

    let schema = schema_with_type("xs:string", r#"<xs:pattern value="\p{IsFoo}[a"/>"#);
    for policy in [
        UnknownBlockPolicy::EmptySet,
        UnknownBlockPolicy::MatchAll,
        UnknownBlockPolicy::Error,
    ] {
        let options = SchemaOptions::default().with_unknown_block_policy(policy);
        let error =
            crate::support::compile_str_with_options(&schema, |_| None, &options).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("invalid 'pattern' facet"), "{message}");
        assert_eq!(
            message.contains("unrecognized Unicode block"),
            policy == UnknownBlockPolicy::Error,
            "{message}"
        );
    }
}

#[test]
fn fixed_facets_remain_enforced_beyond_sixty_four_base_types() {
    let mut schema = String::from(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:simpleType name="T0"><xs:restriction base="xs:string"><xs:maxLength value="100" fixed="true"/></xs:restriction></xs:simpleType>"#,
    );
    for index in 1..=70 {
        write!(
            schema,
            r#"<xs:simpleType name="T{index}"><xs:restriction base="T{}"/></xs:simpleType>"#,
            index - 1
        )
        .unwrap();
    }
    schema.push_str(r#"<xs:simpleType name="Derived"><xs:restriction base="T70"><xs:maxLength value="100"/></xs:restriction></xs:simpleType><xs:element name="v" type="Derived"/></xs:schema>"#);
    ok(&schema, "<v>text</v>");
    bad_schema(
        &schema.replace(
            r#"<xs:maxLength value="100"/>"#,
            r#"<xs:maxLength value="99"/>"#,
        ),
        "is fixed in the base type",
    );
}

#[test]
fn gregorian_year_bounds_use_numeric_order_for_all_year_widths() {
    for (base, suffix) in [("xs:gYear", ""), ("xs:gYearMonth", "-06")] {
        let upper = schema_with_type(base, &format!("<xs:maxInclusive value='2030{suffix}'/>"));
        ok(&upper, &format!("<v>2029{suffix}</v>"));
        bad(&upper, &format!("<v>10000{suffix}</v>"));
        bad(&upper, &format!("<v>999999999999999999999999{suffix}</v>"));
        let lower = schema_with_type(base, &format!("<xs:minInclusive value='-0001{suffix}'/>"));
        bad(&lower, &format!("<v>-0005{suffix}</v>"));
        bad(&lower, &format!("<v>-999999999999999999999999{suffix}</v>"));
        ok(&lower, &format!("<v>0001{suffix}</v>"));
    }
}

#[test]
fn calendar_ranges_reject_mixed_timezone_uncertainty() {
    for (base, bound, overlapping, definitely_before, definitely_after) in [
        (
            "xs:dateTime",
            "2000-01-01T00:00:00Z",
            "1999-12-31T20:00:00",
            "1999-12-31T09:00:00",
            "2000-01-02T00:00:00",
        ),
        (
            "xs:date",
            "2000-01-01Z",
            "2000-01-01",
            "1999-12-30",
            "2000-01-03",
        ),
        ("xs:gYear", "2000Z", "2000", "1999", "2001"),
    ] {
        let maximum = schema_with_type(base, &format!("<xs:maxInclusive value='{bound}'/>"));
        bad(&maximum, &format!("<v>{overlapping}</v>"));
        ok(&maximum, &format!("<v>{definitely_before}</v>"));
        bad(&maximum, &format!("<v>{definitely_after}</v>"));
        let minimum = schema_with_type(base, &format!("<xs:minInclusive value='{bound}'/>"));
        bad(&minimum, &format!("<v>{overlapping}</v>"));
        ok(&minimum, &format!("<v>{definitely_after}</v>"));
        let unzoned = bound.strip_suffix('Z').unwrap();
        let maximum = schema_with_type(base, &format!("<xs:maxInclusive value='{unzoned}'/>"));
        bad(&maximum, &format!("<v>{bound}</v>"));
    }
}

#[test]
fn every_range_facet_rejects_incomparable_durations() {
    for facet in [
        "minInclusive",
        "maxInclusive",
        "minExclusive",
        "maxExclusive",
    ] {
        for (bound, value) in [("P1M", "P30D"), ("P30D", "P1M")] {
            let schema =
                schema_with_type("xs:duration", &format!(r#"<xs:{facet} value="{bound}"/>"#));
            bad(&schema, &format!("<v>{value}</v>"));
        }
        let schema = schema_with_type("xs:duration", &format!(r#"<xs:{facet} value="P30D"/>"#));
        for (days, valid) in [
            (29, matches!(facet, "maxInclusive" | "maxExclusive")),
            (30, matches!(facet, "minInclusive" | "maxInclusive")),
            (31, matches!(facet, "minInclusive" | "minExclusive")),
        ] {
            assert_eq!(
                compile_and_validate(&schema, &format!("<v>P{days}D</v>"), |_| None).is_ok(),
                valid,
                "{facet}, {days}"
            );
        }
    }
}

#[test]
fn duration_ranges_preserve_adjacent_large_seconds_and_decimal_fractions() {
    for (below, bound, above) in [
        (
            "PT9007199254740991S",
            "PT9007199254740992S",
            "PT9007199254740993S",
        ),
        (
            "-PT9007199254740993S",
            "-PT9007199254740992S",
            "-PT9007199254740991S",
        ),
        (
            "PT0.1000000000000000001S",
            "PT0.1000000000000000002S",
            "PT0.1000000000000000003S",
        ),
        (
            "-PT0.1000000000000000003S",
            "-PT0.1000000000000000002S",
            "-PT0.1000000000000000001S",
        ),
    ] {
        for facet in [
            "minInclusive",
            "maxInclusive",
            "minExclusive",
            "maxExclusive",
        ] {
            let schema =
                schema_with_type("xs:duration", &format!(r#"<xs:{facet} value="{bound}"/>"#));
            for (value, valid) in [
                (below, matches!(facet, "maxInclusive" | "maxExclusive")),
                (bound, matches!(facet, "minInclusive" | "maxInclusive")),
                (above, matches!(facet, "minInclusive" | "minExclusive")),
            ] {
                assert_eq!(
                    compile_and_validate(&schema, &format!("<v>{value}</v>"), |_| None).is_ok(),
                    valid,
                    "{facet}: {value} versus {bound}"
                );
            }
        }
    }
    let seconds = 9_007_199_254_740_993_u64;
    for sign in ["", "-"] {
        let bound = format!("{sign}PT{seconds}S");
        let schema = schema_with_type(
            "xs:duration",
            &format!(r#"<xs:minInclusive value="{bound}"/><xs:maxInclusive value="{bound}"/>"#),
        );
        let equivalent = format!(
            "{sign}P{}DT{}H{}M{}S",
            seconds / 86_400,
            seconds % 86_400 / 3_600,
            seconds % 3_600 / 60,
            seconds % 60
        );
        ok(&schema, &format!("<v>{equivalent}</v>"));
        bad(&schema, &format!("<v>{sign}PT{}S</v>", seconds + 1));
    }
}

#[test]
fn atomic_enumerations_and_assertions_keep_both_constraints() {
    let schema = schema_with_type(
        "xs:int",
        r#"<xs:enumeration value="-1"/><xs:enumeration value="1"/>
        <xs:assertion test="$value ge 0"/>"#,
    );
    ok(&schema, "<v>1</v>");
    bad(&schema, "<v>-1</v>");
    bad(&schema, "<v>2</v>");
}

#[test]
fn qname_and_notation_patterns_check_lexical_prefixes_after_expanded_enumeration() {
    for base in ["QName", "NOTATION"] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
              xmlns:n="urn:notations" targetNamespace="urn:notations">
              <xs:notation name="gif" public="urn:gif"/>
              <xs:simpleType name="Restricted"><xs:restriction base="xs:{base}">
                <xs:enumeration value="n:gif"/><xs:pattern value="n:.*"/>
              </xs:restriction></xs:simpleType>
              <xs:element name="v" type="n:Restricted"/>
            </xs:schema>"#
        );
        ok(
            &schema,
            r#"<v xmlns="urn:notations" xmlns:n="urn:notations">n:gif</v>"#,
        );
        let error = compile_and_validate(
            &schema,
            r#"<v xmlns="urn:notations" xmlns:n="urn:notations" xmlns:other="urn:notations">other:gif</v>"#,
            |_| None,
        )
        .unwrap_err();
        let messages = invalid_messages(error);
        assert_eq!(messages.len(), 1, "{base}: {messages:?}");
        assert!(messages[0].contains("pattern"), "{base}: {messages:?}");
    }
}

#[test]
fn qname_enumerations_keep_schema_bindings_in_atomic_lists_unions_and_inheritance() {
    for (definitions, list) in [
        (
            r#"<xs:simpleType name="Raw"><xs:restriction base="xs:QName"/></xs:simpleType>"#,
            false,
        ),
        (
            r#"<xs:simpleType name="Raw"><xs:list itemType="xs:QName"/></xs:simpleType>"#,
            true,
        ),
        (
            r#"<xs:simpleType name="Raw"><xs:union memberTypes="xs:QName xs:int"/></xs:simpleType>"#,
            false,
        ),
        (
            r#"<xs:simpleType name="Item"><xs:union memberTypes="xs:QName xs:int"/></xs:simpleType>
            <xs:simpleType name="Raw"><xs:list itemType="t:Item"/></xs:simpleType>"#,
            true,
        ),
        (
            r#"<xs:simpleType name="Names"><xs:list itemType="xs:QName"/></xs:simpleType>
            <xs:simpleType name="Raw"><xs:union memberTypes="t:Names xs:int"/></xs:simpleType>"#,
            true,
        ),
    ] {
        for unprefixed in [false, true] {
            let lexical = match (list, unprefixed) {
                (true, true) => "item other",
                (true, false) => "p:item p:other",
                (false, true) => "item",
                (false, false) => "p:item",
            };
            let schema = format!(
                r#"
                <xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
                    xmlns="urn:a" xmlns:p="urn:a" xmlns:t="urn:elements" targetNamespace="urn:elements">
                    {definitions}
                    <xs:simpleType name="Base"><xs:restriction base="t:Raw">
                        <xs:enumeration value="{lexical}"/>
                    </xs:restriction></xs:simpleType>
                    <xs:simpleType name="E" xmlns:p="urn:b"><xs:restriction base="t:Base"/></xs:simpleType>
                    <xs:element name="v" type="t:E"/>
                </xs:schema>"#
            );
            for (bindings, prefix, valid) in [
                (r#"xmlns:q="urn:a""#, "q:", true),
                (r#"xmlns:p="urn:b" xmlns:q="urn:a""#, "q:", true),
                (r#"xmlns:p="urn:b""#, "p:", false),
                (r#"xmlns="urn:a""#, "", true),
                (r#"xmlns="urn:b""#, "", false),
                ("", "", false),
            ] {
                let value = if list {
                    format!("{prefix}item {prefix}other")
                } else {
                    format!("{prefix}item")
                };
                let xml = format!(r#"<x:v xmlns:x="urn:elements" {bindings}>{value}</x:v>"#);
                let result = compile_and_validate(&schema, &xml, |_| None);
                if valid {
                    assert!(result.is_ok(), "{definitions}: {xml}: {result:?}");
                } else {
                    let messages = invalid_messages(result.unwrap_err());
                    assert!(
                        messages
                            .iter()
                            .any(|message| message.contains("enumerated")),
                        "{messages:?}"
                    );
                }
            }
            let invalid_schema = schema.replace(lexical, &lexical.replace("p:", "unbound:"));
            if !unprefixed {
                bad_schema(&invalid_schema, "enumeration");
            }
        }
    }
}

#[test]
fn notation_enumerations_keep_default_and_prefixed_schema_namespaces() {
    const IMPORT: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:b">
        <xs:notation name="item" public="urn:item"/>
    </xs:schema>"#;
    for lexical in ["p:item", "item"] {
        let schema = format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"
            xmlns="urn:a" xmlns:t="urn:a" xmlns:p="urn:a" targetNamespace="urn:a">
            <xs:import namespace="urn:b" schemaLocation="other.xsd"/>
            <xs:notation name="item" public="urn:item"/>
            <xs:simpleType name="E"><xs:restriction base="xs:NOTATION">
                <xs:enumeration value="{lexical}"/>
            </xs:restriction></xs:simpleType>
            <xs:element name="v" type="t:E"/>
        </xs:schema>"#
        );
        for (bindings, value, valid) in [
            (r#"xmlns:q="urn:a""#, "q:item", true),
            (r#"xmlns="urn:a""#, "item", true),
            (r#"xmlns:p="urn:b""#, "p:item", false),
            (r#"xmlns="urn:b""#, "item", false),
        ] {
            let xml = format!(r#"<x:v xmlns:x="urn:a" {bindings}>{value}</x:v>"#);
            let result = compile_and_validate(&schema, &xml, |location| {
                (location == "other.xsd").then(|| IMPORT.to_owned())
            });
            if valid {
                assert!(result.is_ok(), "{xml}: {result:?}");
            } else {
                let messages = invalid_messages(result.unwrap_err());
                assert!(
                    messages
                        .iter()
                        .any(|message| message.contains("enumerated")),
                    "{messages:?}"
                );
            }
        }
    }
    let schema = schema_with_type("xs:QName", r#"<xs:enumeration value="xml:lang"/>"#);
    ok(&schema, "<v>xml:lang</v>");
    bad(&schema, r#"<v xmlns:p="urn:not-xml">p:lang</v>"#);
    bad_schema(
        &schema_with_type("xs:QName", r#"<xs:enumeration value="unbound:item"/>"#),
        "prefix",
    );
}

#[test]
fn linear_pattern_unicode_class_work_stops_at_each_budget_boundary() {
    let class = format!("[{}λ]", "a".repeat(996));
    let shorter_class = format!("[{}λ]", "a".repeat(995));
    for (pattern, count, valid) in [
        (format!("{class}{{19999}}"), 19_999, true),
        (format!("{class}{{20000}}"), 20_000, false),
        (format!("{class}{{19999}}{shorter_class}λ"), 20_001, false),
    ] {
        let schema = schema_with_type("xs:string", &format!(r#"<xs:pattern value="{pattern}"/>"#));
        // An unlimited validation allowance isolates the per-value step cap.
        let schema = compile_str(&schema, |_| None)
            .unwrap()
            .with_max_validation_work(u64::MAX);
        let xml = format!("<v>{}</v>", "λ".repeat(count));
        let instance = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
        match schema.validate(&instance) {
            Ok(report) => assert!(valid && report.is_valid(), "count {count}"),
            Err(error) => {
                assert!(!valid, "count {count}: {error}");
                assert_eq!(
                    error.category(),
                    ErrorCategory::ResourceLimit,
                    "count {count}"
                );
            }
        }
    }
}

// The facet-by-primitive validity matrix.
//
// Facet coverage elsewhere in the suite is by example: a test picks a datatype, picks a facet, and
// pins one interesting value. That finds bugs in the cases someone thought of. This matrix is the
// systematic form — a table of (facet, primitive, boundary value) triples with the expected
// verdict derived from the XSD 1.1 Datatypes specification rather than from running the
// implementation, so a wrong verdict is a bug rather than a recorded regression.
//
// Every row carries the reason for its verdict, because the interesting rows are precisely the
// ones where the obvious answer is wrong: `NaN` matches an `enumeration` naming it but satisfies
// no range bound, `-0` and `0` are the same value for both, and an `xs:float` bound is applied at
// single precision so `16777217` and `16777216` are indistinguishable.

/// One row of the matrix: a facet applied to a primitive, an instance value, and whether that
/// instance is valid — with the reason, which is printed when the row disagrees with the
/// implementation.
struct Row {
    /// The `xs:` local name of the primitive the restriction is based on.
    primitive: &'static str,
    /// The facet elements, verbatim, as they appear inside `xs:restriction`.
    facets: &'static str,
    /// The instance value, as element content.
    value: &'static str,
    /// Whether the instance is valid against the restriction.
    valid: bool,
    /// Why, in specification terms.
    why: &'static str,
}

const fn row(
    primitive: &'static str,
    facets: &'static str,
    value: &'static str,
    valid: bool,
    why: &'static str,
) -> Row {
    Row {
        primitive,
        facets,
        value,
        valid,
        why,
    }
}

/// Rows exercising `enumeration`, whose comparison is by value-space membership and therefore
/// insensitive to lexical form but sensitive to the value-space identity of the special values.
fn enumeration_rows() -> Vec<Row> {
    vec![
        // --- float / double special values -----------------------------------------------
        row(
            "float",
            r#"<xs:enumeration value="NaN"/>"#,
            "NaN",
            true,
            "XSD 1.1 distinguishes identity from equality: NaN is identical to itself (though not \
             arithmetically equal to itself), and enumeration is set membership",
        ),
        row(
            "double",
            r#"<xs:enumeration value="NaN"/>"#,
            "NaN",
            true,
            "same rule for double",
        ),
        row(
            "float",
            r#"<xs:enumeration value="NaN"/>"#,
            "0",
            false,
            "an ordinary value is not the NaN member",
        ),
        row(
            "float",
            r#"<xs:enumeration value="1"/>"#,
            "NaN",
            false,
            "NaN is not identical to any ordinary value",
        ),
        row(
            "float",
            r#"<xs:enumeration value="0"/>"#,
            "-0",
            true,
            "exemel compares float enumerations by arithmetic equality, under which +0 and -0 are \
             one value",
        ),
        row(
            "double",
            r#"<xs:enumeration value="-0"/>"#,
            "0",
            true,
            "the same collapse, in the other direction",
        ),
        row(
            "double",
            r#"<xs:enumeration value="0.0"/>"#,
            "-0.0E0",
            true,
            "lexical form is irrelevant: all four spellings are the same value",
        ),
        row(
            "float",
            r#"<xs:enumeration value="INF"/>"#,
            "+INF",
            true,
            "the optional leading + is lexical only (XSD 1.1 added +INF to the lexical space)",
        ),
        row(
            "float",
            r#"<xs:enumeration value="INF"/>"#,
            "-INF",
            false,
            "the two infinities are distinct values",
        ),
        // --- float single precision -------------------------------------------------------
        row(
            "float",
            r#"<xs:enumeration value="16777216"/>"#,
            "16777217",
            true,
            "xs:float is IEEE single precision, in which 2^24 and 2^24+1 round to the same value",
        ),
        row(
            "double",
            r#"<xs:enumeration value="16777216"/>"#,
            "16777217",
            false,
            "xs:double has the precision to keep them apart",
        ),
        // --- decimal ----------------------------------------------------------------------
        row(
            "decimal",
            r#"<xs:enumeration value="1.0"/>"#,
            "1.000",
            true,
            "trailing fractional zeroes do not change a decimal's value",
        ),
        row(
            "decimal",
            r#"<xs:enumeration value="1"/>"#,
            "+1.0",
            true,
            "nor does an explicit + or an added point",
        ),
        row(
            "decimal",
            r#"<xs:enumeration value="0"/>"#,
            "-0",
            true,
            "decimal has a single zero — the sign is not part of the value",
        ),
        row(
            "decimal",
            r#"<xs:enumeration value="9007199254740992"/>"#,
            "9007199254740993",
            false,
            "decimal is arbitrary precision, so the two values either side of 2^53 stay distinct \
             (an f64-backed comparison would merge them)",
        ),
        // --- boolean ----------------------------------------------------------------------
        row(
            "boolean",
            r#"<xs:enumeration value="true"/>"#,
            "1",
            true,
            "boolean has two values and four literals",
        ),
        row(
            "boolean",
            r#"<xs:enumeration value="false"/>"#,
            "1",
            false,
            "the other value",
        ),
        // --- dateTime -----------------------------------------------------------------------
        row(
            "dateTime",
            r#"<xs:enumeration value="2000-01-01T00:00:00Z"/>"#,
            "1999-12-31T24:00:00Z",
            true,
            "24:00:00 denotes midnight starting the next day, so the two literals are one value",
        ),
        row(
            "dateTime",
            r#"<xs:enumeration value="2000-01-01T12:00:00Z"/>"#,
            "2000-01-01T13:00:00+01:00",
            true,
            "the same instant written in a different timezone",
        ),
        // --- duration -----------------------------------------------------------------------
        row(
            "duration",
            r#"<xs:enumeration value="P1Y"/>"#,
            "P12M",
            true,
            "a duration's value is (months, seconds); 1Y and 12M are the same months count",
        ),
        row(
            "duration",
            r#"<xs:enumeration value="P1D"/>"#,
            "PT24H",
            true,
            "and 1 day is the same seconds count as 24 hours",
        ),
        row(
            "duration",
            r#"<xs:enumeration value="P1M"/>"#,
            "P30D",
            false,
            "months and days are separate components and never convert",
        ),
        // --- string family -------------------------------------------------------------------
        row(
            "string",
            r#"<xs:enumeration value="a b"/>"#,
            "a  b",
            false,
            "string has whiteSpace=preserve, so the two literals are different values",
        ),
        row(
            "token",
            r#"<xs:enumeration value="a b"/>"#,
            "  a  b  ",
            true,
            "token has whiteSpace=collapse, which is applied before the facet is checked",
        ),
        row(
            "hexBinary",
            r#"<xs:enumeration value="0F"/>"#,
            "0f",
            true,
            "hexBinary digits are case-insensitive in the value space",
        ),
    ]
}

/// Rows exercising the four range facets, whose comparison uses the (possibly partial) order on
/// the value space rather than value-space membership.
fn range_rows() -> Vec<Row> {
    vec![
        // --- NaN is incomparable ------------------------------------------------------------
        row(
            "float",
            r#"<xs:minInclusive value="0"/>"#,
            "NaN",
            false,
            "NaN is incomparable with every value, so `NaN >= 0` is false and the bound is not \
             satisfied",
        ),
        row(
            "float",
            r#"<xs:maxInclusive value="0"/>"#,
            "NaN",
            false,
            "and `NaN <= 0` is equally false",
        ),
        row(
            "double",
            r#"<xs:minExclusive value="-1"/><xs:maxExclusive value="1"/>"#,
            "NaN",
            false,
            "NaN escapes a two-sided bound just as easily as a one-sided one",
        ),
        row(
            "double",
            r#"<xs:minInclusive value="0"/>"#,
            "INF",
            true,
            "the infinities, unlike NaN, are ordered — INF is the maximum",
        ),
        row(
            "double",
            r#"<xs:minInclusive value="0"/>"#,
            "-INF",
            false,
            "and -INF the minimum",
        ),
        // --- signed zero is one value for bounds ---------------------------------------------
        row(
            "float",
            r#"<xs:minInclusive value="0"/>"#,
            "-0",
            true,
            "XSD 1.1 treats +0 and -0 as arithmetically equal for bounds checking even where it \
             treats them as distinct values",
        ),
        row(
            "float",
            r#"<xs:maxInclusive value="-0"/>"#,
            "0",
            true,
            "the same equality, from the other side",
        ),
        row(
            "double",
            r#"<xs:minExclusive value="-0"/>"#,
            "0",
            false,
            "if +0 and -0 are equal then +0 does not exceed -0, so an exclusive bound rejects it",
        ),
        // --- float single precision ------------------------------------------------------------
        row(
            "float",
            r#"<xs:maxExclusive value="16777217"/>"#,
            "16777216",
            false,
            "both literals round to the same xs:float, so the value does not lie strictly below \
             the bound (evaluating the bound at double precision would wrongly accept)",
        ),
        row(
            "double",
            r#"<xs:maxExclusive value="16777217"/>"#,
            "16777216",
            true,
            "at double precision they are distinct and the value is genuinely smaller",
        ),
        // --- decimal precision ------------------------------------------------------------------
        row(
            "decimal",
            r#"<xs:maxExclusive value="9007199254740993"/>"#,
            "9007199254740992",
            true,
            "decimal comparison is exact, so the two values either side of 2^53 stay ordered",
        ),
        row(
            "decimal",
            r#"<xs:minInclusive value="1.10"/>"#,
            "1.1",
            true,
            "trailing zeroes do not change the value, so the bound is met exactly",
        ),
        // --- calendar ------------------------------------------------------------------------
        row(
            "date",
            r#"<xs:minInclusive value="2000-02-29"/>"#,
            "2000-02-29",
            true,
            "2000 is a leap year (divisible by 400), so the bound's own literal is a valid date",
        ),
        row(
            "dateTime",
            r#"<xs:maxInclusive value="2000-01-01T00:00:00Z"/>"#,
            "1999-12-31T19:00:00-05:00",
            true,
            "timezone offsets are normalized before comparison; this is the same instant",
        ),
        row(
            "dateTime",
            r#"<xs:maxExclusive value="2000-01-01T00:00:00Z"/>"#,
            "1999-12-31T19:00:00-05:00",
            false,
            "and being the same instant, it is not strictly earlier",
        ),
        // --- duration is only partially ordered -------------------------------------------------
        row(
            "duration",
            r#"<xs:minInclusive value="P1Y"/>"#,
            "P13M",
            true,
            "13 months exceeds 12 in every reference frame, so the comparison is determinate",
        ),
        row(
            "duration",
            r#"<xs:minInclusive value="P1Y"/>"#,
            "P11M",
            false,
            "and 11 months falls short in every reference frame",
        ),
    ]
}

/// Rows exercising the facets whose applicability is the point: `length` counts different units per
/// primitive, and the digit facets apply only to the decimal family.
fn length_and_digit_rows() -> Vec<Row> {
    vec![
        // --- length units differ by primitive ---------------------------------------------------
        row(
            "string",
            r#"<xs:length value="2"/>"#,
            "ab",
            true,
            "string length is counted in characters",
        ),
        row(
            "string",
            r#"<xs:length value="1"/>"#,
            "\u{1f600}",
            true,
            "and a character is a code point, not a UTF-16 or UTF-8 unit",
        ),
        row(
            "hexBinary",
            r#"<xs:length value="2"/>"#,
            "00FF",
            true,
            "hexBinary length is counted in octets, so four hex digits are two",
        ),
        row(
            "hexBinary",
            r#"<xs:length value="4"/>"#,
            "00FF",
            false,
            "counting digits instead of octets would wrongly accept",
        ),
        row(
            "base64Binary",
            r#"<xs:length value="3"/>"#,
            "YWJj",
            true,
            "base64Binary length is also in octets: four characters decode to three",
        ),
        row(
            "anyURI",
            r#"<xs:length value="7"/>"#,
            "http://",
            true,
            "anyURI length is in characters of the literal",
        ),
        row(
            "NMTOKENS",
            r#"<xs:length value="2"/>"#,
            "a b",
            true,
            "for a list type, length counts items rather than characters",
        ),
        row(
            "NMTOKENS",
            r#"<xs:length value="3"/>"#,
            "a b",
            false,
            "counting characters would give 3 and wrongly accept",
        ),
        row(
            "string",
            r#"<xs:minLength value="1"/>"#,
            "",
            false,
            "the empty string has length 0",
        ),
        row(
            "token",
            r#"<xs:minLength value="1"/>"#,
            "   ",
            false,
            "whiteSpace=collapse reduces an all-whitespace literal to the empty string first, so \
             the length facet sees 0",
        ),
        // --- digit facets ------------------------------------------------------------------------
        row(
            "decimal",
            r#"<xs:totalDigits value="3"/>"#,
            "1.23",
            true,
            "totalDigits counts significant digits either side of the point",
        ),
        row(
            "decimal",
            r#"<xs:totalDigits value="3"/>"#,
            "0001.23",
            true,
            "leading zeroes are not significant",
        ),
        row(
            "decimal",
            r#"<xs:totalDigits value="3"/>"#,
            "1.230",
            true,
            "and neither are trailing fractional zeroes",
        ),
        row(
            "decimal",
            r#"<xs:totalDigits value="3"/>"#,
            "1.234",
            false,
            "four significant digits exceeds the facet",
        ),
        row(
            "decimal",
            r#"<xs:fractionDigits value="2"/>"#,
            "1.20",
            true,
            "fractionDigits is an upper bound and trailing zeroes do not count against it",
        ),
        row(
            "decimal",
            r#"<xs:fractionDigits value="2"/>"#,
            "1.234",
            false,
            "three fractional digits exceeds it",
        ),
        row(
            "integer",
            r#"<xs:fractionDigits value="0"/>"#,
            "12",
            true,
            "fractionDigits is fixed at 0 for integer, and restating it is legal",
        ),
        // --- whiteSpace --------------------------------------------------------------------------
        row(
            "string",
            r#"<xs:whiteSpace value="replace"/><xs:enumeration value="a b"/>"#,
            "a\tb",
            true,
            "replace turns tab, newline and carriage return into spaces before the facet check",
        ),
        row(
            "string",
            r#"<xs:whiteSpace value="collapse"/><xs:enumeration value="a b"/>"#,
            " a \t b ",
            true,
            "collapse additionally folds runs and trims the ends",
        ),
        row(
            "string",
            r#"<xs:whiteSpace value="replace"/><xs:enumeration value="a b"/>"#,
            "a  b",
            false,
            "replace does not fold runs, so two spaces stay two",
        ),
        // --- pattern -----------------------------------------------------------------------------
        row(
            "string",
            r#"<xs:pattern value="a+"/>"#,
            "aaa",
            true,
            "an XSD pattern is implicitly anchored at both ends and this matches entirely",
        ),
        row(
            "string",
            r#"<xs:pattern value="a+"/>"#,
            "baaa",
            false,
            "an unanchored regex engine would find `aaa` inside and wrongly accept",
        ),
        row(
            "decimal",
            r#"<xs:pattern value="[0-9]+"/>"#,
            "1.0",
            false,
            "pattern applies to the literal, not to the canonical form of the value",
        ),
        row(
            "token",
            r#"<xs:pattern value="a b"/>"#,
            "  a  b  ",
            true,
            "whiteSpace is applied before pattern, so the collapsed form is what is matched",
        ),
    ]
}

fn schema(primitive: &str, facets: &str) -> String {
    format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
             <xs:element name="r" type="t"/>
             <xs:simpleType name="t"><xs:restriction base="xs:{primitive}">{facets}</xs:restriction></xs:simpleType>
           </xs:schema>"#
    )
}

fn run(rows: &[Row]) {
    let mut wrong = Vec::new();
    for r in rows {
        let s = schema(r.primitive, r.facets);
        // The restriction itself must be a legal schema; a row that fails to compile is testing
        // nothing, and silently reads as "instance invalid".
        assert!(
            crate::support::compile_str(&s, |_| None).is_ok(),
            "row does not compile: xs:{} with {}",
            r.primitive,
            r.facets
        );
        let got = crate::support::compile_and_validate(&s, format!("<r>{}</r>", r.value), |_| None)
            .is_ok();
        if got != r.valid {
            wrong.push(format!(
                "xs:{} {} value {:?}: expected {}, got {} — {}",
                r.primitive,
                r.facets,
                r.value,
                if r.valid { "valid" } else { "invalid" },
                if got { "valid" } else { "invalid" },
                r.why
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {} rows disagree with the specification:\n  {}",
        wrong.len(),
        rows.len(),
        wrong.join("\n  ")
    );
}

#[test]
fn enumeration_matrix() {
    run(&enumeration_rows());
}

#[test]
fn range_matrix() {
    run(&range_rows());
}

#[test]
fn length_and_digit_matrix() {
    run(&length_and_digit_rows());
}

#[test]
fn enumeration_facet_enforced_on_attribute() {
    order_ok(
        r#"<order currency="EUR"><id>1</id><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#,
    );
    let e = order_errors(
        r#"<order currency="GBP"><id>1</id><item priority="p"><sku>x</sku><qty>1</qty></item></order>"#,
    );
    assert!(e.iter().any(|m| m.contains("enumerated")), "{e:?}");
}

const FACET_SCHEMA: &str = r#"<?xml version="1.0"?>
<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="v">
    <xs:complexType>
      <xs:sequence>
        <xs:element name="score">
          <xs:simpleType>
            <xs:restriction base="xs:int">
              <xs:minInclusive value="0"/>
              <xs:maxInclusive value="100"/>
            </xs:restriction>
          </xs:simpleType>
        </xs:element>
        <xs:element name="code">
          <xs:simpleType>
            <xs:restriction base="xs:string">
              <xs:length value="3"/>
            </xs:restriction>
          </xs:simpleType>
        </xs:element>
        <xs:element name="when" type="xs:date"/>
      </xs:sequence>
    </xs:complexType>
  </xs:element>
</xs:schema>"#;

#[test]
fn numeric_range_and_length_and_date_facets() {
    assert!(
        compile_and_validate(
            FACET_SCHEMA,
            "<v><score>50</score><code>ABC</code><when>2026-07-13</when></v>",
            |_| None
        )
        .is_ok()
    );

    let e = invalid_messages(
        compile_and_validate(
            FACET_SCHEMA,
            "<v><score>150</score><code>ABC</code><when>2026-07-13</when></v>",
            |_| None,
        )
        .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("maxInclusive")), "{e:?}");

    let e = invalid_messages(
        compile_and_validate(
            FACET_SCHEMA,
            "<v><score>50</score><code>ABCD</code><when>2026-07-13</when></v>",
            |_| None,
        )
        .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("length")), "{e:?}");

    let e = invalid_messages(
        compile_and_validate(
            FACET_SCHEMA,
            "<v><score>50</score><code>ABC</code><when>13-07-2026</when></v>",
            |_| None,
        )
        .unwrap_err(),
    );
    assert!(e.iter().any(|m| m.contains("Date")), "{e:?}");
}

const DIGITS: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
  <xs:element name="price">
    <xs:simpleType>
      <xs:restriction base="xs:decimal">
        <xs:totalDigits value="5"/>
        <xs:fractionDigits value="2"/>
      </xs:restriction>
    </xs:simpleType>
  </xs:element>
</xs:schema>"#;

#[test]
fn total_and_fraction_digits() {
    ok(DIGITS, "<price>123.45</price>");
    bad(DIGITS, "<price>1234.56</price>"); // 6 total digits
    bad(DIGITS, "<price>1.234</price>"); // 3 fraction digits
}

#[test]
fn bignum_decimal_facets_are_exact() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n"><xs:simpleType><xs:restriction base="xs:decimal">
        <xs:maxInclusive value="12345678901234567890.12345678901234567890"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<n>12345678901234567890.12345678901234567890</n>");
    bad(schema, "<n>12345678901234567890.12345678901234567891</n>");
    ok(schema, &format!("<n>{}</n>", "0".repeat(80)));
    ok(
        schema,
        &format!("<n>-{}.{}</n>", "0".repeat(40), "0".repeat(40)),
    );
}

#[test]
fn date_facets_compare_date_values() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="d"><xs:simpleType><xs:restriction base="xs:date">
        <xs:minInclusive value="2020-01-01"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<d>2020-01-01</d>");
    bad(schema, "<d>2019-12-31</d>");
}

#[test]
fn numeric_facets_do_not_use_f64_precision() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="n"><xs:simpleType><xs:restriction base="xs:integer">
        <xs:maxInclusive value="9007199254740992"/>
      </xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<n>9007199254740992</n>");
    bad(schema, "<n>9007199254740993</n>");
}

#[test]
fn simple_type_restrictions_inherit_base_facets() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Base"><xs:restriction base="xs:string"><xs:maxLength value="3"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="Derived"><xs:restriction base="Base"><xs:minLength value="1"/></xs:restriction></xs:simpleType>
      <xs:element name="v" type="Derived"/>
    </xs:schema>"#;
    ok(schema, "<v>abc</v>");
    bad(schema, "<v>abcd</v>");
}

#[test]
fn enumeration_uses_value_space() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="b"><xs:simpleType><xs:restriction base="xs:boolean"><xs:enumeration value="true"/></xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<b>1</b>");
    bad(schema, "<b>0</b>");
}

#[test]
fn counting_facet_values_are_validated() {
    let mk = |facet: &str, value: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
              <xs:element name="v"><xs:simpleType><xs:restriction base="xs:string">
                <xs:{facet} value="{value}"/>
              </xs:restriction></xs:simpleType></xs:element>
            </xs:schema>"#
        )
    };
    // A non-integer / empty counting-facet value is a schema error (XSTS
    // DataTypes_w3c/NMTOKENS_minLength004, NMTOKENS_maxLength001).
    assert!(
        compile_and_validate(mk("minLength", "a"), "<v>x</v>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    assert!(
        compile_and_validate(mk("maxLength", ""), "<v>x</v>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    assert!(
        compile_and_validate(mk("length", "-1"), "<v>x</v>", |_| None)
            .is_err_and(crate::support::is_schema_error)
    );
    // A valid nonNegativeInteger value compiles.
    assert!(compile_and_validate(mk("minLength", "0"), "<v>x</v>", |_| None).is_ok());
}

#[test]
fn whitespace_collapse_uses_only_xml_whitespace() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="t"><xs:simpleType><xs:restriction base="xs:token"><xs:pattern value="a b"/></xs:restriction></xs:simpleType></xs:element>
    </xs:schema>"#;
    ok(schema, "<t>a   b</t>");
    bad(schema, "<t>a\u{00a0}b</t>");
}

#[test]
fn inherited_pattern_facets_are_conjoined_across_restriction_steps() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="Upper"><xs:restriction base="xs:string"><xs:pattern value="[A-Z]+"/></xs:restriction></xs:simpleType>
      <xs:simpleType name="Three"><xs:restriction base="Upper"><xs:pattern value="..."/></xs:restriction></xs:simpleType>
      <xs:element name="v" type="Three"/>
    </xs:schema>"#;
    ok(schema, "<v>ABC</v>");
    bad(schema, "<v>AB</v>");
    bad(schema, "<v>abc</v>");
}

#[test]
fn union_enumeration_uses_member_value_space() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="NumberOrWord">
        <xs:union memberTypes="xs:int xs:string"/>
      </xs:simpleType>
      <xs:simpleType name="OnlyOne">
        <xs:restriction base="NumberOrWord">
          <xs:enumeration value="1"/>
        </xs:restriction>
      </xs:simpleType>
      <xs:element name="v" type="OnlyOne"/>
    </xs:schema>"#;
    ok(schema, "<v>+1</v>");
    ok(schema, "<v>01</v>");
    bad(schema, "<v>2</v>");
}

#[test]
fn datetimestamp_restriction_explicit_timezone_must_be_required() {
    // The built-in dateTimeStamp fixes explicitTimezone to required; a restriction may not set it to
    // optional/prohibited (XSD Datatypes §3.4.28; XSTS dateTimeStamp/d3_4_28si11).
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let s = |tz: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="t"><xs:restriction base="xs:dateTimeStamp">
            <xs:explicitTimezone value="{tz}"/>
          </xs:restriction></xs:simpleType>
        </xs:schema>"#
        )
    };
    let v11 = || SchemaOptions::default().with_version(SchemaVersion::Xsd11);
    assert!(crate::support::compile_str_with_options(s("optional"), |_| None, &v11()).is_err());
    assert!(crate::support::compile_str_with_options(s("prohibited"), |_| None, &v11()).is_err());
    assert!(crate::support::compile_str_with_options(s("required"), |_| None, &v11()).is_ok());
}

#[test]
fn fixed_facet_may_not_be_changed_by_a_restriction() {
    // A base facet marked fixed="true" may not be given a different value by a derived restriction
    // (XSD Datatypes §4.1.2; XSTS yearMonthDuration/d3_4_26si11).
    let schema = |derived_min: &str| {
        format!(
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <xs:simpleType name="base"><xs:restriction base="xs:integer">
            <xs:minInclusive value="10" fixed="true"/>
          </xs:restriction></xs:simpleType>
          <xs:simpleType name="derived"><xs:restriction base="base">
            <xs:minInclusive value="{derived_min}"/>
          </xs:restriction></xs:simpleType>
        </xs:schema>"#
        )
    };
    // Changing the fixed minInclusive to a different value is invalid.
    assert!(crate::support::compile_str(schema("15"), |_| None).is_err());
    // Repeating the same fixed value is allowed.
    assert!(crate::support::compile_str(schema("10"), |_| None).is_ok());
}

/// length / minLength / maxLength facets do not constrain QName (or NOTATION). (XSTS NIST
/// atomic-QName-maxLength: values longer than the facet are Intended-Valid.)
#[test]
fn length_facets_do_not_constrain_qname() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="e">
        <xs:simpleType><xs:restriction base="xs:QName">
        <xs:maxLength value="1"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#;
    // A 16-character QName is valid despite maxLength="1".
    assert!(
        compile_and_validate(
            schema,
            r#"<e xmlns:xthe="http://x">xthe:aand-be.qua</e>"#,
            |_| None
        )
        .is_ok()
    );
}

/// Facet bound co-constraints: a decimal-derived restriction whose effective range facets (own plus
/// any implicit built-in integer bound) describe an empty value space is invalid (XSTS
/// DataTypes_w3c/positiveInteger_maxExclusive001).
#[test]
fn facet_range_bounds_must_not_be_empty() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let restrict = |base: &str, facet: &str| {
        format!(
            r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}">{facet}</xs:restriction></xs:simpleType></xs:schema>"#
        )
    };
    // positiveInteger has an implicit minInclusive of 1, so maxExclusive="1" is empty → invalid.
    assert!(
        crate::support::compile_str(
            restrict("xs:positiveInteger", r#"<xs:maxExclusive value="1"/>"#),
            |_| None
        )
        .is_err()
    );
    // maxExclusive="2" leaves the value {1}, so it is valid.
    assert!(
        crate::support::compile_str(
            restrict("xs:positiveInteger", r#"<xs:maxExclusive value="2"/>"#),
            |_| None
        )
        .is_ok()
    );
    // Explicit inverted bounds on plain integer are invalid.
    assert!(
        crate::support::compile_str(
            restrict(
                "xs:integer",
                r#"<xs:minInclusive value="5"/><xs:maxInclusive value="3"/>"#
            ),
            |_| None
        )
        .is_err()
    );
    // minInclusive == maxInclusive is a single-value type, which is valid.
    assert!(
        crate::support::compile_str(
            restrict(
                "xs:integer",
                r#"<xs:minInclusive value="5"/><xs:maxInclusive value="5"/>"#
            ),
            |_| None
        )
        .is_ok()
    );
    // nonNegativeInteger (implicit min 0) with maxExclusive="0" is empty → invalid.
    assert!(
        crate::support::compile_str(
            restrict("xs:nonNegativeInteger", r#"<xs:maxExclusive value="0"/>"#),
            |_| None
        )
        .is_err()
    );
}

/// A derived `maxInclusive` on a `date` type must not exceed the base's once timezones are
/// normalized to UTC (XSTS DataTypes_w3c/date_maxInclusive008): `2005-01-18-14:00` (= 14:00Z) is
/// *later* than `2005-01-19+14:00` (= 10:00Z), so restricting the latter to the former is invalid.
#[test]
fn date_max_inclusive_restriction_respects_timezones() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let schema = |base_max: &str, derived_max: &str| {
        format!(
            r#"<xs:schema {ns}>
                 <xs:simpleType name="b"><xs:restriction base="xs:date">
                   <xs:maxInclusive value="{base_max}"/></xs:restriction></xs:simpleType>
                 <xs:simpleType name="d"><xs:restriction base="b">
                   <xs:maxInclusive value="{derived_max}"/></xs:restriction></xs:simpleType>
               </xs:schema>"#
        )
    };
    // Derived UTC instant is greater than the base's => invalid restriction.
    assert!(
        crate::support::compile_str(schema("2005-01-19+14:00", "2005-01-18-14:00"), |_| None)
            .is_err()
    );
    // A genuinely tighter derived bound is fine.
    assert!(
        crate::support::compile_str(schema("2005-01-19+14:00", "2005-01-17+14:00"), |_| None)
            .is_ok()
    );
}

/// Facet co-occurrence: `length` excludes `min`/`maxLength`, `min`/`maxInclusive` excludes the
/// matching `Exclusive`, and single-instance facets may not repeat (XSD Datatypes §4.3; XSTS
/// DataTypes_w3c/*_length006).
#[test]
fn facet_co_occurrence_is_enforced() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |facets: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="xs:string">{facets}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st(r#"<xs:length value="5"/><xs:minLength value="1"/>"#).is_err());
    assert!(st(r#"<xs:maxLength value="5"/><xs:maxLength value="6"/>"#).is_err());
    assert!(crate::support::compile_str(format!(
        r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="xs:int"><xs:minInclusive value="1"/><xs:minExclusive value="2"/></xs:restriction></xs:simpleType></xs:schema>"#
    ), |_| None)
    .is_err());
    // Enumeration and pattern may legitimately repeat.
    assert!(st(r#"<xs:enumeration value="a"/><xs:enumeration value="b"/>"#).is_ok());
}

/// Facet values must be lexically valid instances of the (atomic) base type, e.g. an empty
/// `maxInclusive`/`enumeration` on `xs:decimal` is a schema error (XSTS DataTypes_w3c/decimal_*).
#[test]
fn facet_values_are_validated_against_the_base_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |base: &str, facet: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}">{facet}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st("xs:decimal", r#"<xs:enumeration value=""/>"#).is_err());
    assert!(st("xs:decimal", r#"<xs:maxInclusive value=""/>"#).is_err());
    assert!(st("xs:decimal", r#"<xs:minInclusive value="abc"/>"#).is_err());
    assert!(st("xs:integer", r#"<xs:maxInclusive value="1.5"/>"#).is_err());
    // Valid values pass; unknown/foreign bases are not second-guessed.
    assert!(st("xs:decimal", r#"<xs:enumeration value="5.50"/>"#).is_ok());
    assert!(st("xs:string", r#"<xs:enumeration value=""/>"#).is_ok());
}

/// Facet applicability by base type: totalDigits/fractionDigits only on decimal-derived types;
/// length-family never on numeric; range facets never on string (XSD Datatypes §4.3).
#[test]
fn facet_applicability_by_base_type() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |base: &str, facet: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}">{facet}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st("xs:string", r#"<xs:totalDigits value="3"/>"#).is_err());
    assert!(st("xs:string", r#"<xs:minInclusive value="a"/>"#).is_err());
    assert!(st("xs:int", r#"<xs:maxLength value="3"/>"#).is_err());
    assert!(st("xs:double", r#"<xs:fractionDigits value="1"/>"#).is_err());
    // Applicable facets pass.
    assert!(st("xs:decimal", r#"<xs:totalDigits value="3"/>"#).is_ok());
    assert!(st("xs:string", r#"<xs:maxLength value="3"/>"#).is_ok());
    assert!(st("xs:int", r#"<xs:minInclusive value="1"/>"#).is_ok());
}

/// Empty facet values on gregorian types and out-of-order duration ranges are rejected (XSTS
/// DataTypes_w3c/gYearMonth_enumeration001, duration_minInclusive003).
#[test]
fn gregorian_empty_and_duration_ordering() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |base: &str, facets: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}">{facets}</xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    // Empty enumeration value on a gregorian type.
    assert!(st("xs:gYearMonth", r#"<xs:enumeration value=""/>"#).is_err());
    // A duration range whose min exceeds its max.
    assert!(
        st(
            "xs:duration",
            r#"<xs:minInclusive value="P2Y3MT2H"/><xs:maxInclusive value="P1Y1MT1H"/>"#
        )
        .is_err()
    );
    // A valid duration range stays accepted.
    assert!(
        st(
            "xs:duration",
            r#"<xs:minInclusive value="P1Y"/><xs:maxInclusive value="P2Y"/>"#
        )
        .is_ok()
    );
}

/// An integer-derived type has fractionDigits fixed at 0, so a non-zero fractionDigits is illegal
/// (XSTS DataTypes_w3c/int_fractionDigits004).
#[test]
fn integer_fraction_digits_must_be_zero() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |base: &str, val: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}"><xs:fractionDigits value="{val}"/></xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st("xs:int", "1").is_err());
    assert!(st("xs:integer", "2").is_err());
    assert!(st("xs:byte", "1").is_err());
    // Zero is fine, and decimal admits non-zero.
    assert!(st("xs:int", "0").is_ok());
    assert!(st("xs:decimal", "2").is_ok());
}

/// A restriction's range facet must fall within the base's opposite-kind bound, and its minimum may
/// not exceed the base's maximum (XSTS DataTypes_w3c/int_maxInclusive004c,int_minInclusive006d;
/// Wildcards_w3c/wildQ001).
#[test]
fn cross_facet_range_and_dup_anyattribute() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // maxInclusive at/above the base's maxExclusive.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:maxExclusive value="10"/></xs:restriction></xs:simpleType><xs:simpleType name="d"><xs:restriction base="b"><xs:maxInclusive value="11"/></xs:restriction></xs:simpleType>"#).is_err());
    // minInclusive above the base's maxInclusive.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:maxInclusive value="10"/></xs:restriction></xs:simpleType><xs:simpleType name="d"><xs:restriction base="b"><xs:minInclusive value="11"/></xs:restriction></xs:simpleType>"#).is_err());
    // A valid narrowing.
    assert!(c(r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:maxExclusive value="10"/></xs:restriction></xs:simpleType><xs:simpleType name="d"><xs:restriction base="b"><xs:maxInclusive value="8"/></xs:restriction></xs:simpleType>"#).is_ok());
    // Two anyAttribute in a simpleContent extension.
    assert!(c(r#"<xs:complexType name="t"><xs:simpleContent><xs:extension base="xs:string"><xs:anyAttribute/><xs:anyAttribute/></xs:extension></xs:simpleContent></xs:complexType>"#).is_err());
}

/// whiteSpace may only become more restrictive (XSTS DataTypes_w3c/token_whitespace001).
#[test]
fn whitespace_facet_monotonicity() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let st = |base: &str, ws: &str| {
        crate::support::compile_str(
            format!(
                r#"<xs:schema {ns}><xs:simpleType name="t"><xs:restriction base="{base}"><xs:whiteSpace value="{ws}"/></xs:restriction></xs:simpleType></xs:schema>"#
            ),
            |_| None,
        )
    };
    assert!(st("xs:token", "preserve").is_err());
    assert!(st("xs:token", "replace").is_err());
    assert!(st("xs:normalizedString", "preserve").is_err());
    assert!(st("xs:token", "collapse").is_ok());
    assert!(st("xs:string", "preserve").is_ok());
}

/// minInclusive must be below maxExclusive within one restriction, and a simple-content type may not
/// be extended with element content (XSTS Additional_w3c/addB021a,addB033).
#[test]
fn facet_consistency_and_simple_content_extension() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // minInclusive equal to maxExclusive yields an empty value space -> invalid.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"><xs:minInclusive value="10"/><xs:maxExclusive value="10"/></xs:restriction></xs:simpleType>"#).is_err());
    // A valid range is accepted.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:int"><xs:minInclusive value="5"/><xs:maxExclusive value="10"/></xs:restriction></xs:simpleType>"#).is_ok());
    // Extending a simple-content base with element content is invalid.
    assert!(c(r#"<xs:complexType name="B"><xs:simpleContent><xs:extension base="xs:string"/></xs:simpleContent></xs:complexType><xs:complexType name="D"><xs:complexContent><xs:extension base="B"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:extension></xs:complexContent></xs:complexType>"#).is_err());
}

/// whiteSpace may only become more restrictive across a restriction chain, including when the base
/// is a user simple type (XSTS SimpleType_w3c/stZ018).
#[test]
fn whitespace_monotonicity_user_base() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:simpleType name="a"><xs:restriction base="xs:string"><xs:whiteSpace value="collapse"/></xs:restriction></xs:simpleType>"#;
    // Loosening collapse -> replace against a user base is invalid.
    assert!(c(&format!(r#"{base}<xs:simpleType name="b"><xs:restriction base="a"><xs:whiteSpace value="replace"/></xs:restriction></xs:simpleType>"#)).is_err());
    // Keeping collapse is valid.
    assert!(c(&format!(r#"{base}<xs:simpleType name="b"><xs:restriction base="a"><xs:whiteSpace value="collapse"/></xs:restriction></xs:simpleType>"#)).is_ok());
}

/// A length/ordering/digit facet may not be applied to a restriction of xs:anySimpleType (XSTS
/// Additional_w3c/addB111, addB112).
#[test]
fn facet_on_any_simple_type_restriction() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    // A length facet on an anySimpleType restriction is invalid.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:anySimpleType"><xs:length value="9"/></xs:restriction></xs:simpleType>"#).is_err());
    // A maxInclusive on an anySimpleType restriction is invalid.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:anySimpleType"><xs:maxInclusive value="9"/></xs:restriction></xs:simpleType>"#).is_err());
    // Restricting a concrete primitive with length remains valid.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:string"><xs:length value="9"/></xs:restriction></xs:simpleType>"#).is_ok());
}

/// A facet may not appear inside a complexContent restriction — facets constrain simple types only
/// (XSTS Additional_w3c/test65911_3).
#[test]
fn facet_in_complex_content_is_invalid() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    assert!(c(r#"<xs:complexType name="t"><xs:complexContent><xs:restriction base="xs:anyType"><xs:length value="9"/></xs:restriction></xs:complexContent></xs:complexType>"#).is_err());
    // A normal complexContent restriction (with a particle) is valid.
    assert!(c(r#"<xs:complexType name="b"><xs:sequence><xs:element name="e" type="xs:string" minOccurs="0"/></xs:sequence></xs:complexType><xs:complexType name="t"><xs:complexContent><xs:restriction base="b"><xs:sequence><xs:element name="e" type="xs:string"/></xs:sequence></xs:restriction></xs:complexContent></xs:complexType>"#).is_ok());
}

/// A derived maxExclusive at or below the base's minimum leaves an empty value space (XSTS
/// DataTypes_w3c/int_maxExclusive004f).
#[test]
fn derived_max_exclusive_below_base_min_is_empty() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let base = r#"<xs:simpleType name="b"><xs:restriction base="xs:int"><xs:minInclusive value="10"/></xs:restriction></xs:simpleType>"#;
    // maxExclusive=9 with inherited minInclusive=10 -> empty.
    assert!(c(&format!(r#"{base}<xs:simpleType name="d"><xs:restriction base="b"><xs:maxExclusive value="9"/></xs:restriction></xs:simpleType>"#)).is_err());
    // A maxExclusive above the base minimum is valid.
    assert!(c(&format!(r#"{base}<xs:simpleType name="d"><xs:restriction base="b"><xs:maxExclusive value="20"/></xs:restriction></xs:simpleType>"#)).is_ok());
}

/// A length/ordering facet may not be applied to anySimpleType content in a simpleContent
/// restriction, though an empty restriction of it is valid (XSTS SimpleType_w3c/stZ010, stZ007).
#[test]
fn facet_on_any_simple_type_content() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let c = |body: &str| {
        crate::support::compile_str(format!("<xs:schema {ns}>{body}</xs:schema>"), |_| None)
    };
    let c10 = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema {ns}>{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd10),
        )
    };
    let base = r#"<xs:complexType name="t1"><xs:simpleContent><xs:extension base="xs:anySimpleType"/></xs:simpleContent></xs:complexType>"#;
    // minLength on anySimpleType content is invalid.
    assert!(c(&format!(r#"{base}<xs:complexType name="t2"><xs:simpleContent><xs:restriction base="t1"><xs:minLength value="1"/></xs:restriction></xs:simpleContent></xs:complexType>"#)).is_err());
    // An empty restriction of anySimpleType content leaves the content type as anySimpleType: valid
    // in XSD 1.0 but invalid in XSD 1.1 (W3C bug 14559; XSTS SimpleType_w3c/stZ007).
    let empty = format!(
        r#"{base}<xs:complexType name="t2"><xs:simpleContent><xs:restriction base="t1"/></xs:simpleContent></xs:complexType>"#
    );
    assert!(c(&empty).is_err());
    assert!(c10(&empty).is_ok());
}

/// A value-space facet value that is not a valid lexical form of the built-in base makes the schema
/// invalid — e.g. a gMonth bound in the obsolete `--MM--` form; year 0000 is accepted (XSD 1.1)
/// (XSTS DataTypes_w3c/gMonth_*, Zone/zone202).
#[test]
fn facet_values_must_be_valid_lexical_forms_of_the_base() {
    let ns = "xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"";
    let c = |base: &str, facet: &str| {
        crate::support::compile_str(
            format!(
                "<xs:schema {ns}><xs:simpleType name=\"t\"><xs:restriction base=\"{base}\">{facet}\
             </xs:restriction></xs:simpleType></xs:schema>"
            ),
            |_| None,
        )
    };
    // Obsolete gMonth lexical form in a facet value -> invalid.
    assert!(c("xs:gMonth", "<xs:minInclusive value=\"--01--\"/>").is_err());
    // Valid gMonth bound -> valid.
    assert!(c("xs:gMonth", "<xs:minInclusive value=\"--01\"/>").is_ok());
    // Year 0000 is a valid gYearMonth (XSD 1.1).
    assert!(c("xs:gYearMonth", "<xs:enumeration value=\"0000-06\"/>").is_ok());
}

/// `xs:duration` min/maxInclusive facets use the XSD partial order (via the four reference
/// dateTimes), so a duration whose month and day components disagree in direction is compared
/// correctly rather than treated as always-satisfying (XSTS NIST atomic-duration-minInclusive).
#[test]
fn duration_range_facets_use_the_reference_datetime_order() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"d\" type=\"t\"/>\
        <xs:simpleType name=\"t\"><xs:restriction base=\"xs:duration\">\
          <xs:minInclusive value=\"P1979Y05M22DT21H16M00S\"/></xs:restriction></xs:simpleType></xs:schema>";
    // Fewer months but more days than the bound -> below it under the reference-dateTime order.
    assert!(
        crate::support::compile_and_validate(schema, "<d>P1973Y12M29DT05H47M26S</d>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // A clearly larger duration satisfies minInclusive.
    assert!(
        crate::support::compile_and_validate(schema, "<d>P2000Y01M01DT00H00M00S</d>", |_| None)
            .is_ok()
    );
}

/// A length facet on `xs:NMTOKENS` (a list type) counts list items (tokens), not characters
/// (XSTS NIST list-NMTOKENS-length/minLength/maxLength).
#[test]
fn nmtokens_length_facets_count_tokens_not_characters() {
    let schema = "<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">\
        <xs:element name=\"doc\" type=\"t\"/>\
        <xs:simpleType name=\"t\"><xs:restriction base=\"xs:NMTOKENS\">\
          <xs:maxLength value=\"3\"/></xs:restriction></xs:simpleType></xs:schema>";
    // Three long tokens -> 3 items <= maxLength 3, valid (though the string is far longer than 3).
    assert!(
        crate::support::compile_and_validate(
            schema,
            "<doc>alpha-token beta-token gamma-token</doc>",
            |_| None
        )
        .is_ok()
    );
    // Four tokens -> exceeds maxLength 3.
    assert!(
        crate::support::compile_and_validate(schema, "<doc>a b c d</doc>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// The XSD 1.1 explicitTimezone facet: value validity, applicability to date/time types only,
/// restriction (cannot loosen required/prohibited), and the instance timezone-presence rule (XSTS
/// Zone/zone001-007). Also year 0000 is a valid dateTime in XSD 1.1.
#[test]
fn explicit_timezone_facet() {
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let c = |body: &str| {
        crate::support::compile_str_with_options(
            format!("<xs:schema xmlns:xs=\"http://www.w3.org/2001/XMLSchema\">{body}</xs:schema>"),
            |_| None,
            &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
        )
    };
    let time_req = r#"<xs:simpleType name="tr"><xs:restriction base="xs:time"><xs:explicitTimezone value="required"/></xs:restriction></xs:simpleType>"#;
    // Loosening required -> optional is invalid.
    assert!(c(&format!(r#"{time_req}<xs:simpleType name="t2"><xs:restriction base="tr"><xs:explicitTimezone value="optional"/></xs:restriction></xs:simpleType>"#)).is_err());
    // An invalid facet value is a schema error.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:time"><xs:explicitTimezone value="maybe"/></xs:restriction></xs:simpleType>"#).is_err());
    // explicitTimezone on a non-temporal type is invalid.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:string"><xs:explicitTimezone value="optional"/></xs:restriction></xs:simpleType>"#).is_err());
    // A narrowing restriction (optional -> required) is fine.
    assert!(c(r#"<xs:simpleType name="t"><xs:restriction base="xs:time"><xs:explicitTimezone value="required"/></xs:restriction></xs:simpleType>"#).is_ok());

    // Instance rule: required -> value must carry a timezone; prohibited -> must not.
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let sreq = format!(
        r#"<xs:schema {ns}><xs:element name="d"><xs:simpleType><xs:restriction base="xs:dateTime"><xs:explicitTimezone value="required"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#
    );
    assert!(
        crate::support::compile_and_validate(&sreq, "<d>2010-01-01T00:00:00Z</d>", |_| None)
            .is_ok()
    );
    assert!(
        crate::support::compile_and_validate(&sreq, "<d>2010-01-01T00:00:00</d>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    // Year 0000 is a valid dateTime in XSD 1.1.
    let sy = format!(r#"<xs:schema {ns}><xs:element name="d" type="xs:dateTime"/></xs:schema>"#);
    assert!(
        crate::support::compile_and_validate(&sy, "<d>0000-01-01T12:00:00</d>", |_| None).is_ok()
    );
}

/// dateTime/time enumeration comparison is by value: equal instants with different lexical forms
/// (`Z` vs `+00:00`, fractional `.000`, or a non-zero offset) match the same enumerated value
/// (XSD Datatypes value equality; XSTS Zone/zone205, DataTypes/dateTime_enumeration005).
#[test]
fn datetime_enumeration_compares_by_value() {
    let ns = r#"xmlns:xs="http://www.w3.org/2001/XMLSchema""#;
    let sd = format!(
        r#"<xs:schema {ns}><xs:element name="d"><xs:simpleType><xs:restriction base="xs:dateTime"><xs:enumeration value="2010-09-20T12:00:00Z"/></xs:restriction></xs:simpleType></xs:element></xs:schema>"#
    );
    // Same instant, different lexical forms -> match the enumeration.
    assert!(
        crate::support::compile_and_validate(&sd, "<d>2010-09-20T12:00:00Z</d>", |_| None).is_ok()
    );
    assert!(
        crate::support::compile_and_validate(&sd, "<d>2010-09-20T12:00:00.000+00:00</d>", |_| None)
            .is_ok()
    );
    assert!(
        crate::support::compile_and_validate(&sd, "<d>2010-09-20T13:00:00+01:00</d>", |_| None)
            .is_ok()
    );
    // A different instant does not match.
    assert!(
        crate::support::compile_and_validate(&sd, "<d>2010-09-20T12:00:01Z</d>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

/// Comparing a list value against an `enumeration` facet canonicalizes each token through the
/// item type, so a union item matches its first valid member's canonical form. Tokens valid
/// against no member (here the `"zzz"` enumeration literal) fall back to their lexical form
/// instead of derailing the comparison.
#[test]
fn list_enumeration_canonicalizes_union_items() {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="U"><xs:union memberTypes="xs:int xs:boolean"/></xs:simpleType>
      <xs:simpleType name="L"><xs:restriction>
        <xs:simpleType><xs:list itemType="U"/></xs:simpleType>
        <xs:enumeration value="01 true"/>
        <xs:enumeration value="zzz"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="e" type="L"/>
    </xs:schema>"#;

    // "1" and "01" are the same xs:int value, so the lexically different instance matches.
    compile_and_validate(schema, "<e>1 true</e>", |_| None).expect("canonical forms compare equal");

    let errors = compile_and_validate(schema, "<e>7 false</e>", |_| None)
        .expect_err("no enumeration member matches");
    assert_eq!(
        crate::support::invalid_messages(errors),
        ["/e: \"7 false\" is not one of the enumerated values"]
    );
}

/// Canonicalizing a list item through a deeply nested chain of unions stops at a fixed depth and
/// falls back to the lexical form rather than recursing without bound.
#[test]
fn list_enumeration_canonicalization_bounds_union_nesting() {
    const DEPTH: usize = 40;
    let mut unions = String::new();
    for i in 0..DEPTH {
        let member = if i + 1 < DEPTH {
            format!("U{}", i + 1)
        } else {
            "xs:string".to_string()
        };
        let _ = writeln!(
            unions,
            r#"<xs:simpleType name="U{i}"><xs:union memberTypes="{member}"/></xs:simpleType>"#
        );
    }
    let schema = format!(
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
          {unions}
          <xs:simpleType name="L"><xs:restriction>
            <xs:simpleType><xs:list itemType="U0"/></xs:simpleType>
            <xs:enumeration value="a b"/>
          </xs:restriction></xs:simpleType>
          <xs:element name="e" type="L"/>
        </xs:schema>"#
    );

    compile_and_validate(&schema, "<e>a b</e>", |_| None)
        .expect("the enumerated value still matches");
    let errors = compile_and_validate(&schema, "<e>c d</e>", |_| None)
        .expect_err("a different value does not match");
    assert_eq!(
        crate::support::invalid_messages(errors),
        ["/e: \"c d\" is not one of the enumerated values"]
    );
}

#[test]
fn only_xml_whitespace_is_stripped() {
    // Lexical-space trimming must strip only XML whitespace (`#x20 #x9 #xD #xA`), not the wider
    // set of Unicode whitespace: U+00A0 is not XML whitespace and must not be stripped before the
    // lexical check.
    let schema = schema_with_type("xs:int", "");
    assert!(crate::support::compile_and_validate(&schema, "<v> 5 </v>", |_| None).is_ok());
    assert!(crate::support::compile_and_validate(&schema, "<v>\t5\r\n</v>", |_| None).is_ok());
    assert!(
        crate::support::compile_and_validate(&schema, "<v>&#xA0;5</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(&schema, "<v>5&#x2028;</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn float_facets_use_single_precision() {
    // 16777217 is not representable as an f32: it rounds to 16777216.0, so it *is* equal to the
    // enumeration value and must be accepted (comparing at f64 precision would wrongly reject it).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v">
      <xs:simpleType><xs:restriction base="xs:float"><xs:enumeration value="16777216"/></xs:restriction></xs:simpleType>
    </xs:element></xs:schema>"#;
    let result = crate::support::compile_and_validate(xsd, "<v>16777217</v>", |_| None);
    assert!(result.is_ok(), "{result:?}");

    // maxExclusive: the next f32 below 1.0 is 0.99999994; 0.999999999 rounds to 1.0f32 and so is
    // NOT less than the bound (comparing at f64 precision would wrongly accept it as smaller).
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v">
      <xs:simpleType><xs:restriction base="xs:float"><xs:maxExclusive value="1.0"/></xs:restriction></xs:simpleType>
    </xs:element></xs:schema>"#;
    let result = crate::support::compile_and_validate(xsd, "<v>0.999999999</v>", |_| None);
    assert!(result.is_err(), "0.999999999 rounds to 1.0f32");
    let result = crate::support::compile_and_validate(xsd, "<v>0.99999994</v>", |_| None);
    assert!(result.is_ok(), "{result:?}");

    // xs:double keeps full precision.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="v">
      <xs:simpleType><xs:restriction base="xs:double"><xs:maxExclusive value="1.0"/></xs:restriction></xs:simpleType>
    </xs:element></xs:schema>"#;
    let result = crate::support::compile_and_validate(xsd, "<v>0.999999999</v>", |_| None);
    assert!(result.is_ok(), "{result:?}");
}

#[test]
fn list_enumeration_compares_item_values() {
    // The enumeration value and the instance value are the same *list* (1 2 3) written with
    // different whitespace and different (but equal) item lexicals.
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="ints"><xs:list itemType="xs:integer"/></xs:simpleType>
      <xs:element name="v"><xs:simpleType><xs:restriction base="ints">
        <xs:enumeration value="1 2 3"/>
      </xs:restriction></xs:simpleType></xs:element></xs:schema>"#;
    let result = crate::support::compile_and_validate(xsd, "<v>01 +2 3</v>", |_| None);
    assert!(result.is_ok(), "{result:?}");
    assert!(
        crate::support::compile_and_validate(xsd, "<v>1 2 4</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
    assert!(
        crate::support::compile_and_validate(xsd, "<v>1 2</v>", |_| None)
            .is_err_and(crate::support::is_invalid_instance)
    );
}

#[test]
fn an_assertion_facet_without_a_test_constrains_nothing() {
    use crate::support::ValidateLoadedDocument as _;
    use exemel::xsd::{SchemaOptions, SchemaVersion};
    let xsd = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:simpleType name="S"><xs:restriction base="xs:int">
        <xs:assertion/><xs:assertion test="$value lt 10"/>
      </xs:restriction></xs:simpleType>
      <xs:element name="v" type="S"/></xs:schema>"#;
    let schema = crate::support::compile_str_with_options(
        xsd,
        |_| None,
        &SchemaOptions::default().with_version(SchemaVersion::Xsd11),
    )
    .expect("an assertion facet may omit its test");
    let validate = |xml: &str| {
        schema.validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(xml)))
    };
    assert!(validate("<v>5</v>").is_ok());
    assert!(validate("<v>12</v>").is_err());
}
