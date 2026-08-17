//! Tests for `xsl:copy` and `xsl:copy-of`.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::{
    HEADER, P_NAMESPACE_HEADER, checked_output, compile, transform_str, xml_output_stylesheet, xslt,
};
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::stream::adapters::StringEventReader;

#[test]
fn namespace_copy_preserves_an_existing_default_namespace_and_adds_named_bindings() {
    for body in [
        r#"<xsl:copy-of select="/*/namespace::*"/>"#,
        r#"<xsl:for-each select="/*/namespace::*"><xsl:copy/></xsl:for-each>"#,
    ] {
        let sheet = format!(
            r#"{HEADER}<xsl:output omit-xml-declaration="yes"/>
              <xsl:template match="/"><out xmlns="urn:source">{body}kept</out></xsl:template>
            </xsl:stylesheet>"#
        );
        assert_eq!(
            xslt(&sheet, r#"<doc xmlns="urn:source" xmlns:p="urn:p"/>"#),
            r#"<out xmlns="urn:source" xmlns:p="urn:p">kept</out>"#,
            "{body}"
        );
    }
}

#[test]
fn identity_like_copy() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:apply-templates/></xsl:template>
        <xsl:template match="*"><xsl:copy><xsl:apply-templates/></xsl:copy></xsl:template>
        </xsl:stylesheet>"#
    );
    // text nodes handled by built-in template.
    let out = xslt(&sheet, "<a><b>t</b></a>");
    assert_eq!(out, "<a><b>t</b></a>");
}

#[test]
fn copy_of_a_top_level_element_omits_the_engines_internal_marker_attributes() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // The flattening pass tags every top-level element with its own reserved-namespace
    // import-precedence/source-root attributes (see `PREC_ATTR`/`SOURCE_ROOT_ATTR`). Copying a
    // top-level element out of `document('')` must not leak those engine-private attributes into
    // the result.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="document('')/xsl:stylesheet/xsl:template[@name='t']"/></out></xsl:template><xsl:template name="t"><a/></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert_eq!(
        out,
        r#"<out><xsl:template xmlns:xsl="http://www.w3.org/1999/XSL/Transform" name="t"><a></a></xsl:template></out>"#
    );
    assert!(
        !out.contains("exemel-xslt-internal"),
        "engine-private marker attributes must not appear in copied output: {out}"
    );
}

#[test]
fn copy_of_omits_reserved_internal_attributes_from_source_nodes() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output omit-xml-declaration="yes"/>
      <xsl:template match="/"><out><xsl:copy-of select="/doc"/></out></xsl:template>
    </xsl:stylesheet>"#;
    let source = r#"<doc xmlns:z="urn:x-exemel:xslt-internal" z:source-root="hidden" keep="yes"/>"#;

    assert_eq!(xslt(sheet, source), r#"<out><doc keep="yes"></doc></out>"#);
}

#[test]
fn copy_of_element_into_attribute_or_pi_drops_non_text() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.6.1: copy-of of a node-set into xsl:attribute content ignores element nodes together with
    // their content; only text nodes contribute.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:attribute name="a"><xsl:copy-of select="/d/node()"/></xsl:attribute></out></xsl:template></xsl:stylesheet>"#
    );
    // /d/node() = text "T1", element <b>BBBB</b>, text "T2" -> attribute value "T1T2".
    assert_eq!(
        xslt(&sheet, "<d>T1<b>BBBB</b>T2</d>"),
        r#"<out a="T1T2"></out>"#
    );
}

#[test]
fn copy_of_text_attribute_and_escaping() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out quoted="&quot;{{/doc/@attr}}&quot;" braces="{{{{/doc/@attr}}}}" plain="static">
                <xsl:copy-of select="/doc/@attr"/>
                <xsl:copy-of select="/doc/text()"/>
                <xsl:copy-of select="/doc/comment()"/>
                <xsl:value-of select="/doc/more"/>
            </out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<doc attr="a&amp;&quot;&lt;">x&amp;&lt;&gt;<!--hidden--><more>&gt;</more></doc>"#
        ),
        r#"<out quoted="&quot;a&amp;&quot;&lt;&quot;" braces="{/doc/@attr}" plain="static" attr="a&amp;&quot;&lt;">x&amp;&lt;&gt;<!--hidden-->&gt;</out>"#
    );
}

#[test]
fn copy_of_scalar_value_copies_string_value() {
    // copy-of of a non-node-set value copies its string-value.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:copy-of select="concat('a', 1 + 2)"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>a3</out>");
}

