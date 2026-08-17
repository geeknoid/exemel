//! Tests for extension elements, `extension-element-prefixes` and `xsl:fallback`.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use crate::support::{transform_str, xslt};
use exemel::ErrorCategory;

#[test]
fn unimplemented_extension_element_performs_fallback() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §14.1/§15: an element whose namespace is designated by extension-element-prefixes is an
    // extension element; exemel implements no extension elements, so it must perform fallback —
    // instantiate the xsl:fallback children.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:foo="urn:ext" extension-element-prefixes="foo"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><foo:thing><xsl:fallback>fell-back</xsl:fallback></foo:thing></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), "<out>fell-back</out>");
}

#[test]
fn excluded_prefix_on_extension_element_does_not_affect_fallback() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:e="urn:ext" extension-element-prefixes="e"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><e:op xmlns:n="urn:n" xsl:exclude-result-prefixes="n"><xsl:fallback><out/></xsl:fallback></e:op></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), r#"<out xmlns:n="urn:n"></out>"#);
}

#[test]
fn empty_default_namespace_cannot_designate_an_extension_element() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r##"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns="urn:default"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><x xmlns="" xsl:extension-element-prefixes="#default"><xsl:fallback><xsl:text>fallback</xsl:text></xsl:fallback></x></xsl:template></xsl:stylesheet>"##
    );
    assert_error(
        transform_str(&sheet, "<r/>"),
        ErrorCategory::InvalidInput,
        "undeclared namespace prefix '#default' in extension-element-prefixes",
        "",
    );
    let bound = sheet.replace(
        r#"xmlns="" xsl:extension"#,
        r#"xmlns="urn:extension" xsl:extension"#,
    );
    assert_eq!(xslt(&bound, "<r/>"), "fallback");
}

#[test]
fn invalid_extension_prefix_list_is_ignored_in_forward_compatible_scope() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r##"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:e="urn:ext"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><e:outer xmlns="" xsl:version="2.0" xsl:extension-element-prefixes="#default missing"><x/></e:outer></xsl:template></xsl:stylesheet>"##
    );
    assert!(xslt(&sheet, "<r/>").contains("<x></x>"));
}

#[test]
fn extension_element_without_fallback_is_an_error() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §15: an unimplemented extension element with no xsl:fallback child must signal an error.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:foo="urn:ext" extension-element-prefixes="foo"><xsl:template match="/"><foo:thing/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<r/>"),
        ErrorCategory::InvalidInput,
        "no template rule and no xsl:fallback for element 'foo:thing'",
        "",
    );
}

#[test]
fn extension_prefix_list_checks_each_token_until_a_match() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:a="urn:a" xmlns:e="urn:e" extension-element-prefixes="a e">
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><e:op><xsl:fallback>ok</xsl:fallback></e:op></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(transform_str(&sheet, "<doc/>").unwrap(), "<out>ok</out>");
}

#[test]
fn default_namespace_xsl_unknown_instruction_reports_unprefixed_name() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<stylesheet version="1.0" xmlns="{xsl}"><output omit-xml-declaration="yes"/><template match="/"><never-heard/></template></stylesheet>"#
    );
    let err = transform_str(&sheet, "<doc/>").unwrap_err().to_string();
    assert!(err.contains("never-heard"), "{err}");
}

#[test]
fn literal_result_extension_directive_performs_fallback() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/"><host xmlns:e="urn:e" xsl:extension-element-prefixes="e"><e:op><xsl:fallback>ok</xsl:fallback></e:op></host></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(transform_str(&sheet, "<doc/>").unwrap(), "<host>ok</host>");
}

#[test]
fn unknown_xsl_instruction_requires_fallback() {
    // §15: instantiating an unrecognized (or misplaced) XSLT-namespace element with no
    // xsl:fallback child must signal an error...
    let no_fb = r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><xsl:never-heard-of-it/></xsl:template></xsl:stylesheet>"#;
    assert_error(
        transform_str(no_fb, "<doc/>"),
        ErrorCategory::InvalidInput,
        "no template rule and no xsl:fallback for element",
        "",
    );

    // ...but an xsl:fallback child is instantiated in its place, so the sheet succeeds.
    let with_fb = r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><xsl:never-heard-of-it><xsl:fallback>ok</xsl:fallback></xsl:never-heard-of-it></xsl:template></xsl:stylesheet>"#;
    assert_eq!(xslt(with_fb, "<doc/>"), "ok");

    // A valid XSLT element used where it is not allowed (xsl:import inside a template) is likewise
    // an instruction with no fallback -> error.
    let misplaced = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><xsl:import href="x.xsl"/></xsl:template></xsl:stylesheet>"#;
    assert_error(
        transform_str(misplaced, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:import is not allowed here",
        "",
    );
}

#[test]
fn prefixed_extension_without_fallback_reports_an_error() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:e="urn:ext"
        extension-element-prefixes="e">
        <xsl:template match="/"><e:missing/></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "no template rule and no xsl:fallback for element 'e:missing'",
        "",
    );
}

#[test]
fn extension_prefix_detection_ignores_other_xsl_attributes() {
    let out = transform_str(
        r#"<xsl:stylesheet version="1.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:e="urn:e">
                <xsl:template match="/" name="e"><e:child>literal</e:child></xsl:template>
            </xsl:stylesheet>"#,
        "<r/>",
    )
    .unwrap();
    assert!(out.contains("<e:child"), "{out}");
    assert!(out.contains("literal"), "{out}");
}
