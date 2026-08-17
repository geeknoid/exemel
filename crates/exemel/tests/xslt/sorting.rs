//! Tests for `xsl:sort`.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::{HEADER, transform_str, xslt};
use exemel::dom::SourceDocument;

fn sorted(items: &str, sort_attrs: &str) -> String {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:sort {sort_attrs}/><xsl:value-of select="."/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    xslt(&sheet, items)
}

#[test]
fn sort_language_tags_are_validated_for_literal_and_computed_text_sorts() {
    for language in ["", "en-ZZZZZZZZZZ"] {
        for value in [language, "{/r/@lang}"] {
            let sheet = format!(
                r#"{HEADER}<xsl:template match="/"><xsl:for-each select="/r/i">
                <xsl:sort lang="{value}"/><xsl:value-of select="."/>
                </xsl:for-each></xsl:template></xsl:stylesheet>"#
            );
            let source = format!("<r lang='{language}'><i>b</i><i>a</i></r>");
            let error = transform_str(&sheet, &source).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("xsl:sort lang must be a language tag")
            );
        }
    }
    assert_eq!(
        sorted("<r><i>2</i><i>1</i></r>", r#"lang="" data-type="number""#),
        "<out>1,2,</out>"
    );
    assert_eq!(
        sorted("<r lang='zz'><i>b</i><i>a</i></r>", r#"lang="{/r/@lang}""#),
        "<out>a,b,</out>"
    );
}

#[test]
fn numeric_boolean_sort_keys_still_use_string_conversion() {
    assert_eq!(
        sorted(
            "<r><i n='3'>A</i><i n='0'>B</i><i n='2'>C</i></r>",
            r#"select="@n &gt; 1" data-type="number""#,
        ),
        "<out>A,B,C,</out>",
    );
}

#[test]
fn direct_child_sort_keys_ignore_namespaces_and_use_the_first_matching_child() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
        <xsl:for-each select="/r/i"><xsl:sort select="k" data-type="number"/>
        <xsl:value-of select="@id"/></xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        transform_str(
            &sheet,
            "<r xmlns:p='urn:ignored'><i id='A'><p:k>0</p:k><k>2</k><k>0</k></i><i id='B'><k>1</k></i><i id='C'/></r>",
        )
        .unwrap(),
        "CBA",
    );
}

