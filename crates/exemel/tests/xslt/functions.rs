//! Tests for the XSLT additional functions (`current`, `generate-id`, `system-property`, ...).

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{
    HEADER, checked_output, compile, strip_default_decl, transform_str, transform_str_with_options,
    xml_output_stylesheet, xslt,
};
use crate::xslt_collected::CollectTransform as _;
use exemel::stream::adapters::StringEventReader;

#[test]
fn lang_is_available_and_callable() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/"><xsl:for-each select="r">
        <xsl:value-of select="function-available('lang')"/>:<xsl:value-of select="lang('en')"/>
      </xsl:for-each></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, r#"<r xml:lang="en-US"/>"#), "true:true");
}

#[test]
fn workspace_function_availability_agrees_with_callable_aliases_and_missing_prefixes() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:c="urn:workspace-alias">
        <xsl:output method="text"/>
        <xsl:template match="/">
          <xsl:variable name="fragment"><entry>retained</entry></xsl:variable>
          <xsl:value-of select="concat(
            function-available('c:document'), '|',
            function-available('c:node-set'), '|',
            function-available('c:missing'), '|',
            function-available('missing:function'), '|',
            count(node-set($fragment)/entry), '|',
            count(c:node-set($fragment)/entry))"/>
        </xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r/>"), "true|true|false|false|1|1");
}

#[test]
fn generate_id_distinguishes_namespace_nodes_by_element() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // generate-id must return a distinct id for the same-prefix namespace node on different
    // elements (they are different nodes), and a non-empty id for a namespace node.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o><xsl:value-of select="generate-id(/a/namespace::my) != generate-id(/a/b/namespace::my)"/>:<xsl:value-of select="boolean(generate-id(/a/namespace::my))"/></o></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<a xmlns:my="urn:m"><b/></a>"#),
        "<o>true:true</o>"
    );
}

#[test]
fn generate_id_is_stable_and_distinct_for_every_node_kind() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p" exclude-result-prefixes="p">
        <xsl:template match="/"><o><xsl:value-of select="generate-id(/) = generate-id(/)"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/) != generate-id(document(''))"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/r/@a) = generate-id(/r/@a)"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/r/@a) != generate-id(/r/@b)"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/r) != generate-id(/r/@a)"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/r/namespace::p) = generate-id(/r/namespace::p)"/><xsl:text>:</xsl:text><xsl:value-of select="generate-id(/r/namespace::p) != generate-id(/r/c/namespace::p)"/></o></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, r#"<r xmlns:p="urn:p" a="1" b="2"><c/></r>"#),
        "<o>true:true:true:true:true:true:true</o>"
    );
}

#[test]
fn element_available_is_true_only_for_instructions() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §15.2/§2.4: element-available is true only for instruction elements. attribute-set, sort,
    // when, otherwise and with-param are structural sub-elements, not instructions.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o><xsl:value-of select="element-available('xsl:if')"/>,<xsl:value-of select="element-available('xsl:attribute-set')"/>,<xsl:value-of select="element-available('xsl:sort')"/>,<xsl:value-of select="element-available('xsl:when')"/></o></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), "<o>true,false,false,false</o>");
}

#[test]
fn unparsed_entity_uri_returns_declared_system_id() {
    // §12.4: unparsed-entity-uri(name) returns the NDATA entity's system id, or "" if undeclared.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><a><xsl:value-of select="unparsed-entity-uri('pic')"/></a><b><xsl:value-of select="unparsed-entity-uri('nope')"/></b></out></xsl:template></xsl:stylesheet>"#
    );
    let data = r#"<?xml version="1.0"?><!DOCTYPE doc [
        <!NOTATION gif SYSTEM "urn:gif">
        <!ENTITY pic SYSTEM "http://ex.com/p.gif" NDATA gif>
    ]><doc/>"#;
    assert_eq!(
        xslt(&sheet, data),
        "<out><a>http://ex.com/p.gif</a><b></b></out>"
    );
}

#[test]
fn unknown_function_call_is_an_error() {
    // XPath §3.2 / XSLT §14: a call to a function that is not a core/XSLT/available-extension
    // function is an error when evaluated.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:value-of select="mystery()"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "undeclared host function 'mystery'",
        "",
    );
    // A function in the (reserved) XSLT namespace is likewise not callable.
    let sheet2 = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:value-of select="xsl:bogus()"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet2, "<doc/>"),
        ErrorCategory::InvalidInput,
        "undeclared host function 'xsl:bogus'",
        "",
    );
}

