//! Tests for match patterns and template conflict-resolution priorities.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use core::fmt::Write as _;
use exemel::ErrorCategory;

use crate::support::{
    HEADER, checked_output, compile, stylesheet_with_attributes, transform_str,
    xml_output_stylesheet, xslt,
};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::StylesheetOptions;
use exemel::xslt::TransformationOptions;

#[test]
fn predicate_failures_propagate_when_indexing_primary_and_secondary_documents() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/>
          <xsl:variable name="aux" select="document('other.xml')"/>
          <xsl:template match="/">
            <xsl:value-of select="$aux/r/@valid"/><xsl:apply-templates select="r"/>
          </xsl:template>
          <xsl:template match="r[@valid or missing()]">matched</xsl:template>
        </xsl:stylesheet>"#
    );
    for (source, secondary, valid) in [
        ("<r valid='yes'/>", "<r valid='yes'/>", true),
        ("<r/>", "<r valid='yes'/>", false),
        ("<r valid='yes'/>", "<r/>", false),
    ] {
        let result = super::support::transform_str_with_documents(
            &sheet,
            source,
            &StylesheetOptions::new(),
            &TransformationOptions::new(),
            &|uri| (uri == "other.xml").then(|| secondary.to_string()),
        );
        if valid {
            assert_eq!(result.unwrap().output(), "yesmatched");
        } else {
            let error = result.unwrap_err();
            assert!(error.to_string().contains("missing"), "{error}");
        }
    }
}

#[test]
fn template_match_pattern_with_predicate_internal_union() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §5.2: a `|` inside a predicate (or parentheses) is part of the predicate expression, not a
    // top-level pattern-alternative separator. The pattern must not be naively split on every `|`.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:apply-templates/></xsl:template><xsl:template match="book[(title | @style)] | book/note" priority="0.6"><hit><xsl:value-of select="name()"/></hit><xsl:apply-templates/></xsl:template><xsl:template match="text()"/></xsl:stylesheet>"#
    );
    // `book` has a title, so it matches the predicate branch; `note` matches the second alternative.
    let out = xslt(
        &sheet,
        "<r><book style='x'><title>t</title><note>n</note></book></r>",
    );
    assert_eq!(out, "<hit>book</hit><hit>note</hit>");
}

#[test]
fn absolute_and_descendant_patterns_with_priorities() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:apply-templates select="/doc"/></xsl:template>
        <xsl:template match="/doc"><root><xsl:apply-templates select=".//item"/></root></xsl:template>
        <xsl:template match="//item" priority="0.1"><low/></xsl:template>
        <xsl:template match="item" priority="2"><high><xsl:value-of select="."/></high></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc><box><item>v</item></box></doc>"),
        "<root><high>v</high></root>"
    );
}

#[test]
fn match_pattern_predicate_rejects_variable_references_in_xslt_1_0() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="screen" select="7"/>
        <xsl:template match="/doc"><out><xsl:apply-templates/></out></xsl:template>
        <xsl:template match="foo[. &gt; $screen]">P<xsl:value-of select="."/></xsl:template>
        <xsl:template match="foo">F<xsl:value-of select="."/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_error(
        super::support::compile(&sheet),
        ErrorCategory::InvalidInput,
        "xsl:template match must not contain a variable reference",
        "",
    );
    let future = sheet.replacen("version=\"1.0\"", "version=\"2.0\"", 1);
    assert_eq!(
        xslt(&future, "<doc><foo>3</foo><foo>9</foo></doc>"),
        "<out>F3P9</out>"
    );
    let quoted = sheet.replace("foo[. &gt; $screen]", "foo[. = '$screen']");
    assert_eq!(
        xslt(&quoted, "<doc><foo>3</foo><foo>$screen</foo></doc>"),
        "<out>F3P$screen</out>"
    );
}

#[test]
fn namespace_wildcard_has_lower_default_priority_than_qname() {
    // `p:a` has default priority 0 and `p:*` has -0.25 (XSLT 1.0 §5.5), so the specific
    // QName template must win even though the wildcard template is declared last.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
        <xsl:template match="/"><out><xsl:apply-templates select="/root/p:a"/></out></xsl:template>
        <xsl:template match="p:a"><qname/></xsl:template>
        <xsl:template match="p:*"><wildcard/></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, r#"<root xmlns:p="urn:p"><p:a/></root>"#),
        "<out xmlns:p=\"urn:p\"><qname></qname></out>"
    );
}

#[test]
fn key_function_is_allowed_in_a_match_pattern() {
    // §5.2: key() may head a match pattern; the pattern matches the nodes the key selects, and a
    // trailing step selects relative to them.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:key name="k" match="item" use="@type"/>
        <xsl:template match="/"><out><xsl:apply-templates select="//item|//sub"/></out></xsl:template>
        <xsl:template match="key('k','a')">A<xsl:value-of select="@id"/>;</xsl:template>
        <xsl:template match="key('k','a')/sub">S<xsl:value-of select="@id"/>;</xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(
            sheet,
            r#"<doc><item type="a" id="1"><sub id="9"/></item><item type="b" id="2"/><item type="a" id="3"/></doc>"#
        ),
        "<out>A1;S9;A3;</out>"
    );
}

#[test]
fn id_function_match_pattern_selects_id_element() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:apply-templates select="/r/item"/></out></xsl:template>
        <xsl:template match="item">generic;</xsl:template>
        <xsl:template match="id('hit')">hit;</xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<r><item xml:id="hit"/><item/></r>"#),
        "<out>hit;generic;</out>"
    );
}

#[test]
fn union_alternatives_get_separate_default_priorities() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:apply-templates select="/doc/item"/></out></xsl:template>
        <xsl:template match="item|other[@x]">union</xsl:template>
        <xsl:template match="item">plain</xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc><item/></doc>"), "<out>plain</out>");
}

#[test]
fn bucket_compounds_keep_general_dispatch_across_threshold() {
    let source = Document::parse(StringEventReader::from_str(
        "<root><item bucket='a'/><item flag='yes'/><item bucket='z'/></root>",
    ))
    .unwrap();
    for count in [7, 8, 9] {
        for compound in [
            "item[@bucket='a' or @flag='yes']",
            "item[@bucket=&quot;a&quot; or @flag=&quot;yes&quot;]",
        ] {
            let mut body = String::from(
                r#"<xsl:template match="/"><out><xsl:apply-templates select="root/item"/></out></xsl:template>"#,
            );
            for i in 0..count {
                write!(
                    body,
                    r#"<xsl:template match="item[@bucket='{i}']"><low/></xsl:template>"#
                )
                .unwrap();
            }
            write!(
                body,
                r#"<xsl:template match="{compound}" priority="5"><hit/></xsl:template>"#
            )
            .unwrap();
            let sheet = compile(xml_output_stylesheet(&body)).unwrap();
            assert_eq!(
                checked_output(&sheet, &source),
                "<out><hit></hit><hit></hit></out>"
            );
        }
    }
}

#[test]
fn positive_and_negative_zero_priorities_tie_by_document_order() {
    let stylesheet = stylesheet_with_attributes(
        "",
        r#"<xsl:template match="/"><xsl:apply-templates select="item"/></xsl:template>
           <xsl:template match="item" priority="0.0">earlier</xsl:template>
           <xsl:template match="item" priority="-0.0">later</xsl:template>"#,
    );
    assert!(
        transform_str(stylesheet, "<item/>")
            .unwrap()
            .contains("later"),
        "signed zero priorities must compare equally"
    );
}