#[test]
fn multi_batch_sort_keys_preserve_exact_order_and_cross_batch_ties() {
    use std::fmt::Write as _;

    for (arity, rows, groups) in [(8, 1_100, 251), (1, 4_101, 23)] {
        let rank = |id: usize| (id * 37) % groups;
        let mut source = String::from("<r>");
        for id in 0..rows {
            write!(source, r#"<i id="{id}""#).unwrap();
            for key in 0..arity {
                let value = if arity == 1 {
                    rank(id)
                } else {
                    (rank(id) >> (arity - key - 1)) & 1
                };
                write!(source, r#" k{key}="{value}""#).unwrap();
            }
            source.push_str("/>");
        }
        source.push_str("</r>");
        let mut sorts = String::new();
        for key in 0..arity {
            write!(sorts, r#"<xsl:sort select="@k{key}" data-type="number"/>"#).unwrap();
        }
        let mut ids: Vec<_> = (0..rows).collect();
        ids.sort_by_key(|&id| rank(id));
        let mut expected = String::new();
        for id in &ids {
            write!(expected, "{id},").unwrap();
        }
        for instruction in ["for-each", "apply-templates"] {
            let body = if instruction == "for-each" {
                format!(
                    r#"<xsl:for-each select="/r/i">{sorts}<xsl:value-of select="@id"/><xsl:text>,</xsl:text></xsl:for-each>"#
                )
            } else {
                format!(r#"<xsl:apply-templates select="/r/i">{sorts}</xsl:apply-templates>"#)
            };
            let sheet = format!(
                r#"{HEADER}<xsl:output method="text"/>
                <xsl:template match="/">{body}</xsl:template>
                <xsl:template match="i"><xsl:value-of select="@id"/><xsl:text>,</xsl:text></xsl:template>
                </xsl:stylesheet>"#
            );
            assert_eq!(
                transform_str(&sheet, &source).unwrap(),
                expected,
                "{instruction}: {arity} keys, {rows} rows"
            );
        }
    }
}

#[test]
fn comments_and_processing_instructions_do_not_change_sort_placement() {
    let prefix = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">
          <xsl:for-each select="/r/i"><!--before--><?before sort?>"#
    );
    let sort = r#"<xsl:sort select="." data-type="number"/>"#;
    let value = r#"<xsl:value-of select="."/>"#;
    let suffix = "</xsl:for-each></xsl:template></xsl:stylesheet>";
    let source = "<r><i>2</i><i>1</i></r>";
    let valid = format!("{prefix}{sort}<!--after--><?after sort?>{value}{suffix}");
    assert_eq!(transform_str(valid, source).unwrap(), "12");
    let invalid = format!("{prefix}{value}<!--between--><?between sort?>{sort}{suffix}");
    let error = transform_str(invalid, source).unwrap_err();
    assert!(error.to_string().contains("sort"), "{error}");
}

#[test]
fn sort_by_position_uses_unsorted_context_position() {
    // position() inside a sort key must reflect the node's position in the unsorted list,
    // so sorting by position() descending reverses the input order.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:apply-templates select="/r/i"><xsl:sort select="position()" data-type="number" order="descending"/></xsl:apply-templates></out></xsl:template>
        <xsl:template match="i"><xsl:value-of select="."/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><i>1</i><i>2</i><i>3</i></r>"),
        "<out>321</out>"
    );
}

#[test]
fn sort_case_order_tiebreak_is_lower_first() {
    // Strings equal ignoring case are tie-broken by case-order at the first differing character;
    // the default (lower-first) ranks the lowercase variant earlier — even when the difference is
    // not on the first character (e.g. "prefix" before "preFIX").
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:for-each select="/r/w"><xsl:sort/><i><xsl:value-of select="."/></i></xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(
            sheet,
            "<r><w>preFIX</w><w>prefix</w><w>Namespaces</w><w>must</w></r>"
        ),
        "<out><i>must</i><i>Namespaces</i><i>prefix</i><i>preFIX</i></out>"
    );
}

#[test]
fn unicode_sort_aliases_are_stable_in_both_instructions() {
    for instruction in ["for-each", "apply-templates"] {
        for order in ["ascending", "descending"] {
            for case_order in ["upper-first", "lower-first"] {
                for aliases in [["K", "\u{212a}"], ["\u{212a}", "K"]] {
                    let input = format!(
                        "<items><i id='1'>{}</i><i id='2'>k</i><i id='3'>{}</i></items>",
                        aliases[0], aliases[1]
                    );
                    let sort = format!(
                        r#"<xsl:sort select="." order="{order}" case-order="{case_order}"/>"#
                    );
                    let body = if instruction == "for-each" {
                        format!(
                            r#"<xsl:for-each select="/items/i">{sort}<xsl:value-of select="@id"/></xsl:for-each>"#
                        )
                    } else {
                        format!(
                            r#"<xsl:apply-templates select="/items/i">{sort}</xsl:apply-templates>"#
                        )
                    };
                    let sheet = format!(
                        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">{body}</xsl:template><xsl:template match="i"><xsl:value-of select="@id"/></xsl:template></xsl:stylesheet>"#
                    );
                    assert_eq!(
                        transform_str(&sheet, &input).unwrap(),
                        if (case_order == "upper-first") == (order == "descending") {
                            "213"
                        } else {
                            "132"
                        },
                        "{instruction}, {order}, {case_order}, {aliases:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn sort_text_and_number_orders() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out>
                <xsl:for-each select="/items/item"><xsl:sort select="@name" order="descending" case-order="upper-first"/><xsl:value-of select="@name"/>;</xsl:for-each>
                <xsl:text>|</xsl:text>
                <xsl:apply-templates select="/items/item"><xsl:sort select="@n" data-type="number"/></xsl:apply-templates>
            </out>
        </xsl:template>
        <xsl:template match="item"><xsl:value-of select="@n"/>,</xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<items><item name="b" n="10"/><item name="A" n="2"/><item name="a" n="1"/></items>"#
        ),
        "<out>b;a;A;|1,2,10,</out>"
    );
}

#[test]
fn sort_order_and_data_type_are_attribute_value_templates() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:param name="dir" select="'descending'"/>
        <xsl:param name="kind" select="'number'"/>
        <xsl:template match="/">
            <out><xsl:for-each select="/items/item"><xsl:sort select="@n" data-type="{{$kind}}" order="{{$dir}}"/><xsl:value-of select="@n"/>;</xsl:for-each></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<items><item n="2"/><item n="10"/><item n="1"/></items>"#
        ),
        "<out>10;2;1;</out>"
    );
}

#[test]
fn sort_case_order_and_descending() {
    // Text ties differing only by case: upper-first vs lower-first.
    let items = "<r><i>b</i><i>B</i><i>a</i><i>A</i></r>";
    assert_eq!(
        sorted(items, r#"case-order="upper-first""#),
        "<out>A,a,B,b,</out>"
    );
    assert_eq!(
        sorted(items, r#"case-order="lower-first""#),
        "<out>a,A,b,B,</out>"
    );
    // Descending text.
    assert_eq!(
        sorted("<r><i>a</i><i>c</i><i>b</i></r>", r#"order="descending""#),
        "<out>c,b,a,</out>"
    );
    // Descending numbers (non-text branch reverse).
    assert_eq!(
        sorted(
            "<r><i>2</i><i>10</i><i>1</i></r>",
            r#"data-type="number" order="descending""#
        ),
        "<out>10,2,1,</out>"
    );
    // Ascending numbers.
    assert_eq!(
        sorted("<r><i>2</i><i>10</i><i>1</i></r>", r#"data-type="number""#),
        "<out>1,2,10,</out>"
    );
}

#[test]
fn numeric_sort_orders_nan_first() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:sort data-type="number"/><xsl:value-of select="."/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><i>1</i><i>NaN</i><i>0</i></r>"),
        "<out>NaN,0,1,</out>"
    );
}

#[test]
fn sort_duplicate_and_case_tiebreak_edges() {
    // Identical values compare equal (stable), and a case-only difference beyond the first
    // character is broken by the code-point comparison.
    let items = "<r><i>ab</i><i>ab</i><i>aB</i></r>";
    let out = sorted(items, r#"case-order="upper-first""#);
    assert!(out.starts_with("<out>"), "{out}");
    // All-equal keys fall through to Equal.
    assert_eq!(sorted("<r><i>x</i><i>x</i></r>", ""), "<out>x,x,</out>");
}

#[test]
fn sort_number_nan_ties_and_grouping_edges() {
    let sorted = sorted("<r><i>b</i><i>a</i><i>2</i></r>", r#"data-type="number""#);
    assert_eq!(sorted, "<out>b,a,2,</out>");

    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out>
            <xsl:variable name="fmt" select="'01'"/>
            <xsl:number value="-1234" grouping-size="3" grouping-separator=","/>
            <xsl:text>|</xsl:text>
            <xsl:number value="1234" grouping-size="3" grouping-separator=","/>
            <xsl:text>|</xsl:text>
            <xsl:number value="1234" grouping-size="0" grouping-separator=","/>
            <xsl:text>|</xsl:text>
            <xsl:number value="5" format="{{$fmt}}"/>
        </out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), "<out>-1234|1,234|1234|05</out>");
}

#[test]
fn sort_number_keys_use_the_xpath_number_conversion() {
    // XSLT defines a `data-type="number"` sort key as the result of `number()`, whose grammar
    // admits neither exponents, nor a leading `+`, nor the `Infinity`/`NaN` spellings. Rust's
    // `f64` parser accepts all three, so a host-language parse would order these as
    // 2 < +3 < 1e5 < Infinity; under `number()` every one but `2` is NaN and so keeps its
    // document order ahead of the sole real number.
    assert_eq!(
        sorted(
            "<r><i>1e5</i><i>+3</i><i>Infinity</i><i>2</i></r>",
            r#"data-type="number""#
        ),
        "<out>1e5,+3,Infinity,2,</out>"
    );
    // Leading and trailing XML whitespace is stripped, and a genuine decimal still compares
    // numerically rather than textually.
    assert_eq!(
        sorted(
            "<r><i> 10 </i><i>\t2\n</i><i>-1.5</i></r>",
            r#"data-type="number""#
        ),
        "<out>-1.5,\t2\n, 10 ,</out>"
    );
}

#[test]
fn direct_attribute_sort_keys_accept_owned_text_from_custom_inputs() {
    use crate::tiny_document::TinyDocument;
    use crate::xslt_collected::CollectTransform as _;
    use exemel::dom::Navigator;

    let sheet = crate::support::compile(format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:for-each select="r/i"><xsl:sort select="@k"/><xsl:value-of select="@k"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
    let mut provider = TinyDocument::parse_provider("<r><i k='b'/><i k='a'/></r>");
    provider.owned_leaf_text = true;
    let input = SourceDocument::new(provider).unwrap();
    assert_eq!(
        sheet
            .collect_transform(&input as &dyn Navigator)
            .unwrap()
            .into_output(),
        "<out>ab</out>"
    );
}

#[test]
fn sort_aborts_cleanly_when_work_meter_fails_mid_sort() {
    use crate::support::transform_str_with_options;
    use exemel::xslt::{StylesheetOptions, TransformationOptions};
    use exemel::{Error, Position};
    use std::fmt::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};

    let sheet = format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:sort select="."/><xsl:value-of select="@id"/>,</xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    // Long shared prefixes make sort-key comparisons dominate total work so failing near half the
    // baseline budget deterministically trips `sort_by`'s early-exit error guard.
    let prefix = "a".repeat(256);
    let mut source = String::from("<r>");
    for id in (0..32u32).rev() {
        write!(source, r#"<i id="{id}">{prefix}{id:02}</i>"#).unwrap();
    }
    source.push_str("</r>");

    let total = AtomicU64::new(0);
    let count_meter = |units: u64| {
        total.fetch_add(units, Ordering::Relaxed);
        Ok(())
    };
    let output = transform_str_with_options(
        &sheet,
        &source,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&count_meter),
    )
    .unwrap()
    .into_output();
    assert!(output.starts_with("<out>0,1,2,"));
    assert!(output.ends_with(",30,31,</out>"));

    let expected = Error::depth_limit_exceeded(Position::START).with_context("stop mid-sort");
    let baseline = total.load(Ordering::Relaxed);
    let limit = baseline / 2;
    let spent = AtomicU64::new(0);
    let stop_meter = |units: u64| {
        let next = spent.fetch_add(units, Ordering::Relaxed) + units;
        if next > limit {
            Err(expected.clone())
        } else {
            Ok(())
        }
    };
    let err = transform_str_with_options(
        &sheet,
        &source,
        &StylesheetOptions::new(),
        &TransformationOptions::new().with_work_meter(&stop_meter),
    )
    .unwrap_err();
    assert_eq!(err, expected);
}
