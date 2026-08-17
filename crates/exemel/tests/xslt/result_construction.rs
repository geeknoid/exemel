//! Tests for literal result elements, attribute value templates and the node-creating instructions.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;

use crate::support::{
    HEADER, P_NAMESPACE_HEADER, checked_output, compile, transform_str, xml_output_stylesheet, xslt,
};
use exemel::stream::adapters::StringEventReader;

#[test]
fn namespaced_attributes_without_a_result_element_do_not_leak_into_later_output() {
    for attribute in [
        r#"<xsl:attribute name="p:lost">ignored</xsl:attribute>"#,
        r#"<xsl:attribute name="lost" namespace="urn:p">ignored</xsl:attribute>"#,
    ] {
        let sheet = format!(
            r#"{P_NAMESPACE_HEADER}<xsl:output omit-xml-declaration="yes"/>
              <xsl:template match="/">{attribute}<out kept="yes"/></xsl:template>
            </xsl:stylesheet>"#
        );
        let output = xslt(&sheet, "<doc/>");
        let result = Document::parse(StringEventReader::from_str(&output)).unwrap();
        let element = result.document_element().unwrap();
        assert_eq!(element.local_name(), "out");
        assert_eq!(element.attribute("kept").as_deref(), Some("yes"));
        assert!(element.attribute("lost").is_none());
        assert_eq!(element.attributes().count(), 1);
        assert!(element.namespace_uri().is_none());
    }
}

#[test]
fn value_of_and_literal_result() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out><xsl:value-of select="/doc/name"/></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc><name>Alice</name></doc>");
    assert_eq!(out, "<out>Alice</out>");
}

#[test]
fn xsl_element_invalid_name_recovers_by_processing_content() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.2: when the computed name is not a valid QName, no element is created but its content is
    // still instantiated (recovery), rather than emitting malformed markup.
    let elem = |name: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><out><xsl:element name="{name}"><kept/></xsl:element></out></xsl:template></xsl:stylesheet>"#
        )
    };
    assert_eq!(xslt(&elem("a b c"), "<doc/>"), "<out><kept></kept></out>");
    assert_eq!(xslt(&elem(":foo"), "<doc/>"), "<out><kept></kept></out>");
    // A prefixed name whose prefix is not bound to any namespace also recovers.
    assert_eq!(
        xslt(&elem("nope:foo"), "<doc/>"),
        "<out><kept></kept></out>"
    );
    // A valid QName is still created normally.
    assert_eq!(
        xslt(&elem("good"), "<doc/>"),
        "<out><good><kept></kept></good></out>"
    );

    // §7.1.3 recovery: xsl:attribute with an xmlns pseudo-name or an unbound-prefix name is ignored.
    let attr = |name: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><out><xsl:attribute name="{name}">v</xsl:attribute><xsl:attribute name="keep">y</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
        )
    };
    assert_eq!(xslt(&attr("xmlns"), "<doc/>"), r#"<out keep="y"></out>"#);
    assert_eq!(xslt(&attr("nope:x"), "<doc/>"), r#"<out keep="y"></out>"#);

    let reserved_namespace = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><out><xsl:attribute name="a" namespace="http://www.w3.org/2000/xmlns/">v</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(reserved_namespace, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:attribute cannot use the reserved xmlns namespace",
        "",
    );
}

#[test]
fn attribute_in_dropped_element_content_is_ignored() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.2: when xsl:element is not created (unbound prefix), an xsl:attribute in its content has
    // no element to attach to and must not leak onto the parent.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:element name="bad:foo"><xsl:attribute name="baz"/><yyy/></xsl:element></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out><yyy></yyy></out>");
    // A nested real element inside the dropped content still gets its own attribute.
    let nested = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:element name="bad:foo"><ok><xsl:attribute name="a">1</xsl:attribute></ok></xsl:element></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&nested, "<doc/>"), r#"<out><ok a="1"></ok></out>"#);
}

#[test]
fn element_created_in_attribute_content_is_ignored() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.6.1: an element (or comment) created inside xsl:attribute / PI content is a non-text node
    // and is ignored together with its content; only text survives.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:attribute name="a">x<xsl:element name="e">DROP</xsl:element>y</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), r#"<out a="xy"></out>"#);
}

#[test]
fn avt_doubled_braces_unescape() {
    // In an attribute value template, "{{" and "}}" are literal "{" and "}" — even when the value
    // contains no expression (e.g. "}}" alone).
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out a="}}" b="{{x}}" c="{{{count(/r/*)}}}"/></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r><i/><i/></r>"),
        r#"<out a="}" b="{x}" c="{2}"></out>"#
    );
}

