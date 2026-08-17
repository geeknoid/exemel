//! Tests for `xsl:attribute-set` declarations and `use-attribute-sets` application.

#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::assert_error;
#[cfg(feature = "std")]
use core::fmt::Write as _;
use exemel::ErrorCategory;

use crate::support::{HEADER, P_NAMESPACE_HEADER, transform_str, xslt};
#[cfg(feature = "std")]
use crate::support::{checked_output, compile, xml_output_stylesheet};
use crate::xslt_collected::CollectTransform as _;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::TransformationOptions;
#[cfg(feature = "std")]
use std::thread;

#[test]
fn literal_use_attribute_sets_attribute_is_not_the_directive() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1: on a literal result element only xsl:use-attribute-sets is the attribute-set directive;
    // a non-namespaced use-attribute-sets is an ordinary literal attribute.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:attribute-set name="s"><xsl:attribute name="a">1</xsl:attribute></xsl:attribute-set><xsl:template match="/"><out xsl:use-attribute-sets="s" use-attribute-sets="literal"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out a="1" use-attribute-sets="literal"></out>"#
    );
    // Other XSLT-namespace attributes are ignored, even when their value names an attribute set.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:s="urn:s"><xsl:attribute-set name="s"><xsl:attribute name="a">1</xsl:attribute></xsl:attribute-set><xsl:template match="/"><out xsl:exclude-result-prefixes="s"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out></out>");
}

#[test]
fn circular_attribute_set_is_rejected() {
    // XSLT 1.0 §7.1.4: an attribute set that uses itself directly or indirectly is an error.
    // (Without the compile-time cycle check this recursed until the stack overflowed.)
    let direct = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:attribute-set name="a" use-attribute-sets="a"/>
        <xsl:template match="/"><out xsl:use-attribute-sets="a"/></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(direct, "<doc/>"),
        ErrorCategory::InvalidInput,
        "circular xsl:attribute-set reference (use-attribute-sets)",
        "",
    );

    let indirect = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:attribute-set name="a" use-attribute-sets="b"/>
        <xsl:attribute-set name="b" use-attribute-sets="a"/>
        <xsl:template match="/"><out xsl:use-attribute-sets="a"/></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(indirect, "<doc/>"),
        ErrorCategory::InvalidInput,
        "circular xsl:attribute-set reference (use-attribute-sets)",
        "",
    );

    // A non-cyclic chain still transforms.
    let acyclic = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:attribute-set name="a" use-attribute-sets="b"><xsl:attribute name="p">1</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="b"><xsl:attribute name="q">2</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out xsl:use-attribute-sets="a"/></xsl:template>
        </xsl:stylesheet>"#;
    assert!(transform_str(acyclic, "<doc/>").is_ok());
}

#[test]
fn xsl_copy_of_root_applies_attribute_sets() {
    // §7.5: use-attribute-sets on xsl:copy of the root node contributes its (merged, same-named)
    // attribute-set attributes to the enclosing element; an explicit xsl:attribute overrides.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:copy use-attribute-sets="s"><xsl:attribute name="a">override</xsl:attribute></xsl:copy></out></xsl:template>
        <xsl:attribute-set name="s"><xsl:attribute name="a">orig</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="s"><xsl:attribute name="b">two</xsl:attribute></xsl:attribute-set>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<doc/>"), r#"<out a="override" b="two"></out>"#);
}

#[test]
fn apply_to_dynamic_copied_and_literal_elements() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:attribute-set name="common"><xsl:attribute name="class">c</xsl:attribute><xsl:attribute name="data"><xsl:value-of select="/doc/@id"/></xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out xsl:use-attribute-sets="common"><xsl:element name="dyn" use-attribute-sets="common"/><xsl:apply-templates select="/doc/item"/></out></xsl:template>
        <xsl:template match="item"><xsl:copy use-attribute-sets="common"/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<doc id="7"><item/></doc>"#),
        r#"<out class="c" data="7"><dyn class="c" data="7"></dyn><item class="c" data="7"></item></out>"#
    );
}

