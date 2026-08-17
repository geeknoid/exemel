//! Tests for result-tree namespace handling, `xsl:namespace-alias` and the namespace axis.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::assert_error;
use crate::support::{
    HEADER, P_NAMESPACE_HEADER, checked_output, compile, transform_str, xml_output_stylesheet, xslt,
};
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::stream::adapters::StringEventReader;

#[test]
fn copy_of_no_namespace_element_undeclares_active_default() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.2 (via §11.3 copy-of): a no-namespace element copied into a context with an active
    // default namespace must undeclare it with xmlns="".
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:variable name="x"><hello/></xsl:variable><out><xsl:element name="ln" namespace="urn:u"><xsl:copy-of select="$x"/></xsl:element></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out><ln xmlns="urn:u"><hello xmlns=""></hello></ln></out>"#
    );
}

#[test]
fn xsl_attribute_reuses_in_scope_prefix_for_namespace() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.3: an xsl:attribute whose namespace is already bound to a prefix in scope reuses that
    // prefix rather than minting a fresh ns0.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:element name="ped:Out" namespace="urn:ped"><xsl:attribute name="test2" namespace="urn:ped">v</xsl:attribute></xsl:element></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<ped:Out xmlns:ped="urn:ped" ped:test2="v"></ped:Out>"#
    );
}

#[test]
fn exclude_result_prefixes_excludes_all_prefixes_for_the_uri() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.1: exclude-result-prefixes designates a namespace URI, so excluding one prefix excludes
    // every prefix that binds the same URI.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:ped="urn:b" xmlns:bdd="urn:b" xmlns:bub="urn:b" exclude-result-prefixes="bub"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out>x</out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>x</out>");
}

#[test]
fn namespace_axis_empty_for_attribute_and_copy_of_namespace_node() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // XPath 1.0: the namespace axis is empty for a non-element context node (e.g. an attribute).
    let count = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/r"><out><xsl:for-each select="@a"><n><xsl:value-of select="count(namespace::*)"/></n></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&count, r#"<r a="x" xmlns:p="urn:p"/>"#),
        "<out><n>0</n></out>"
    );

    // §11.3: copy-of of a prefixed namespace node re-declares it on the result element.
    let copy = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="/r/namespace::p"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&copy, r#"<r xmlns:p="urn:p"/>"#),
        r#"<out xmlns:p="urn:p"></out>"#
    );
}

#[test]
fn namespace_axis_includes_xml_and_names_report_prefix() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // The namespace axis exposes the implicit xml binding, and name()/local-name() on a namespace
    // node return its prefix.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/r"><out><xsl:for-each select="namespace::*"><ns><xsl:value-of select="local-name()"/>=<xsl:value-of select="name()"/></ns></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, r#"<r xmlns:a="urn:a"/>"#);
    assert!(out.contains("<ns>xml=xml</ns>"), "{out}");
    assert!(out.contains("<ns>a=a</ns>"), "{out}");
    // XPath §5.4 namespace-node order is implementation-defined; exemel emits the declared prefix
    // first and the implicit xml binding last, matching the conformance corpus convention.
    assert!(
        out.find("<ns>a=a</ns>") < out.find("<ns>xml=xml</ns>"),
        "declared prefix should precede the implicit xml node: {out}"
    );
}

#[test]
fn xsl_element_empty_namespace_drops_prefix() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.1.2: xsl:element with an explicit namespace="" is in no namespace; a prefixed name loses
    // its prefix and the element is created with the local part.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><xsl:element name="ROOTS" namespace=""><xsl:element name="aaa:root" namespace=""> t </xsl:element></xsl:element></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<ROOTS><root> t </root></ROOTS>");
}

#[test]
fn namespace_alias_default_source_uses_result_prefix() {
    // §7.1.1: aliasing #default (the null namespace) to a prefixed result namespace. The literal
    // result element has no prefix of its own, so it is emitted with the alias's result-prefix.
    let sheet = r##"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:myxsl="http://www.myxsl.com">
        <xsl:namespace-alias stylesheet-prefix="#default" result-prefix="myxsl"/>
        <xsl:template match="/"><stylesheet version="1.0"/></xsl:template>
        </xsl:stylesheet>"##;
    let out = xslt(sheet, "<doc/>");
    assert!(
        out.contains("myxsl:stylesheet"),
        "result-prefix not used: {out}"
    );
    assert!(
        out.contains(r#"xmlns:myxsl="http://www.myxsl.com""#),
        "result namespace not declared: {out}"
    );
}

#[test]
fn namespace_alias_requires_both_prefixes() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:a="urn:a">
        <xsl:namespace-alias stylesheet-prefix="a"/>
        <xsl:template match="/"><a:x/></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:namespace-alias requires stylesheet-prefix and result-prefix",
        "",
    );

    let undeclared = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:a="urn:a">
        <xsl:namespace-alias stylesheet-prefix="a" result-prefix="missing"/>
        <xsl:template match="/"><a:x/></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(undeclared, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:namespace-alias prefix is not a declared namespace",
        "",
    );
}

