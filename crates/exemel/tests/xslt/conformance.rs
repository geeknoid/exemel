#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::too_many_lines,
    reason = "conformance test harness"
)]
//! XSLT 1.0 conformance corpus.
//!
//! A curated set of stylesheet/source/expected-output cases exercising the XSLT 1.0
//! instruction set and template model (<https://www.w3.org/TR/1999/REC-xslt-19991116>).
//! Each expected result follows the normative XSLT 1.0 semantics. Cases the processor does
//! not yet satisfy are pinned in `tests/xslt/data/conformance_expected_failures.txt`. The test fails
//! on a regression and when a listed case passes, because a stale entry must be pruned. To
//! re-bless the list, run:
//!
//! ```text
//! EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features --test xslt conformance::
//! ```

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::support::transform_str;

use crate::support;
use support::strip_default_decl;

/// Wrap a template body in a version-1.0 stylesheet element.
fn sheet(body: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">{body}</xsl:stylesheet>"#
    )
}

/// A common source document: three numbered items.
const SRC: &str = r#"<doc><item n="1">a</item><item n="2">b</item><item n="3">c</item></doc>"#;

/// (name, stylesheet body, source, expected output).
fn cases() -> Vec<(&'static str, String, &'static str, &'static str)> {
    vec![
        (
            "value-of",
            sheet(
                r#"<xsl:template match="/"><out><xsl:value-of select="/doc/item[1]"/></out></xsl:template>"#,
            ),
            SRC,
            "<out>a</out>",
        ),
        (
            "for-each",
            sheet(
                r#"<xsl:template match="/"><out><xsl:for-each select="/doc/item"><xsl:value-of select="@n"/></xsl:for-each></out></xsl:template>"#,
            ),
            SRC,
            "<out>123</out>",
        ),
        (
            "position",
            sheet(
                r#"<xsl:template match="/"><out><xsl:for-each select="/doc/item"><xsl:value-of select="position()"/>-</xsl:for-each></out></xsl:template>"#,
            ),
            SRC,
            "<out>1-2-3-</out>",
        ),
        (
            "if",
            sheet(
                r#"<xsl:template match="/"><out><xsl:if test="count(/doc/item)=3">yes</xsl:if></out></xsl:template>"#,
            ),
            SRC,
            "<out>yes</out>",
        ),
        (
            "choose",
            sheet(
                r#"<xsl:template match="/"><out><xsl:choose><xsl:when test="1=2">a</xsl:when><xsl:otherwise>b</xsl:otherwise></xsl:choose></out></xsl:template>"#,
            ),
            SRC,
            "<out>b</out>",
        ),
        (
            "apply-templates",
            sheet(
                r#"<xsl:template match="/"><out><xsl:apply-templates select="/doc/item"/></out></xsl:template><xsl:template match="item">[<xsl:value-of select="."/>]</xsl:template>"#,
            ),
            SRC,
            "<out>[a][b][c]</out>",
        ),
        (
            "modes",
            sheet(
                r#"<xsl:template match="/"><out><xsl:apply-templates select="/doc/item" mode="m"/></out></xsl:template><xsl:template match="item" mode="m"><xsl:value-of select="@n"/></xsl:template>"#,
            ),
            SRC,
            "<out>123</out>",
        ),
        (
            "priority",
            sheet(
                r#"<xsl:template match="/"><out><xsl:apply-templates select="/doc/item"/></out></xsl:template><xsl:template match="item">A</xsl:template><xsl:template match="item[@n='2']">B</xsl:template>"#,
            ),
            SRC,
            "<out>ABA</out>",
        ),
        (
            "call-template-param",
            sheet(
                r#"<xsl:template match="/"><out><xsl:call-template name="g"><xsl:with-param name="x" select="5"/></xsl:call-template></out></xsl:template><xsl:template name="g"><xsl:param name="x"/><xsl:value-of select="$x*2"/></xsl:template>"#,
            ),
            SRC,
            "<out>10</out>",
        ),
        (
            "global-variable",
            sheet(
                r#"<xsl:variable name="v" select="'hi'"/><xsl:template match="/"><out><xsl:value-of select="$v"/></out></xsl:template>"#,
            ),
            SRC,
            "<out>hi</out>",
        ),
        (
            "avt",
            sheet(
                r#"<xsl:template match="/"><item id="{/doc/item[2]/@n}">x</item></xsl:template>"#,
            ),
            SRC,
            r#"<item id="2">x</item>"#,
        ),
        (
            "attribute",
            sheet(
                r#"<xsl:template match="/"><out><xsl:attribute name="k"><xsl:value-of select="'v'"/></xsl:attribute>body</out></xsl:template>"#,
            ),
            SRC,
            r#"<out k="v">body</out>"#,
        ),
        (
            "element",
            sheet(
                r#"<xsl:template match="/"><xsl:element name="e"><xsl:value-of select="'z'"/></xsl:element></xsl:template>"#,
            ),
            SRC,
            "<e>z</e>",
        ),
        (
            "copy-of",
            sheet(
                r#"<xsl:template match="/"><out><xsl:copy-of select="/doc/item[1]"/></out></xsl:template>"#,
            ),
            SRC,
            r#"<out><item n="1">a</item></out>"#,
        ),
        (
            "copy",
            sheet(
                r#"<xsl:template match="/"><out><xsl:apply-templates select="/doc/item"/></out></xsl:template><xsl:template match="item"><xsl:copy><xsl:value-of select="@n"/></xsl:copy></xsl:template>"#,
            ),
            SRC,
            "<out><item>1</item><item>2</item><item>3</item></out>",
        ),
        (
            "sort",
            sheet(
                r#"<xsl:template match="/"><out><xsl:for-each select="/doc/item"><xsl:sort select="@n" data-type="number" order="descending"/><xsl:value-of select="@n"/></xsl:for-each></out></xsl:template>"#,
            ),
            SRC,
            "<out>321</out>",
        ),
        (
            "key",
            sheet(
                r#"<xsl:key name="byn" match="item" use="@n"/><xsl:template match="/"><out><xsl:value-of select="key('byn','2')"/></out></xsl:template>"#,
            ),
            SRC,
            "<out>b</out>",
        ),
        (
            "format-number",
            sheet(
                r#"<xsl:template match="/"><out><xsl:value-of select="format-number(1234.5, '#,##0.00')"/></out></xsl:template>"#,
            ),
            SRC,
            "<out>1,234.50</out>",
        ),
        (
            "number",
            sheet(
                r#"<xsl:template match="/"><out><xsl:for-each select="/doc/item"><xsl:number value="position()"/></xsl:for-each></out></xsl:template>"#,
            ),
            SRC,
            "<out>123</out>",
        ),
        (
            "text-output",
            sheet(
                r#"<xsl:output method="text"/><xsl:template match="/"><xsl:for-each select="/doc/item"><xsl:value-of select="."/></xsl:for-each></xsl:template>"#,
            ),
            SRC,
            "abc",
        ),
        (
            "concat",
            sheet(
                r#"<xsl:template match="/"><out><xsl:value-of select="concat(/doc/item[1], /doc/item[3])"/></out></xsl:template>"#,
            ),
            SRC,
            "<out>ac</out>",
        ),
        (
            "text-element",
            sheet(r#"<xsl:template match="/"><out><xsl:text>x y</xsl:text></out></xsl:template>"#),
            SRC,
            "<out>x y</out>",
        ),
    ]
}

fn expected_failures_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/xslt/data/conformance_expected_failures.txt")
}

