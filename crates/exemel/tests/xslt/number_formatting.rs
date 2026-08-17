//! Tests for `format-number()` and `xsl:decimal-format`.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use crate::support::{HEADER, transform_str, xslt};
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::StylesheetOptions;

#[test]
fn decimal_format_aliases_resolve_for_literal_and_dynamic_arguments() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/>
        <xsl:decimal-format xmlns:a="urn:format" name="a:f" minus-sign="~"/>
        <xsl:template match="/" xmlns:b="urn:format">
          <xsl:value-of select="format-number(-7, '0', 'b:f')"/><xsl:text>|</xsl:text>
          <xsl:for-each select="/r/i">
            <xsl:value-of select="format-number(-7, @picture, @format)"/>
          </xsl:for-each>
        </xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        transform_str(
            sheet,
            "<r><i picture='0' format='b:f'/><i picture='0' format='b:f'/><i picture='0' format='b:f'/></r>"
        )
        .unwrap(),
        "~7|~7~7~7"
    );
}

#[test]
fn decimal_format_picture_plans_respect_owner_namespaces() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/>
        <xsl:decimal-format xmlns:a="urn:first" name="a:f" minus-sign="~"/>
        <xsl:decimal-format xmlns:a="urn:second" name="a:f" minus-sign="!"/>
        <xsl:decimal-format xmlns="urn:ignored" name="f" minus-sign="@"/>
        <xsl:decimal-format minus-sign="?"/>
        <xsl:template match="/" xmlns="urn:ignored">
          <xsl:value-of xmlns:p="urn:first" select="format-number(-7, '0', 'p:f')"/>
          <xsl:value-of xmlns:p="urn:second" select="format-number(-7, '0', 'p:f')"/>
          <xsl:value-of select="format-number(-7, '0', 'f')"/>
          <xsl:value-of select="format-number(-7, '0')"/>
          <xsl:text>|</xsl:text>
          <xsl:for-each select="/r/i">
            <xsl:value-of xmlns:p="urn:first" select="format-number(-7, @picture, @format)"/>
            <xsl:value-of xmlns:p="urn:second" select="format-number(-7, @picture, @format)"/>
          </xsl:for-each>
          <xsl:if test="/r/@unbound">
            <xsl:value-of select="format-number(-7, '0', 'p:f')"/>
          </xsl:if>
        </xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        transform_str(
            &sheet,
            "<r><i picture='0' format='p:f'/><i picture='0' format='p:f'/><i picture='0' format='p:f'/></r>"
        )
        .unwrap(),
        "~7!7@7?7|~7!7~7!7~7!7"
    );
    assert!(
        transform_str(sheet, "<r unbound='yes'/>")
            .unwrap_err()
            .to_string()
            .contains("undeclared namespace prefix")
    );
}

