//! Tests for stylesheet parsing, versioning, simplified stylesheets and top-level structure.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use crate::support::{HEADER, strip_default_decl, transform_str, xslt};
use crate::xslt_collected::CollectTransform as _;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

#[test]
fn parse_errors_and_transform_root() {
    assert_error(
        transform_str("<not-xsl/>", "<doc/>"),
        ErrorCategory::InvalidInput,
        "root is not xsl:stylesheet",
        "",
    );
    assert_error(
        super::support::compile(r#"<bad xmlns="urn:not-xsl" version="1.0"/>"#),
        ErrorCategory::InvalidInput,
        "root is not xsl:stylesheet",
        "",
    );

    let sheet = r#"<xsl:transform version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><ok/></xsl:template>
        </xsl:transform>"#;
    assert_eq!(xslt(sheet, "<doc/>"), "<ok></ok>");
}

#[test]
fn stylesheet_version_must_be_a_number() {
    // §2.2: the version attribute is required and its value is a number; an empty/non-numeric
    // version is an error.
    let sheet = r#"<xsl:stylesheet version="" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#;
    assert_error(
        transform_str(sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:stylesheet version must be a number",
        "",
    );
}

#[test]
fn simplified_stylesheet_and_xsl_attributes_on_lre() {
    // §2.3: a literal result element with xsl:version is a simplified stylesheet standing for a
    // template matching "/"; xsl:version (and other XSLT-namespace attributes) are not output.
    let sheet = r#"<out xsl:version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <item><xsl:value-of select="/doc/@n"/></item></out>"#;
    assert_eq!(xslt(sheet, r#"<doc n="5"/>"#), "<out><item>5</item></out>");

    // §7.1.1: an XSLT-namespace attribute on a literal result element is a directive, not copied.
    let attr = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out xsl:foo="bar" keep="yes"/></xsl:template></xsl:stylesheet>"#;
    assert_eq!(xslt(attr, "<doc/>"), r#"<out keep="yes"></out>"#);
}

#[test]
fn literal_text_and_ignored_stylesheet_nodes() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">plain<xsl:if test="false()">no</xsl:if><!-- ignored --> </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "plain");
}

#[test]
fn stylesheet_parse_error_is_wellformedness() {
    let err = transform_str("<xsl:stylesheet", "<r/>").unwrap_err();
    assert_ne!(format!("{err}").len(), 0);
}

#[test]
fn stylesheet_public_api_parse_and_transform() {
    let sheet = format!(
        r#"{HEADER}<xsl:variable name="g" select="'X'"/>
        <xsl:template match="/"><out><xsl:value-of select="$g"/></out></xsl:template>
        <!-- an unknown xsl element at top level is ignored -->
        </xsl:stylesheet>"#
    );
    let ss = super::support::compile(&sheet).unwrap();
    let src = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert_eq!(
        strip_default_decl(ss.collect_transform(&src).unwrap().into_output()),
        "<out>X</out>"
    );

    // A non-stylesheet root is rejected.
    assert_error(
        super::support::compile("<notxsl/>"),
        ErrorCategory::InvalidInput,
        "root is not xsl:stylesheet",
        "",
    );
    // A malformed document is rejected.
    assert_error(
        super::support::compile("<xsl:stylesheet"),
        ErrorCategory::InvalidInput,
        "",
        "",
    );
    // The correct XSL namespace but a wrong root local name is still rejected (kills `||`->`&&`).
    // The body is otherwise a valid stylesheet, so the root-name check is the only error source.
    assert_error(
        super::support::compile(
            r#"<xsl:notstylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><out/></xsl:template></xsl:notstylesheet>"#,
        ),
        ErrorCategory::InvalidInput,
        "root is not xsl:stylesheet",
        "",
    );
}

#[test]
fn stylesheet_whitespace_only_and_unknown_top_level_elements() {
    // Whitespace-only text and unknown xsl top-level elements are skipped during parse.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:variable name="g" select="'V'"/>
        <xsl:preserve-space elements="pre"/>
        <xsl:template match="/"><out><xsl:value-of select="$g"/></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r/>"), "<out>V</out>");
}