#[test]
fn xsl_element_namespace_and_invalid_name() {
    // §7.1.2: an unprefixed xsl:element name uses the stylesheet's default namespace in scope.
    let default_ns = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns="urn:d">
        <xsl:template match="/"><xsl:element name="e">x</xsl:element></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(default_ns, "<doc/>"), r#"<e xmlns="urn:d">x</e>"#);

    // A null-namespace xsl:element nested under a default namespace emits xmlns="".
    let undecl = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><o xmlns="urn:d"><xsl:element name="e" namespace="">y</xsl:element></o></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(undecl, "<doc/>"),
        r#"<o xmlns="urn:d"><e xmlns="">y</e></o>"#
    );

    // §7.1.2 recovery: an empty computed name creates no element; content is still processed.
    let empty = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:element name="{substring('x',5)}">z</xsl:element></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(empty, "<doc/>"), "<out>z</out>");
}

#[test]
fn comment_and_pi_output_are_sanitized() {
    // §7.4: "--" and a trailing "-" in a comment get a space inserted.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:comment>as--is-</xsl:comment></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<doc/>"), "<out><!--as- -is- --></out>");

    // §7.5: "?>" in PI data gets a space inserted between "?" and ">".
    let pi = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:processing-instruction name="x">a?>b</xsl:processing-instruction></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(pi, "<doc/>"), "<out><?x a? >b?></out>");
}

#[test]
fn computed_processing_instruction_targets_are_validated_before_output() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output omit-xml-declaration="yes"/>
      <xsl:template match="/"><out><xsl:for-each select="r">
        <xsl:processing-instruction name="{@target}">data</xsl:processing-instruction>
      </xsl:for-each></out></xsl:template>
    </xsl:stylesheet>"#;
    for target in [
        "",
        "xml",
        "XmL",
        "p:name",
        "two words",
        "9name",
        "x?>&lt;e/>&lt;?y",
    ] {
        let source = format!(r#"<r target="{target}"/>"#);
        let error = transform_str(sheet, &source).unwrap_err();
        assert!(
            error.to_string().contains("non-'xml' NCName"),
            "{target}: {error}"
        );
    }
    assert_eq!(
        xslt(sheet, r#"<r target="xml-stylesheet"/>"#),
        "<out><?xml-stylesheet data?></out>"
    );
}

#[test]
fn xsl_text_dynamic_nodes_comment_and_pi() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:element name="{{concat('dyn','amic')}}">
                <xsl:attribute name="{{'a'}}">pre<xsl:value-of select="/doc/@id"/><xsl:text>-post</xsl:text><literal/></xsl:attribute>
                <xsl:text>hello</xsl:text>
                <xsl:comment>c<xsl:value-of select="/doc/name"/></xsl:comment>
                <xsl:processing-instruction name="{{'go'}}">data<xsl:value-of select="/doc/@id"/></xsl:processing-instruction>
                <xsl:processing-instruction name="empty"/>
            </xsl:element>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<doc id="7"><name>N</name></doc>"#),
        r#"<dynamic a="pre7-post">hello<!--cN--><?go data7?><?empty?></dynamic>"#
    );
}

#[test]
fn prefixed_xsl_element_and_attribute_names_use_stylesheet_namespace() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:p="urn:out">
        <xsl:template match="/">
            <xsl:element name="p:out"><xsl:attribute name="p:a">v</xsl:attribute></xsl:element>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        r#"<p:out xmlns:p="urn:out" p:a="v"></p:out>"#
    );
}

#[test]
fn avt_expressions_use_their_instruction_namespace_context() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out xmlns:p="urn:p" n="{{ count(/r/p:item) }}"></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<r xmlns:p="urn:p"><p:item/></r>"#),
        r#"<out xmlns:p="urn:p" n="1"></out>"#
    );
}

#[test]
fn prefixed_names_bypass_the_direct_selection_fast_paths() {
    // The stylesheet and source bind different prefixes to one namespace, so each prefixed name
    // must resolve through its instruction's namespace context rather than be matched literally.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:s="urn:x" exclude-result-prefixes="s">
        <xsl:template match="/r"><out v="{@s:a}"><xsl:value-of select="@s:a"/>|<xsl:value-of select="s:c"/>|<xsl:for-each select="i"><xsl:sort xmlns:u="urn:x" select="@u:k"/><xsl:value-of select="@n"/></xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(
            sheet,
            r#"<r xmlns:t="urn:x" t:a="1"><t:c>2</t:c><i t:k="b" n="1"/><i t:k="a" n="2"/></r>"#
        ),
        r#"<out v="1">1|2|21</out>"#
    );
}