#[test]
fn decimal_format_alias_redeclarations_check_expanded_identity() {
    for conflicting in [false, true] {
        let sign = if conflicting { "!" } else { "~" };
        let sheet = format!(
            r#"{HEADER}
            <xsl:decimal-format xmlns:a="urn:format" name="a:f" minus-sign="~"/>
            <xsl:decimal-format xmlns:b="urn:format" name="b:f" minus-sign="{sign}"/>
            </xsl:stylesheet>"#
        );
        let result = crate::support::compile(sheet);
        if conflicting {
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("duplicate xsl:decimal-format with conflicting values")
            );
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn decimal_format_imports_and_includes_share_expanded_declarations() {
    let module = format!(
        r#"{HEADER}<xsl:decimal-format xmlns:a="urn:format" name="a:f" minus-sign="~"/>
        <xsl:template name="from-module" xmlns:b="urn:format">
          <xsl:value-of select="format-number(-7, '0', 'b:f')"/>
        </xsl:template></xsl:stylesheet>"#
    );
    for kind in ["import", "include"] {
        for conflicting in [false, true] {
            let sign = if conflicting { "!" } else { "~" };
            let main = format!(
                r#"{HEADER}<xsl:{kind} href="format.xsl"/><xsl:output method="text"/>
                <xsl:decimal-format xmlns:c="urn:format" name="c:f" minus-sign="{sign}"/>
                <xsl:template match="/" xmlns:d="urn:format">
                  <xsl:value-of select="format-number(-7, '0', 'd:f')"/>
                  <xsl:call-template name="from-module"/>
                </xsl:template></xsl:stylesheet>"#
            );
            let result =
                crate::support::compile_with_loader(main, &StylesheetOptions::new(), &|uri| {
                    assert_eq!(uri, "format.xsl");
                    Some(Document::parse(StringEventReader::from_str(&module)).unwrap())
                });
            if conflicting {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .contains("duplicate xsl:decimal-format with conflicting values")
                );
            } else {
                use crate::xslt_collected::CollectTransform as _;
                let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
                assert_eq!(
                    result.unwrap().collect_transform(&source).unwrap().output(),
                    "~7~7"
                );
            }
        }
    }
}

#[test]
fn decimal_format_names_reject_unbound_prefixes_and_invalid_qnames() {
    for (name, message) in [
        ("missing:f", "undeclared namespace prefix"),
        ("bad::f", "not a valid QName"),
        ("", "not a valid QName"),
    ] {
        let declaration =
            format!(r#"{HEADER}<xsl:decimal-format name="{name}"/></xsl:stylesheet>"#);
        assert!(
            crate::support::compile(declaration)
                .unwrap_err()
                .to_string()
                .contains(message)
        );
        for argument in [format!("'{name}'"), String::from("/r/@format")] {
            let sheet = format!(
                r#"{HEADER}<xsl:output method="text"/>
                <xsl:template match="/"><xsl:value-of select="format-number(7, '0', {argument})"/></xsl:template>
                </xsl:stylesheet>"#
            );
            assert!(
                transform_str(sheet, format!("<r format='{name}'/>"))
                    .unwrap_err()
                    .to_string()
                    .contains(message)
            );
        }
    }
}

#[test]
fn format_number_invalid_pictures_and_arg_counts_error() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let fmt = |expr: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><out><xsl:value-of select="{expr}"/></out></xsl:template></xsl:stylesheet>"#
        )
    };
    // §12.3: malformed picture strings are errors.
    for pic in ["#.#.#", "##0#0.00", "#;#;#", "#_#*#", "##,000.000.0000"] {
        assert_error(
            transform_str(fmt(&format!("format-number(123, '{pic}')")), "<doc/>"),
            ErrorCategory::InvalidInput,
            "format-number",
            &format!("picture {pic:?} should be rejected"),
        );
    }
    // Wrong argument counts are errors.
    assert_error(
        transform_str(fmt("format-number(123)"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'format-number': got 1",
        "",
    );
    assert_error(
        transform_str(fmt("format-number(1,'#','d',2)"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'format-number': got 4",
        "",
    );
    assert_error(
        transform_str(fmt("format-number(1,'#','d','extra')"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'format-number': got 4",
        "",
    );

    // Valid pictures still format.
    assert_eq!(
        xslt(&fmt("format-number(1234.5, '#,##0.00')"), "<doc/>"),
        "<out>1,234.50</out>"
    );
    assert_eq!(
        xslt(&fmt("format-number(0.25, '#00%')"), "<doc/>"),
        "<out>25%</out>"
    );
    // XSLT 1.0 §12.3 explicitly excludes the JDK currency-sign feature.
    assert_error(
        transform_str(fmt("format-number(95.4857, '\u{a4}###.####')"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "currency signs are not allowed in format-number pictures",
        "",
    );
}

#[test]
fn format_number_negative_zero_and_system_property_version() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // format-number of a value that rounds to zero must not carry a minus sign.
    let nz = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o><xsl:value-of select="format-number(round(-0.5), '#,##0.00')"/></o></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&nz, "<r/>"), "<o>0.00</o>");
    // §15: system-property('xsl:version') is the number 1, not the string "1.0".
    let sp = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o><xsl:value-of select="system-property('xsl:version')"/></o></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sp, "<r/>"), "<o>1</o>");
}

#[test]
fn format_number_values_that_round_to_zero_take_the_positive_form_for_every_picture() {
    for number in ["-0.001", "-0"] {
        for picture in ["0.00", "0.00;-0.00", "0.00;(0.00)"] {
            assert_literal_and_cached_number_picture("", number, picture, "0.00");
        }
    }
    assert_literal_and_cached_number_picture("", "-0.01", "0.00;(0.00)", "(0.01)");
}

#[test]
fn format_number_equal_separators_follow_libxslt_decimal_precedence() {
    let attributes = r#"decimal-separator="!" grouping-separator="!""#;
    for (number, picture, expected) in [
        ("931.4857", "###!###!###", "931!4857"),
        ("-931.4857", "###!###!###", "-931!4857"),
        ("0", "###!###!###", "0"),
        ("12345.6789019", "###!###!###", "12345!678902"),
        ("1.2", "0!0!0", "1!20"),
        ("0.12", "!##", "!12"),
    ] {
        assert_literal_and_cached_number_picture(attributes, number, picture, expected);
    }
}

#[test]
fn format_number_localized_zero_keeps_ascii_zero_literals_like_libxslt() {
    for (number, picture, expected) in [
        ("0", "0000", "0000a"),
        ("123", "0000", "0000bcd"),
        ("123456789", "0000000000", "0000000000bcdefghij"),
    ] {
        assert_literal_and_cached_number_picture(r#"zero-digit="a""#, number, picture, expected);
    }
}

#[test]
fn format_number_empty_negative_subpattern_omits_the_sign_like_libxslt() {
    for (number, expected) in [("123456", "123456"), ("-123456", "123456"), ("0", "0")] {
        assert_literal_and_cached_number_picture(r#"minus-sign="~""#, number, "#0;", expected);
    }
    assert_literal_and_cached_number_picture(
        r#"minus-sign="~" pattern-separator="|""#,
        "-12",
        "#0|",
        "12",
    );
}

#[track_caller]
fn assert_literal_and_cached_number_picture(
    attributes: &str,
    number: &str,
    picture: &str,
    expected: &str,
) {
    for argument in [format!("'{picture}'"), String::from("@picture")] {
        let sheet = format!(
            r#"{HEADER}<xsl:output method="text"/>
            <xsl:decimal-format {attributes}/>
            <xsl:template match="/"><xsl:for-each select="/r/n">
              <xsl:value-of select="format-number(number(@value), {argument})"/>
              <xsl:text>|</xsl:text>
            </xsl:for-each></xsl:template></xsl:stylesheet>"#
        );
        let source = format!(
            "<r>{}</r>",
            format!(r#"<n value="{number}" picture="{picture}"/>"#).repeat(3)
        );
        assert_eq!(
            transform_str(sheet, source).unwrap(),
            format!("{expected}|").repeat(3),
            "{attributes}, {number}, {argument}"
        );
    }
}

#[test]
fn format_number_finite_values_do_not_overflow_rounding_scale() {
    for precision in [309, 310] {
        let fraction = "0".repeat(precision);
        for value in ["0", "1"] {
            let sheet = format!(
                r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="format-number({value}, '0.{fraction}')"/></xsl:template></xsl:stylesheet>"#
            );
            assert_eq!(
                transform_str(&sheet, "<r/>").unwrap(),
                format!("{value}.{fraction}")
            );
        }
    }
    for value in [f64::MAX, 1e307, -1e307] {
        let sheet = format!(
            r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"><xsl:value-of select="format-number(number(/r), '0.00')"/></xsl:template></xsl:stylesheet>"#
        );
        assert_eq!(
            transform_str(&sheet, format!("<r>{value:.0}</r>")).unwrap(),
            format!("{value:.2}")
        );
    }
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:decimal-format NaN="not-a-number" infinity="unbounded"/><xsl:template match="/"><xsl:value-of select="format-number(1.235, '0.00')"/>|<xsl:value-of select="format-number(number('x'), '0.00')"/>|<xsl:value-of select="format-number(1 div 0, '0.00')"/>|<xsl:value-of select="format-number(-1 div 0, '0.00')"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        transform_str(&sheet, "<r/>").unwrap(),
        "1.24|not-a-number|unbounded|-unbounded"
    );
}

#[test]
fn cor72_format_number_checks_infinity_after_percent_and_permille_scaling() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/>
        <xsl:decimal-format name="custom" infinity="INF"/>
        <xsl:template match="/">
          <xsl:value-of select="format-number(number(/r/pos), '0%')"/>|
          <xsl:value-of select="format-number(number(/r/neg), '0&#x2030;')"/>|
          <xsl:value-of select="format-number(number(/r/pos), '0%', 'custom')"/>|
          <xsl:value-of select="format-number(number(/r/neg), '0&#x2030;', 'custom')"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let source = format!(
        "<r><pos>{:.0}</pos><neg>-{:.0}</neg></r>",
        1e308_f64, 1e308_f64
    );
    let out = transform_str(&sheet, &source).unwrap();
    let trimmed: String = out.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(trimmed, "Infinity|-Infinity|INF|-INF");
}

#[test]
fn cor128_format_number_preserves_2_pow_53_minus_1_both_signs() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/>
        <xsl:template match="/">
          <xsl:value-of select="format-number(9007199254740991, '0.0')"/>|
          <xsl:value-of select="format-number(-9007199254740991, '0.0')"/>|
          <xsl:value-of select="format-number(1.25, '0.0')"/>|
          <xsl:value-of select="format-number(-1.25, '0.0')"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let out = transform_str(&sheet, "<r/>").unwrap();
    let trimmed: String = out.chars().filter(|c| !c.is_whitespace()).collect();
    assert_eq!(trimmed, "9007199254740991.0|-9007199254740991.0|1.3|-1.3");
}

#[test]
fn identical_decimal_subpatterns_keep_the_configured_minus_sign() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:decimal-format minus-sign="_"/><xsl:template match="/"><xsl:value-of select="format-number(-26931.4, '###,###.###;###,###.###')"/>|<xsl:value-of select="format-number(-12, '0;0')"/>|<xsl:value-of select="format-number(-12, '0;(0)')"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(transform_str(&sheet, "<r/>").unwrap(), "_26,931.4|_12|(12)");
}

#[test]
fn format_number_special_values_and_pictures() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out>
        <a><xsl:value-of select="format-number(1 div 0, '0')"/></a>
        <b><xsl:value-of select="format-number(-1 div 0, '0')"/></b>
        <c><xsl:value-of select="format-number(5, 'xx')"/></c>
        <d><xsl:value-of select="format-number(1.5, '0.###')"/></d>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    assert!(out.contains("<a>Infinity</a>"), "{out}");
    assert!(out.contains("<b>-Infinity</b>"), "{out}");
    // A picture with no digit symbols still emits the rounded number.
    assert!(out.contains("<d>1.5</d>"), "{out}");
}