#[test]
fn namespace_alias_rewrites_result_namespace() {
    // §7.1.1: a literal result element in the stylesheet-prefix namespace is emitted in the
    // result namespace, keeping its own prefix.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:axsl="urn:alias">
        <xsl:namespace-alias stylesheet-prefix="axsl" result-prefix="xsl"/>
        <xsl:template match="/"><axsl:template match="x"/></xsl:template>
        </xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc/>");
    assert!(
        out.contains(r#"xmlns:axsl="http://www.w3.org/1999/XSL/Transform""#),
        "aliased namespace not rewritten: {out}"
    );
    assert!(out.contains("axsl:template"), "prefix not preserved: {out}");
    assert!(
        !out.contains("urn:alias"),
        "stylesheet alias namespace leaked: {out}"
    );
}

#[test]
fn namespace_alias_to_default_drops_prefix() {
    // result-prefix="#default" with no default namespace aliases to the null namespace, so the
    // element is emitted unprefixed and in no namespace.
    let sheet = r##"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:myxsl="urn:a">
        <xsl:namespace-alias stylesheet-prefix="myxsl" result-prefix="#default"/>
        <xsl:template match="/"><myxsl:stylesheet/></xsl:template>
        </xsl:stylesheet>"##;
    let out = xslt(sheet, "<doc/>");
    assert!(
        out.contains("<stylesheet"),
        "expected unprefixed element: {out}"
    );
    assert!(!out.contains("myxsl"), "prefix not dropped: {out}");
    assert!(!out.contains("urn:a"), "alias namespace leaked: {out}");
}

#[test]
fn namespace_alias_to_null_undeclares_inherited_default_namespace() {
    let sheet = r##"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:alias="urn:alias">
        <xsl:namespace-alias stylesheet-prefix="alias" result-prefix="#default"/>
        <xsl:template match="/"><parent xmlns="urn:parent"><alias:child/></parent></xsl:template>
        </xsl:stylesheet>"##;
    let out = xslt(sheet, "<doc/>");
    assert!(
        out.contains(r#"<child xmlns=""></child>"#),
        "aliased child inherited its parent's namespace: {out}"
    );
}

#[test]
fn namespace_alias_rewrites_literal_attribute_namespaces() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:a="urn:a" xmlns:b="urn:b" exclude-result-prefixes="a b">
        <xsl:namespace-alias stylesheet-prefix="a" result-prefix="b"/>
        <xsl:template match="/"><e y="2" a:x="1"/></xsl:template>
        </xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc/>");
    assert!(
        out.contains(r#"<e xmlns:a="urn:b" y="2" a:x="1">"#),
        "aliased attribute namespace not declared with the element: {out}"
    );

    let null_alias = r##"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:a="urn:a" exclude-result-prefixes="a">
        <xsl:namespace-alias stylesheet-prefix="a" result-prefix="#default"/>
        <xsl:template match="/"><e xmlns="urn:e" a:x="1"/></xsl:template>
        </xsl:stylesheet>"##;
    let out = xslt(null_alias, "<doc/>");
    assert!(
        out.contains(r#"<e xmlns="urn:e" x="1">"#),
        "null-aliased attribute changed its element's namespace: {out}"
    );
}

#[test]
fn no_namespace_element_undeclares_default_namespace() {
    // An element in no namespace nested under an ancestor with a default namespace must emit
    // xmlns="" so it does not inherit that default (namespace fixup).
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><a xmlns="urn:x"><b xmlns="">hi</b></a></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<a xmlns=\"urn:x\"><b xmlns=\"\">hi</b></a>"
    );
}

#[test]
fn attribute_namespace_does_not_shadow_copied_namespace_binding() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out xmlns:p="urn:old"><xsl:attribute name="p:a" namespace="urn:new">v</xsl:attribute></out></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert!(out.contains(r#"xmlns:p="urn:old""#), "{out}");
    assert!(out.contains(r#"xmlns:ns0="urn:new""#), "{out}");
    assert!(out.contains(r#"ns0:a="v""#), "{out}");
}

#[test]
fn computed_names_do_not_rebind_reserved_prefixes() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:element name="xml:e" namespace="urn:new"><xsl:attribute name="xml:a" namespace="urn:attr">v</xsl:attribute><xsl:attribute name="xmlns:b" namespace="">b</xsl:attribute></xsl:element></out></xsl:template></xsl:stylesheet>"#
    );
    let output = xslt(&sheet, "<doc/>");
    let doc = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let elem = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    assert_eq!(doc.namespace_uri(elem), Some("urn:new"));
    let attrs: Vec<_> = doc
        .resolve(elem)
        .unwrap()
        .as_element()
        .unwrap()
        .attributes()
        .map(|attr| (attr.namespace_uri(), attr.local_name(), attr.value()))
        .collect();
    assert!(attrs.contains(&(Some("urn:attr"), "a", "v".into())));
    assert!(attrs.contains(&(None, "b", "b".into())));
}

#[test]
fn generated_attribute_prefix_does_not_shadow_an_ancestor_binding() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:attribute name="a" namespace="urn:outer">x</xsl:attribute><child><xsl:attribute name="b" namespace="urn:inner">y</xsl:attribute></child></out></xsl:template></xsl:stylesheet>"#
    );
    let output = xslt(&sheet, "<doc/>");
    let doc = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let ancestor_binding = doc
        .cursor_attributes(root)
        .find(|&a| doc.local_name(a) == Some("a"))
        .and_then(|a| doc.display_name(a))
        .unwrap();
    let prefix = ancestor_binding.split_once(':').unwrap().0;
    assert_eq!(
        doc.resolve(child)
            .unwrap()
            .as_element()
            .unwrap()
            .namespace_for_prefix(Some(prefix)),
        Some("urn:outer")
    );
    assert_eq!(
        doc.cursor_attributes(child)
            .find(|&a| doc.local_name(a) == Some("b"))
            .and_then(|a| doc.namespace_uri(a)),
        Some("urn:inner")
    );
}

#[test]
fn literal_result_elements_emit_namespaces() {
    // A literal result element in a namespace declares that namespace in the output.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out xmlns="urn:d"><child/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    // The namespace is declared once on the apex, not re-declared on the child.
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out xmlns="urn:d"><child></child></out>"#
    );
}

#[test]
fn xsl_element_and_attribute_with_namespace_declare_prefix() {
    // xsl:element/xsl:attribute with an explicit namespace must emit the binding so the
    // prefix is not left unbound.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:element name="p:e" namespace="urn:p"><xsl:attribute name="q:a" namespace="urn:q">v</xsl:attribute></xsl:element></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<p:e xmlns:p="urn:p" xmlns:q="urn:q" q:a="v"></p:e>"#
    );
}

#[test]
fn xsl_attribute_namespace_generates_prefix_for_unprefixed_name() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:attribute name="a" namespace="urn:x">v</xsl:attribute></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out xmlns:ns0="urn:x" ns0:a="v"></out>"#
    );
}