fn load_expected_failures() -> BTreeSet<String> {
    fs::read_to_string(expected_failures_path())
        .map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with('#'))
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn xslt10_conformance() {
    let cases = cases();

    let mut mismatches: BTreeSet<String> = BTreeSet::new();
    for (name, sheet_xml, source, expected) in &cases {
        let actual = transform_str(sheet_xml, source).map(strip_default_decl);
        if actual.as_deref() != Ok(*expected) {
            mismatches.insert((*name).to_owned());
        }
    }

    if env::var_os("EXEMEL_CONFORMANCE_BLESS").is_some() {
        let mut out = String::from(
            "# XSLT 1.0 cases the processor does not yet satisfy. Generated by\n\
             # `EXEMEL_CONFORMANCE_BLESS=1 cargo test -p exemel --all-features --test xslt conformance::`.\n",
        );
        for id in &mismatches {
            out.push_str(id);
            out.push('\n');
        }
        fs::write(expected_failures_path(), out).unwrap();
        println!(
            "blessed {} xslt expected failures ({} cases)",
            mismatches.len(),
            cases.len()
        );
        return;
    }

    let allowed = load_expected_failures();
    let unexpected_failures: Vec<&String> = mismatches.difference(&allowed).collect();
    let unexpected_passes: Vec<&String> = allowed.difference(&mismatches).collect();

    println!(
        "XSLT 1.0 conformance: {}/{} cases pass ({} known gaps)",
        cases.len() - mismatches.len(),
        cases.len(),
        allowed.len(),
    );
    assert!(
        unexpected_failures.is_empty(),
        "XSLT conformance regressions (not in expected-failures list): {unexpected_failures:?}"
    );
    // Exact expected-failure lists cannot mask a later regression.
    assert!(
        unexpected_passes.is_empty(),
        "expected-failures list is stale: {} case(s) now pass and must be pruned (re-bless): {unexpected_passes:?}",
        unexpected_passes.len()
    );
}