#[test]
fn decimal_format_and_format_number() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:decimal-format name="euro" decimal-separator="," grouping-separator="." minus-sign="~"/>
        <xsl:template match="/"><out><xsl:value-of select="format-number(1234.5, '#,##0.00')"/>|<xsl:value-of select="format-number(-12.3, '000,00', 'euro')"/>|<xsl:value-of select="format-number(0.256, '0%')"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>1,234.50|~012,30|26%</out>");
}

#[test]
fn decimal_format_and_format_number_edges() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:decimal-format name="d" NaN="nope" infinity="INF" per-mille="m" decimal-separator="," grouping-separator="."/>
        <xsl:template match="/"><out>
        <a><xsl:value-of select="format-number(0.5, '0m', 'd')"/></a>
        <b><xsl:value-of select="format-number(number('x'), '0', 'd')"/></b>
        <c><xsl:value-of select="format-number(-3, '0;(0)')"/></c>
        <e><xsl:value-of select="format-number(1234.5, '#.###,00', 'd')"/></e>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    assert!(out.contains("<a>500m</a>"), "{out}");
    assert!(out.contains("<b>nope</b>"), "{out}");
    assert!(out.contains("<c>(3)</c>"), "{out}");
}

#[test]
fn decimal_format_zero_digit_translation() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:decimal-format name="fw" zero-digit="\uFF10"/>
        <xsl:template match="/"><out><xsl:value-of select="format-number(5, '\uFF10', 'fw')"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    // zero-digit shifts the whole digit family; 5 renders as U+FF15.
    let out = xslt(&sheet.replace("\\uFF10", "\u{FF10}"), "<r/>");
    assert!(out.contains('\u{FF15}'), "{out}");
}

#[test]
fn value_of_writes_numbers_in_their_xpath_string_form() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
        <xsl:for-each select="/r/n"><xsl:value-of select="number(.)"/>|</xsl:for-each>
        <xsl:value-of select="1 div 0"/>|<xsl:value-of select="-1 div 0"/>|<xsl:value-of select="0 div 0"/>|<xsl:value-of select="-0"/>|<xsl:value-of select="0.1 + 0.2"/>|<xsl:value-of select="9007199254740992 * 1000"/>|<xsl:value-of select="count(/r/n)"/>
        </xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        transform_str(
            sheet,
            "<r><n>7</n><n>-2.5</n><n>1e3</n><n>9007199254740993</n><n>0.000001</n></r>"
        )
        .unwrap(),
        "7|-2.5|NaN|9007199254740992|0.000001|Infinity|-Infinity|NaN|0|0.30000000000000004|9007199254740992000|5"
    );
}
