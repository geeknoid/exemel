//! Tests for whitespace stripping (`xsl:strip-space` and `xsl:preserve-space`).

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::{HEADER, transform_str, xslt};
use exemel::xslt::StylesheetOptions;
use exemel::xslt::TransformationOptions;

#[test]
fn strip_space_preserves_non_xml_whitespace_in_primary_and_secondary_trees() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/><xsl:strip-space elements="*"/>
      <xsl:template match="/">
        <xsl:value-of select="count(/r/c/text())"/>
        <xsl:value-of select="/r/c[1]"/>
        <xsl:value-of select="count(document('other.xml')/r/c/text())"/>
        <xsl:value-of select="document('other.xml')/r/c[1]"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    let source = "<r><c>&#160;&#x2003;&#x3000;&#x85;</c><c> &#9;&#13;&#10;</c></r>";
    let result = crate::support::transform_str_with_documents(
        sheet,
        source,
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| (uri == "other.xml").then(|| source.to_owned()),
    )
    .unwrap();
    assert_eq!(
        result.output(),
        "1\u{a0}\u{2003}\u{3000}\u{85}1\u{a0}\u{2003}\u{3000}\u{85}"
    );
}

#[test]
fn strip_space_applies_to_the_whole_source_tree() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §3.4: xsl:strip-space removes whitespace-only text nodes from the source tree before any
    // processing, so an XPath count() over the source sees only the non-whitespace nodes.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:strip-space elements="*"/><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><n><xsl:value-of select="count(r/node())"/></n></xsl:template></xsl:stylesheet>"#
    );
    let data = "<r>\n  <a/>\n  <b/>\n  <c/>\n</r>";
    assert_eq!(xslt(&sheet, data), "<n>3</n>");
    // xml:space="preserve" keeps the whitespace.
    let keep = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:strip-space elements="*"/><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><n><xsl:value-of select="count(r/node())"/></n></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&keep, "<r xml:space=\"preserve\">\n  <a/>\n</r>"),
        "<n>3</n>"
    );
}

#[test]
fn stylesheet_whitespace_only_text_is_stripped() {
    // §3.4: a whitespace-only stylesheet text node is stripped (even a single space with no
    // newline), so the space after <xsl:text/> does not reach the output.
    let strip = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:value-of select="."/>|<xsl:text/> </xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(strip, "<r><i>a</i><i>b</i></r>"), "<out>a|b|</out>");

    // Whitespace adjacent to character data (here a CDATA section) is significant and preserved.
    let cdata = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out> <![CDATA[test]]> </out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(cdata, "<doc/>"), "<out> test </out>");

    // xml:space="preserve" keeps whitespace-only text.
    let preserve = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out xml:space="preserve"> </out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(preserve, "<doc/>"),
        "<out xml:space=\"preserve\"> </out>"
    );

    let reset = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out xml:space="preserve"> <inner xml:space="default"> </inner> </out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(reset, "<doc/>"),
        "<out xml:space=\"preserve\"> <inner xml:space=\"default\"></inner> </out>"
    );
}

#[test]
fn strip_space_honors_nested_preserve_and_default_boundaries() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:strip-space elements="*"/>
      <xsl:template match="/"><xsl:value-of select="count(/r/text())"/><xsl:text>:</xsl:text><xsl:value-of select="count(/r/a/text())"/><xsl:text>:</xsl:text><xsl:value-of select="count(/r/a/b/text())"/><xsl:text>:</xsl:text><xsl:value-of select="count(/r/a/c/text())"/><xsl:text>:</xsl:text><xsl:value-of select="count(/r/a/c/d/text())"/></xsl:template>
    </xsl:stylesheet>"#;
    let source = r#"<r xml:space="preserve"> <a xml:space="default"> <b> </b><c xml:space="preserve"> <d> </d> </c> </a> </r>"#;
    assert_eq!(transform_str(sheet, source).unwrap(), "2:0:0:2:1");
}

#[test]
fn strip_space_name_tests_are_namespace_aware() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:p="urn:p">
        <xsl:strip-space elements="a"/>
        <xsl:template match="/">
            <out><xsl:apply-templates select="/r/*"/></out>
        </xsl:template>
        <xsl:template match="*">
            <xsl:element name="{local-name()}"><xsl:apply-templates/></xsl:element>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, r#"<r xmlns:p="urn:p"><a> </a><p:a> </p:a></r>"#),
        "<out xmlns:p=\"urn:p\"><a></a><a> </a></out>"
    );
}

#[test]
fn strip_space_specific_name_beats_preserve_wildcard() {
    // strip-space="a" (priority 0) outranks preserve-space="*" (-0.5), so whitespace-only
    // text in <a> is stripped by the built-in rules while <b> keeps it.
    let sheet = format!(
        r#"{HEADER}
        <xsl:strip-space elements="a"/>
        <xsl:preserve-space elements="*"/>
        <xsl:template match="/">[<xsl:apply-templates select="/r/a"/>][<xsl:apply-templates select="/r/b"/>]</xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r><a>   </a><b>   </b></r>"), "[][   ]");
}

#[test]
fn strip_space_preserve_space_and_xml_space() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:strip-space elements="*"/>
        <xsl:template match="/"><out><xsl:apply-templates/></out></xsl:template>
        <xsl:template match="text()">[<xsl:value-of select="."/>]</xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<doc><a> <b>t</b> </a><pre xml:space="preserve"> </pre></doc>"#
        ),
        "<out>[t][ ]</out>"
    );
}