#[test]
fn xpath_namespaces_come_from_expression_owner() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/" xmlns:p="urn"><out><xsl:value-of select="/p:root"/></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, r#"<p:root xmlns:p="urn">ok</p:root>"#),
        "<out xmlns:p=\"urn\">ok</out>"
    );
}

#[test]
fn attribute_replacement_retains_element_and_child_namespaces() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for body in [
        r#"<xsl:element name="p:r" namespace="urn:u"><xsl:attribute name="p:a" namespace="urn:u">old</xsl:attribute><xsl:attribute name="q:a" namespace="urn:u">new</xsl:attribute><xsl:element name="p:child" namespace="urn:u"/></xsl:element>"#,
        r#"<outer xmlns:p="urn:u"><p:r><xsl:attribute name="p:a" namespace="urn:u">old</xsl:attribute><xsl:attribute name="q:a" namespace="urn:u">new</xsl:attribute><p:child/></p:r></outer>"#,
        r#"<out><xsl:attribute name="p:a" namespace="urn:u">old</xsl:attribute><xsl:attribute name="q:a" namespace="urn:u">new</xsl:attribute><xsl:element name="p:child" namespace="urn:u"/></out>"#,
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/">{body}</xsl:template>"#
        )))
        .unwrap();
        let xml = checked_output(&sheet, &source);
        let parsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let child = parsed
            .cursor_descendants(parsed.root_handle().as_node())
            .find(|&n| parsed.local_name(n) == Some("child"))
            .unwrap();
        assert_eq!(parsed.namespace_uri(child), Some("urn:u"), "{xml}");
        let parent = parsed.cursor_parent(child).unwrap();
        let attrs: Vec<_> = parsed.cursor_attributes(parent).collect();
        assert_eq!(attrs.len(), 1, "{xml}");
        assert_eq!(parsed.namespace_uri(attrs[0]), Some("urn:u"));
        assert_eq!(parsed.node_text(attrs[0]).as_deref(), Some("new"));
        if parsed.local_name(parent) == Some("r") {
            assert_eq!(parsed.namespace_uri(parent), Some("urn:u"));
        }
    }
}