#[test]
fn key_current_and_generate_id_compose_inside_expressions() {
    // key/current/generate-id must work when nested inside other XPath functions, not only
    // as the outermost call.
    let sheet = format!(
        r#"{HEADER}
        <xsl:key name="by-id" match="item" use="@id"/>
        <xsl:template match="/"><out><n><xsl:value-of select="count(key('by-id', 'a'))"/></n><c><xsl:for-each select="/doc/item"><xsl:if test="generate-id(.) = generate-id(current())"><xsl:value-of select="@id"/></xsl:if></xsl:for-each></c></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<doc><item id="a"/><item id="a"/><item id="b"/></doc>"#
        ),
        "<out><n>2</n><c>aab</c></out>"
    );
}

#[test]
fn nested_xslt_functions_use_the_extension_hook() {
    // Nested inside another function call, these route through the XPath extension hook.
    let sheet = format!(
        r#"{HEADER}
        <xsl:key name="k" match="item" use="@id"/>
        <xsl:template match="/"><out>
        <fn><xsl:value-of select="string-length(format-number(1234.5, '#'))"/></fn>
        <sp><xsl:value-of select="concat('v', system-property('xsl:version'))"/></sp>
        <fa><xsl:value-of select="boolean(function-available('count'))"/></fa>
        <ea><xsl:value-of select="boolean(element-available('xsl:if'))"/></ea>
        <kc><xsl:value-of select="count(key('k', 'a'))"/></kc>
        <kn><xsl:value-of select="count(key('k', /doc/item/@id))"/></kn>
        <gid><xsl:value-of select="string-length(generate-id())"/></gid>
        </out></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(
        &sheet,
        r#"<doc><item id="a"/><item id="a"/><item id="b"/></doc>"#,
    );
    assert!(out.contains("<fn>4</fn>"), "{out}"); // "1235" length 4
    assert!(out.contains("<sp>v1</sp>"));
    assert!(out.contains("<fa>true</fa>"));
    assert!(out.contains("<ea>true</ea>"));
    assert!(out.contains("<kc>2</kc>"));
    assert!(out.contains("<kn>3</kn>")); // node-set arg: a,a,b all match
    assert!(out.contains("<gid>"));
}

#[test]
fn messages_fallback_and_availability_functions() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:message>hello <xsl:value-of select="/doc/@id"/></xsl:message><out><xsl:unknown><xsl:fallback><fb/></xsl:fallback></xsl:unknown><xsl:value-of select="generate-id(/doc)"/>:<xsl:value-of select="system-property('xsl:version')"/>:<xsl:value-of select="function-available('format-number')"/>:<xsl:value-of select="element-available('xsl:sort')"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    let result = transform_str_with_options(
        &sheet,
        r#"<doc id="9"/>"#,
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
    )
    .unwrap();
    assert_eq!(result.messages(), vec!["hello 9"]);
    assert_eq!(
        strip_default_decl(result.output()),
        "<out><fb></fb>id2:1:true:false</out>"
    );
}

#[test]
fn system_property_function_and_element_available() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out>
        <v><xsl:value-of select="system-property('xsl:version')"/></v>
        <vendor><xsl:value-of select="system-property('xsl:vendor')"/></vendor>
        <url><xsl:value-of select="system-property('xsl:vendor-url')"/></url>
        <unk>[<xsl:value-of select="system-property('nope')"/>]</unk>
        <fa><xsl:value-of select="function-available('substring')"/><xsl:value-of select="function-available('no-such')"/></fa>
        <ea><xsl:value-of select="element-available('xsl:if')"/><xsl:value-of select="element-available('xsl:nope')"/></ea>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<d/>");
    assert!(out.contains("<v>1</v>"), "{out}");
    assert!(out.contains("<vendor>Exemel</vendor>"));
    assert!(out.contains("github.com/geeknoid/xml"));
    assert!(out.contains("<unk>[]</unk>"));
    assert!(out.contains("<fa>truefalse</fa>"));
    assert!(out.contains("<ea>truefalse</ea>"));
}

#[test]
fn current_uses_xslt_current_node_inside_predicates() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="/root/item[1]"><xsl:value-of select="count(/root/item[@id=current()/@ref])"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<root><item id="1" ref="2"/><item id="2"/></root>"#
        ),
        "<out>1</out>"
    );
}

#[test]
fn special_function_suffix_is_not_dropped() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:if test="format-number(1,'0')='2'">bad</xsl:if></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out></out>");
}