#[test]
fn copy_of_processing_instruction_is_copied() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:copy-of select="/doc/processing-instruction()"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc><?pi data?></doc>"),
        "<out><?pi data?></out>"
    );
}

#[test]
fn copy_shallow_for_document_text_and_attributes() {
    let doc_copy = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:copy><rooted/></xsl:copy></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&doc_copy, "<doc/>"), "<rooted></rooted>");

    let text_copy = format!(
        r#"{HEADER}
        <xsl:template match="/"><r><xsl:apply-templates select="/doc/text()"/></r></xsl:template>
        <xsl:template match="text()"><xsl:copy/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&text_copy, "<doc>abc</doc>"), "<r>abc</r>");

    let attr_copy = format!(
        r#"{HEADER}
        <xsl:template match="/"><r><xsl:apply-templates select="/doc/@id"/></r></xsl:template>
        <xsl:template match="@*"><xsl:copy/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&attr_copy, r#"<doc id="x"/>"#), r#"<r id="x"></r>"#);
}

#[test]
fn xsl_copy_copies_namespace_not_attributes() {
    // xsl:copy copies the element node (and its namespaces) but not its attributes; the
    // attributes come from the content template (per XSLT 1.0 7.5).
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="e"><xsl:copy>kept</xsl:copy></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, r#"<e a="1">x</e>"#), "<e>kept</e>");
}

#[test]
fn xsl_copy_preserves_in_scope_namespace_nodes() {
    // Per XSLT 1.0, xsl:copy copies the element's namespace nodes, including declarations that
    // are in scope but not used by the element's own name.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="x">
            <xsl:copy/>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, r#"<x xmlns:p="urn:p"/>"#);
    assert!(out.contains(r#"xmlns:p="urn:p""#), "output was: {out}");
}

#[test]
fn adjacent_text_and_cdata_are_one_text_node() {
    // XPath 1.0 §5.7: character data from a CDATA section and surrounding text form a single text
    // node, so count(text()) sees one node and its string-value is the concatenation.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/r"><out><n><xsl:value-of select="count(text())"/></n><v><xsl:value-of select="text()"/></v></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r>a<![CDATA[b]]>c</r>"),
        "<out><n>1</n><v>abc</v></out>"
    );
}

#[test]
fn xsl_copy_handles_attributes_comments_and_pi() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:apply-templates select="/doc/@a"/><xsl:apply-templates select="/doc/comment()|/doc/processing-instruction()"/></out></xsl:template>
        <xsl:template match="@*|comment()|processing-instruction()"><xsl:copy/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<doc a="v"><!--c--><?p d?></doc>"#),
        r#"<out a="v"><!--c--><?p d?></out>"#
    );
}