#[test]
fn nested_sets_with_number_document_self_and_copied_nodes() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:attribute-set name="base"><xsl:attribute name="k">1</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="derived" use-attribute-sets="base"><xsl:attribute name="m">2</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out>
        <e xsl:use-attribute-sets="derived"/>
        <n><xsl:for-each select="/r/s/i"><xsl:number count="i" from="s"/><xsl:text>,</xsl:text></xsl:for-each></n>
        <d><xsl:value-of select="document('')/*/@version"/></d>
        <c><xsl:copy-of select="/r/comment()"/><xsl:copy-of select="/r/processing-instruction()"/></c>
        </out></xsl:template>
        </xsl:stylesheet>"#
    );
    let src = "<r><!--cm--><?pi dd?><s><i/><i/></s></r>";
    let out = xslt(&sheet, src);
    assert!(out.contains(r#"k="1" m="2""#), "{out}");
    assert!(out.contains("<n>1,2,</n>"), "{out}");
    assert!(out.contains("<!--cm-->"), "{out}");
    assert!(out.contains("<?pi dd?>"), "{out}");
}

#[cfg(feature = "std")]
#[test]
fn attribute_set_graph_uses_explicit_stack() {
    thread::Builder::new()
        .stack_size(512 * 1024)
        .spawn(|| {
            for cyclic in [false, true] {
                let mut body = String::new();
                for index in 0..1024 {
                    let next = if index == 1023 {
                        if cyclic {
                            "s0".to_string()
                        } else {
                            String::new()
                        }
                    } else {
                        format!("s{}", index + 1)
                    };
                    write!(body,
                        r#"<xsl:attribute-set name="s{index}" use-attribute-sets="{next}">{}</xsl:attribute-set>"#,
                        if index == 1023 { r#"<xsl:attribute name="a">v</xsl:attribute>"# } else { "" }
                    ).unwrap();
                }
                body.push_str(
                    r#"<xsl:template match="/"><out xsl:use-attribute-sets="s0"/></xsl:template>"#,
                );
                let result = compile(xml_output_stylesheet(&body));
                if cyclic {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("circular xsl:attribute-set")
                    );
                } else {
                    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
                    assert_eq!(checked_output(&result.unwrap(), &source), "<out a=\"v\"></out>");
                }
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn attribute_set_errors_propagate_from_computed_and_copied_elements() {
    let resolver = |uri: &str| (uri == "bad").then(|| "<broken".to_string());
    let options = TransformationOptions::new();
    for instruction in [
        r#"<xsl:element name="out" use-attribute-sets="s"/>"#,
        r#"<xsl:copy use-attribute-sets="s"/>"#,
    ] {
        let stylesheet = super::support::compile(format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:attribute-set name="s">
                    <xsl:attribute name="a"><xsl:value-of select="document(/r/@href)/value"/></xsl:attribute>
                </xsl:attribute-set>
                <xsl:template match="/">{instruction}</xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let error = stylesheet
            .collect_transform_with_documents(
                &Document::parse(StringEventReader::from_str("<r href='bad'/>")).unwrap(),
                &options,
                &resolver,
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("unexpected end of input"),
            "{instruction}: {error}"
        );
    }
}

#[test]
fn terminating_attribute_sets_abort_computed_and_copied_element_construction() {
    for instruction in [
        r#"<xsl:element name="out" use-attribute-sets="s"/>"#,
        r#"<xsl:copy use-attribute-sets="s"/>"#,
    ] {
        let stylesheet = super::support::compile(format!(
            r#"{P_NAMESPACE_HEADER}
              <xsl:attribute-set name="s"><xsl:attribute name="a">
                <xsl:message terminate="yes">attribute set stopped</xsl:message>
              </xsl:attribute></xsl:attribute-set>
              <xsl:template match="/"><xsl:for-each select="/r">
                {instruction}
              </xsl:for-each></xsl:template>
            </xsl:stylesheet>"#
        ))
        .unwrap();
        let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
        let error = stylesheet.collect_transform(&source).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("xsl:message terminated: attribute set stopped"),
            "{instruction}: {error}"
        );
    }
}

#[test]
fn copied_element_attribute_set_errors_are_reported() {
    let sheet = super::support::compile(format!(
        r#"{P_NAMESPACE_HEADER}
            <xsl:attribute-set name="s">
                <xsl:attribute name="a"><xsl:value-of select="document(@href)/value"/></xsl:attribute>
            </xsl:attribute-set>
            <xsl:template match="/"><xsl:apply-templates select="/r"/></xsl:template>
            <xsl:template match="r"><xsl:copy use-attribute-sets="s"/></xsl:template>
        </xsl:stylesheet>"#
    ))
    .unwrap();
    let resolver = |uri: &str| (uri == "bad").then(|| "<broken".to_string());
    let options = TransformationOptions::new();
    let error = sheet
        .collect_transform_with_documents(
            &Document::parse(StringEventReader::from_str("<r href='bad'/>")).unwrap(),
            &options,
            &resolver,
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("unexpected end of input"),
        "{error}"
    );
}