#[test]
fn xsl_element_attribute_namespace_and_prefix_edges() {
    let out = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><out xmlns="urn:default">
                    <xsl:element name="p:made" xmlns:p="urn:p">ok</xsl:element>
                    <xsl:element name="u:explicit" namespace="urn:explicit">explicit</xsl:element>
                    <xsl:element name="empty" namespace="">none</xsl:element>
                    <xsl:element name="holder" namespace="urn:holder">
                        <xsl:attribute name="a" namespace="">plain</xsl:attribute>
                        <xsl:attribute name="q:b" xmlns:q="urn:q">bound</xsl:attribute>
                    </xsl:element>
                    <xsl:element name="p:same" namespace="urn:same">
                        <xsl:attribute name="p:a" namespace="urn:same">same</xsl:attribute>
                    </xsl:element>
                </out></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(out.contains(r"<p:made>ok</p:made>"), "{out}");
    assert!(
        out.contains(r#"<u:explicit xmlns:u="urn:explicit">explicit</u:explicit>"#),
        "{out}"
    );
    assert!(out.contains(r#"<empty xmlns="">none</empty>"#), "{out}");
    assert!(out.contains(r#" a="plain""#), "{out}");
    assert!(out.contains(r#"q:b="bound""#), "{out}");
    assert!(out.contains(r#"p:a="same""#), "{out}");
}

#[test]
fn xsl_element_prefixed_name_with_null_namespace() {
    let out = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}<xsl:template match="/"><out xmlns="urn:d"><xsl:element name="p:x" namespace="">t</xsl:element><xsl:element name="h" namespace="urn:h"><xsl:attribute name="q:a" namespace="">v</xsl:attribute></xsl:element></out></xsl:template></xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(!out.contains(r#"xmlns:p="""#), "{out}");
    assert!(!out.contains(r#"xmlns:q="""#), "{out}");
}

#[test]
fn xml11_prefix_undeclaration_leaves_computed_names_unbound() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // XML 1.1 lets xmlns:p="" undeclare p, so a computed p: name has an unbound prefix (§7.1.2,
    // §7.1.3). The element and the attribute are not created, and no xmlns:p="" is written.
    let sheet = format!(
        r#"<?xml version="1.1"?><xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:p="urn:p"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:attribute name="p:a" xmlns:p="">v</xsl:attribute><xsl:element name="p:e" xmlns:p="">t</xsl:element><xsl:element name="p:kept">k</xsl:element></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out xmlns:p="urn:p">t<p:kept>k</p:kept></out>"#
    );
}

#[test]
fn xml11_source_prefix_undeclaration_is_not_a_namespace_node() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // XPath 1.0 §5.4 gives an element no namespace node for an undeclared prefix, so copy-of
    // writes no xmlns:p="" and the namespace axis holds only xml.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="//i"/><xsl:for-each select="//i/namespace::*"><xsl:value-of select="name()"/>;</xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let source = r#"<?xml version="1.1"?><doc xmlns:p="urn:p"><i xmlns:p=""/></doc>"#;
    assert_eq!(xslt(&sheet, source), "<out><i></i>xml;</out>");
}

#[test]
fn cor71_exclude_result_prefixes_resolves_to_uris_in_declaring_scope() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // Prefix `p` is excluded on <xsl:stylesheet> while bound to urn:excluded, then rebound to
    // urn:kept on an inner literal result element: urn:excluded is excluded, urn:kept stays.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:p="urn:excluded" exclude-result-prefixes="p">
             <xsl:output omit-xml-declaration="yes"/>
             <xsl:template match="/"><outer><inner xmlns:p="urn:kept"/></outer></xsl:template>
           </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert_eq!(out, r#"<outer><inner xmlns:p="urn:kept"></inner></outer>"#);
}