#[test]
fn xsl_copy_number_levels_and_format_number_pictures() {
    // xsl:copy (shallow) of a namespaced element re-declares its namespace bindings.
    let copy = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><xsl:apply-templates select="/r/*"/></xsl:template>
        <xsl:template match="*"><xsl:copy><xsl:copy-of select="@*"/><xsl:apply-templates/></xsl:copy></xsl:template>
        </xsl:stylesheet>"#;
    let out = xslt(copy, r#"<r><a:e xmlns:a="urn:a" a:k="v">txt</a:e></r>"#);
    assert!(out.contains("a:e") && out.contains("txt"), "{out}");

    // xsl:number level="multiple" produces a hierarchical number; level="any" counts across.
    let num = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//item"><n><xsl:number level="multiple" count="sec|item"/></n></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let out2 = xslt(
        &num,
        "<doc><sec><item/><item/></sec><sec><item/></sec></doc>",
    );
    assert!(
        out2.contains("<n>1.1</n>") && out2.contains("<n>1.2</n>") && out2.contains("<n>2.1</n>"),
        "{out2}"
    );

    // format-number pictures: grouping, percent, and explicit fraction digits.
    let fmt = format!(
        r#"{HEADER}<xsl:template match="/"><out>
        <a><xsl:value-of select="format-number(1234567, '#,##0')"/></a>
        <b><xsl:value-of select="format-number(0.25, '0%')"/></b>
        <c><xsl:value-of select="format-number(3.14159, '0.00')"/></c>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out3 = xslt(&fmt, "<r/>");
    assert!(out3.contains("<a>1,234,567</a>"), "{out3}");
    assert!(out3.contains("<b>25%</b>"), "{out3}");
    assert!(out3.contains("<c>3.14</c>"), "{out3}");
}

#[test]
fn copy_of_comment_pi_nested_attribute_sets_and_xml_prefix() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:attribute-set name="base"><xsl:attribute name="a">1</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="mid" use-attribute-sets="base"><xsl:attribute name="b">2</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="top" use-attribute-sets="mid"><xsl:attribute name="c">3</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out>
        <xsl:element name="e" use-attribute-sets="top"><xsl:attribute name="xml:lang">en</xsl:attribute></xsl:element>
        <xsl:copy-of select="/r/node()"/>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r>text<!--cm--><?pi d?><c/></r>");
    assert!(
        out.contains(r#"a="1""#) && out.contains(r#"b="2""#) && out.contains(r#"c="3""#),
        "{out}"
    );
    assert!(out.contains("xml:lang=\"en\""), "{out}");
    assert!(
        out.contains("<!--cm-->") && out.contains("<?pi d?>"),
        "{out}"
    );
}

#[test]
fn copy_of_element_preserves_attributes_and_nesting() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:template match="/"><out><xsl:copy-of select="/doc/item"/></out></xsl:template>
    </xsl:stylesheet>"#;
    let out = xslt(sheet, r#"<doc><item id="1"><sub>x</sub></item></doc>"#);
    assert_eq!(out, r#"<out><item id="1"><sub>x</sub></item></out>"#);
}

#[test]
fn copy_attribute_expanded_identity_survives_prefix_conflicts() {
    let source = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:source" xmlns:q="urn:source"><one p:a="first"/><two q:a="second"/></r>"#,
    ))
    .unwrap();
    for start in [
        "<out>",
        r#"<p:out xmlns:p="urn:result">"#,
        r#"<out xmlns:q="urn:source" q:a="initial">"#,
    ] {
        let end = if start.starts_with("<p:out") {
            "</p:out>"
        } else {
            "</out>"
        };
        let sheet = compile(xml_output_stylesheet(&format!(r#"<xsl:template match="/">{start}<xsl:copy-of select="r/one/@*"/><xsl:copy-of select="r/two/@*"/>{end}</xsl:template>"#))).unwrap();
        let xml = checked_output(&sheet, &source);
        let parsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let root = parsed
            .document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap();
        let attrs: Vec<_> = parsed.cursor_attributes(root).collect();
        assert_eq!(attrs.len(), 1, "{xml}");
        assert_eq!(parsed.namespace_uri(attrs[0]), Some("urn:source"), "{xml}");
        assert_eq!(parsed.local_name(attrs[0]), Some("a"));
        assert_eq!(parsed.node_text(attrs[0]).as_deref(), Some("second"));
        if start.starts_with("<p:out") {
            assert_eq!(parsed.namespace_uri(root), Some("urn:result"));
        }
    }
}

#[test]
fn copy_dispatch_preserves_text_and_comment_nodes() {
    let output = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}<xsl:output method="xml" omit-xml-declaration="yes"/>
                <xsl:template match="/"><out><xsl:apply-templates select="/r/node()"/></out></xsl:template>
                <xsl:template match="text() | comment()"><xsl:copy/></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r>before<!--memo-->after</r>",
    )
    .unwrap();
    assert_eq!(
        output,
        r#"<out xmlns:p="urn:p">before<!--memo-->after</out>"#
    );
}

#[test]
fn copy_inside_attribute_preserves_text_nodes_only() {
    let out = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><xsl:apply-templates select="/r/text() | /r/e"/></xsl:template>
                <xsl:template match="text()"><t><xsl:attribute name="a"><xsl:copy/></xsl:attribute></t></xsl:template>
                <xsl:template match="e"><eout><xsl:attribute name="a"><xsl:copy/></xsl:attribute></eout></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r>text<e/></r>",
    )
    .unwrap();
    assert!(out.contains(r"<t ") && out.contains(r#"a="text""#), "{out}");
    assert!(out.contains(r"<eout ") && out.contains(r#"a="""#), "{out}");
}

#[test]
fn cor76_copy_of_parenthesized_or_computed_rtf_preserves_structure() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">
             <xsl:output omit-xml-declaration="yes"/>
             <xsl:template match="/">
               <xsl:variable name="f"><item k="v"><b>hi</b></item></xsl:variable>
               <out><xsl:copy-of select="($f)"/></out>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out><item k="v"><b>hi</b></item></out>"#
    );
}