#[test]
fn strip_space_namespace_wildcard_and_number_counting() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:x="urn:x">
        <xsl:strip-space elements="x:*"/>
        <xsl:template match="/"><out><xsl:apply-templates select="//x:i"/></out></xsl:template>
        <xsl:template match="x:i"><xsl:number level="any" count="x:i"/><xsl:text>,</xsl:text></xsl:template>
        </xsl:stylesheet>"#;
    let src = r#"<r xmlns:x="urn:x"> <x:i> a </x:i> <x:i>b</x:i> </r>"#;
    let out = xslt(sheet, src);
    assert!(out.contains("1,2,"), "{out}");
}

#[test]
fn strip_space_priority_default_number_and_zero_digit_separators() {
    // Whitespace-only text whose parent matches a `ns:*` strip pattern is stripped,
    // exercising the NameTest default-priority comparison (specific > ns:* > *).
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:x="urn:x">
        <xsl:strip-space elements="x:*"/>
        <xsl:preserve-space elements="*"/>
        <xsl:template match="/"><out><xsl:apply-templates select="//x:i"/></out></xsl:template>
        <xsl:template match="x:i"><i><xsl:number/><xsl:for-each select="c"><xsl:value-of select="name()"/></xsl:for-each></i></xsl:template>
        </xsl:stylesheet>"#;
    // Two <x:i> siblings; each contains only whitespace around a <c/> child.
    let src = "<r xmlns:x=\"urn:x\"><x:i>  <c/>  </x:i><x:i>  <c/>  </x:i></r>";
    let out = xslt(sheet, src);
    // Default xsl:number counts the x:i among its element siblings: 1 then 2.
    assert!(out.contains("<i>1c</i>"), "{out}");
    assert!(out.contains("<i>2c</i>"), "{out}");

    // A zero-digit family with a decimal separator: the non-digit '.' passes through.
    let sheet2 = format!(
        r#"{HEADER}<xsl:decimal-format name="fw" zero-digit="\uFF10"/>
        <xsl:template match="/"><o><xsl:value-of select="format-number(1.5, '\uFF10.\uFF10', 'fw')"/></o></xsl:template>
        </xsl:stylesheet>"#
    );
    let out2 = xslt(&sheet2.replace("\\uFF10", "\u{FF10}"), "<r/>");
    assert!(out2.contains('.'), "{out2}");
}

#[test]
fn strip_space_specific_name_removes_whitespace_only_text() {
    let sheet = format!(
        r#"{HEADER}<xsl:strip-space elements="w"/><xsl:preserve-space elements="keep"/>
        <xsl:template match="/"><out><xsl:apply-templates select="/r/*"/></out></xsl:template>
        <xsl:template match="w">[<xsl:apply-templates/>]</xsl:template>
        <xsl:template match="keep">(<xsl:apply-templates/>)</xsl:template>
        </xsl:stylesheet>"#
    );
    // Whitespace-only text inside <w> is stripped; inside <keep> it is preserved.
    let out = xslt(&sheet, "<r><w>   </w><keep>   </keep></r>");
    assert!(out.contains("[]"), "{out}");
    assert!(out.contains("(   )"), "{out}");
}

#[test]
fn numbering_and_strip_space_edge_paths() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:strip-space elements="u:* *"/>
        <xsl:preserve-space elements="keep"/>
        <xsl:template match="/"><out><xsl:apply-templates select="/r/*"/></out></xsl:template>
        <xsl:template match="i">
            <n><xsl:number/>/<xsl:number count="i" from="reset"/>/<xsl:number level="any" count="i" from="reset"/></n>
        </xsl:template>
        <xsl:template match="keep">[<xsl:apply-templates/>]</xsl:template>
        <xsl:template match="p">(<xsl:apply-templates/>)</xsl:template>
    </xsl:stylesheet>"#;
    let out = xslt(
        sheet,
        r#"<r><reset/><i/><i/><reset/><i/><keep> </keep><p xml:space="preserve"> </p></r>"#,
    );
    assert!(
        out.contains("<n>1/1/1</n><n>2/2/2</n><n>3/3/1</n>"),
        "{out}"
    );
    assert!(out.contains("[ ]"), "{out}");
    assert!(out.contains("( )"), "{out}");
}

#[test]
fn cor74_strip_and_preserve_space_resolve_module_local_prefixes_and_import_precedence() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let imported = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:imp="urn:ns">
             <xsl:strip-space elements="imp:item imp:overridden"/>
           </xsl:stylesheet>"#
    );
    let main = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:m="urn:ns">
             <xsl:import href="imp.xsl"/>
             <xsl:output method="text"/>
             <xsl:preserve-space elements="m:overridden"/>
             <xsl:template match="/">
               <xsl:text>[</xsl:text><xsl:value-of select="/r/m:item"/><xsl:text>][</xsl:text><xsl:value-of select="/r/m:overridden"/><xsl:text>]</xsl:text>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let source = r#"<r xmlns:x="urn:ns"><x:item>   </x:item><x:overridden>   </x:overridden></r>"#;
    let out = super::support::transform_str_with_documents(
        &main,
        source,
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| (uri == "imp.xsl").then(|| imported.clone()),
    )
    .unwrap()
    .into_output();
    // imp:item (resolved in imported module's scope) strips whitespace;
    // m:overridden in main stylesheet has higher import precedence and preserves whitespace.
    assert_eq!(out, "[][   ]");
}