#[test]
fn special_function_and_document_edge_paths() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "ext.xml").then(|| "<data><item>1</item></data>".to_string())
    };
    let opts = TransformationOptions::new();
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:math="http://exslt.org/math"
        xmlns:set="http://exslt.org/sets"
        xmlns:str="http://exslt.org/strings"
        xmlns:dyn="http://exslt.org/dynamic">
        <xsl:variable name="fmt" select="format-number(7, '00')"/>
        <xsl:variable name="selfdoc" select="document('')"/>
        <xsl:template match="/"><out>
            <nested-gid><xsl:value-of select="concat('[', generate-id('literal'), ']')"/></nested-gid>
            <fmt><xsl:value-of select="$fmt"/></fmt>
            <self><xsl:value-of select="string-length($selfdoc) &gt; 0"/></self>
            <suffix><xsl:value-of select="document('')/*/@version"/></suffix>
            <non-nodes><xsl:for-each select="document('ext.xml')/data/missing">bad</xsl:for-each></non-nodes>
            <empty-high><xsl:value-of select="count(math:highest('not nodes'))"/></empty-high>
            <const-full><xsl:value-of select="math:constant('E', 0)"/></const-full>
        </out></xsl:template>
    </xsl:stylesheet>"#;
    let out = super::support::transform_str_with_documents(
        sheet,
        "<r/>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap()
    .into_output();
    let out = strip_default_decl(out);
    assert!(out.contains("<nested-gid>[]</nested-gid>"), "{out}");
    assert!(out.contains("<fmt>07</fmt>"), "{out}");
    assert!(out.contains("<self>true</self>"), "{out}");
    assert!(out.contains("<suffix>1.0</suffix>"), "{out}");
    assert!(out.contains("<non-nodes></non-nodes>"), "{out}");
    assert!(out.contains("<empty-high>0</empty-high>"), "{out}");
    assert!(
        out.contains("<const-full>2.718281828459045</const-full>"),
        "{out}"
    );
}

#[test]
fn function_argument_restrictions_are_enforced() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for expression in [
        "format-number(1, '0', '')",
        "format-number(1, '0', 'missing')",
        "format-number(1, '¤0')",
        "format-number(1, &quot;'¤'0&quot;)",
        "system-property(123)",
        "system-property('')",
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/"><xsl:value-of select="{expression}"/></xsl:template>"#
        )))
        .unwrap();
        assert!(sheet.collect_transform(&source).is_err(), "{expression}");
    }
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:value-of select="function-available('unparsed-entity-uri')"/></out></xsl:template>"#,
    ))
    .unwrap();
    assert_eq!(checked_output(&sheet, &source), "<out>true</out>");
}

#[test]
fn cor75_introspection_and_extension_functions_use_calling_element_scope() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // 1. Alternate XSLT prefix `alt` resolves in system-property(), element-available(),
    //    and function-available() — while an unbound `xsl:` prefix does not.
    let introspect = format!(
        r#"<alt:stylesheet version="1.0" xmlns:alt="{xsl}">
             <alt:output method="text"/>
             <alt:template match="/">
               <alt:value-of select="system-property('alt:version')"/>|
               <alt:value-of select="element-available('alt:value-of')"/>|
               <alt:value-of select="element-available('xsl:value-of')"/>|
               <alt:value-of select="function-available('key')"/>|
               <alt:value-of xmlns:m="http://exslt.org/math" select="function-available('m:abs')"/>|
               <alt:value-of xmlns:m="urn:other" select="function-available('m:abs')"/>
             </alt:template>
           </alt:stylesheet>"#
    );
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let sheet = compile(&introspect).unwrap();
    let out: String = checked_output(&sheet, &source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(out, "1|true|false|true|true|false");

    // 2. Same extension prefix `ext` bound to different EXSLT URIs in different lexical scopes.
    let ext_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">
             <xsl:output method="text"/>
             <xsl:template match="/">
               <xsl:value-of xmlns:ext="http://exslt.org/math" select="ext:abs(-5)"/>|
               <xsl:value-of xmlns:ext="http://exslt.org/strings" select="ext:padding(3, 'z')"/>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let ext_compiled = compile(&ext_sheet).unwrap();
    let ext_out: String = checked_output(&ext_compiled, &source)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(ext_out, "5|zzz");
}

#[test]
fn unknown_system_property_and_invalid_function_available_qname_return_empty_and_false() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:value-of select="system-property('xsl:unknown')"/>|<xsl:value-of select="system-property('unbound:version')"/>|<xsl:value-of select="function-available('not a qname')"/></out></xsl:template>"#,
    ))
    .unwrap();
    assert_eq!(checked_output(&sheet, &source), "<out>||false</out>");

    let invalid = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><xsl:value-of select="system-property('not a qname')"/></xsl:template>"#,
    ))
    .unwrap();
    let error = invalid.collect_transform(&source).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("system-property() requires a QName"),
        "{error}"
    );
}