#[test]
fn avt_allows_closing_brace_inside_string_literal() {
    // A `}` inside an XPath string literal in an attribute value template must not end the
    // expression.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out v="{{concat('}}', 'x')}}"/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), r#"<out v="}x"></out>"#);
}

#[test]
fn xsl_attribute_overwrites_earlier_value() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><item><xsl:attribute name="k">first</xsl:attribute><xsl:attribute name="k">second</xsl:attribute></item></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert_eq!(out, r#"<item k="second"></item>"#);
}

#[test]
fn instruction_recovery_and_attribute_set_edges_are_observable() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:attribute-set name="base"><xsl:attribute name="from-base">yes</xsl:attribute></xsl:attribute-set>
        <xsl:attribute-set name="outer" use-attribute-sets="base"><xsl:attribute name="from-outer">yes</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/doc/e">
            <xsl:element name="out" use-attribute-sets="outer">
                <xsl:attribute name="bad name">ignored</xsl:attribute>
                <xsl:attribute name="xmlns" namespace="urn:x">ignored</xsl:attribute>
                <xsl:attribute name="xmlns:p" namespace="urn:x">kept</xsl:attribute>
                <xsl:attribute name="text"><xsl:copy/><xsl:comment>ignored</xsl:comment>value</xsl:attribute>
                <xsl:number value="3" format="{{/doc/@fmt}}"/>
            </xsl:element>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, r#"<doc fmt="(A) "><e/></doc>"#);
    assert!(out.contains(r#"from-base="yes""#), "got: {out}");
    assert!(out.contains(r#"from-outer="yes""#), "got: {out}");
    assert!(out.contains(r#"text="value""#), "got: {out}");
    assert!(out.contains(r#":p="kept""#), "got: {out}");
    assert!(out.ends_with("(C) </out>"), "got: {out}");
}

#[test]
fn instruction_namespace_and_boolean_edges() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:p="urn:p">
        <xsl:template match="/"><out xml:lang="en">
            <xsl:if test="function-available('count')">if;</xsl:if>
            <xsl:choose><xsl:when test="false()">bad</xsl:when><xsl:otherwise>otherwise;</xsl:otherwise></xsl:choose>
            <xsl:element name="p:made"><xsl:attribute name="p:a">v</xsl:attribute>text</xsl:element>
            <xsl:attribute name="late">ignored</xsl:attribute>
        </out></xsl:template>
    </xsl:stylesheet>"#;
    let out = xslt(sheet, "<r/>");
    assert!(
        out.contains(r#"<out xmlns:p="urn:p" xml:lang="en">if;otherwise;"#),
        "{out}"
    );
    assert!(out.contains(r#"<p:made p:a="v">text</p:made>"#), "{out}");
}

#[test]
fn text_only_constructors_ignore_element_nodes_and_their_content() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let content = "A<bad>drop</bad><xsl:element name='bad'>drop</xsl:element>\
        <xsl:processing-instruction name='nested'>\
        <xsl:message terminate='yes'>must not run</xsl:message>\
        </xsl:processing-instruction>B";
    let sheet = compile(xml_output_stylesheet(&format!(
        r#"<xsl:template match="/"><out><xsl:attribute name="a">{content}</xsl:attribute><xsl:comment>{content}</xsl:comment><xsl:processing-instruction name="p">{content}</xsl:processing-instruction></out></xsl:template>"#
    ))).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        r#"<out a="AB"><!--AB--><?p AB?></out>"#
    );
}

#[test]
fn xsl_attribute_named_xmlns_is_ignored() {
    // §7.1.3 ignores an `xsl:attribute` named `xmlns` rather than creating a namespace declaration.
    let out = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}<xsl:template match="/"><out><xsl:attribute name="xmlns">urn:bogus</xsl:attribute><xsl:attribute name="keep">yes</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(out.contains(r#"keep="yes""#), "{out}");
    assert!(!out.contains("urn:bogus"), "{out}");

    // An explicit namespace still leaves the local name `xmlns`, which is also ignored.
    let ns = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}<xsl:template match="/"><out><xsl:attribute name="xmlns" namespace="urn:zz">bad</xsl:attribute><xsl:attribute name="keep">yes</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(ns.contains(r#"keep="yes""#), "{ns}");
    assert!(!ns.contains("urn:zz"), "{ns}");
    assert!(!ns.contains("xmlns=") && !ns.contains(":xmlns="), "{ns}");
}
