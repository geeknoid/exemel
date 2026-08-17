//! Tests for the `html` output method.

#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::dom::Document;

use crate::support::{HEADER, checked_output, compile, transform_str, xml_output_stylesheet, xslt};
use exemel::stream::adapters::StringEventReader;

#[test]
fn cdata_section_elements_apply_only_to_xml_output() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="$METHOD" omit-xml-declaration="yes" cdata-section-elements="p"/><xsl:template match="/"><root><p>&lt;&amp;</p></root></xsl:template></xsl:stylesheet>"#;
    assert_eq!(
        xslt(&sheet.replace("$METHOD", "html"), "<doc/>"),
        "<root><p>&lt;&amp;</p></root>"
    );
    assert_eq!(
        xslt(&sheet.replace("$METHOD", "xml"), "<doc/>"),
        "<root><p><![CDATA[<&]]></p></root>"
    );
}

#[test]
fn html_method_terminates_pi_with_gt() {
    // §16.2: the HTML output method terminates a processing instruction with `>`, not `?>`.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:template match="/"><html><xsl:processing-instruction name="pi">data</xsl:processing-instruction></html></xsl:template></xsl:stylesheet>"#;
    assert!(
        xslt(sheet, "<doc/>").contains("<?pi data>"),
        "{}",
        xslt(sheet, "<doc/>")
    );
}

#[test]
fn html_method_keeps_carriage_returns_literal_in_html_elements() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:template match="/"><html><p><xsl:value-of select="p"/></p></html></xsl:template></xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<p>a&#13;b</p>"), "<html><p>a\rb</p></html>");
}

#[test]
fn html_method_comment_and_pi_data_cannot_close_markup_early() {
    for (data, comment) in [
        ("&gt;&lt;b&gt;", "<!-- ><b>-->"),
        ("-&gt;&lt;b&gt;", "<!-- -><b>-->"),
        ("a&gt;b", "<!--a>b-->"),
    ] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:template match="/"><html><xsl:comment>{data}</xsl:comment></html></xsl:template></xsl:stylesheet>"#
        );
        let out = xslt(&sheet, "<doc/>");
        assert_eq!(out, format!("<html>{comment}</html>"), "{data}");
    }
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:template match="/"><html><xsl:processing-instruction name="p">a?&gt;b</xsl:processing-instruction><xsl:processing-instruction name="q">&gt;x</xsl:processing-instruction></html></xsl:template></xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<doc/>"), "<html><?p a?&gt;b><?q &gt;x></html>");
    // Without `xsl:output`, markup before the document element is buffered until the method is
    // known and then replayed through the non-streaming writer.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="/"><xsl:comment>&gt;&lt;b&gt;</xsl:comment><xsl:processing-instruction name="p">a&gt;b</xsl:processing-instruction><html/></xsl:template></xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc/>");
    assert!(out.starts_with("<!-- ><b>--><?p a&gt;b><html>"), "{out}");
}

#[test]
fn html_method_attribute_escaping() {
    // §16.2: the HTML output method leaves '<' literal in an attribute value and does not escape a
    // '&' immediately followed by '{'; '&' otherwise and '"' are still escaped.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="html"/><xsl:template match="/"><html><a href="a&lt;b" onclick="f(&amp;{{x}})" q="p&amp;q"/></html></xsl:template></xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc/>");
    assert!(out.contains(r#"href="a<b""#), "{out}");
    assert!(out.contains(r#"onclick="f(&{x})""#), "{out}");
    assert!(out.contains(r#"q="p&amp;q""#), "{out}");
}

#[test]
fn default_output_method_detects_html() {
    // §16: no method + a null-namespace html document element => HTML output method (void <br>,
    // injected META), so <br> has no closing tag.
    let html = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><html><head/><body><br/></body></html></xsl:template>
        </xsl:stylesheet>"#;
    let out = transform_str(html, "<doc/>").unwrap();
    assert!(
        out.contains("<br>") && !out.contains("<br/>") && !out.contains("<br />"),
        "not HTML: {out}"
    );
    assert!(
        out.contains(r#"<META http-equiv="Content-Type""#),
        "no META => not HTML: {out}"
    );

    // A namespaced html element is NOT the HTML document element => XML output (self-closing <br/>).
    let ns = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><html xmlns="urn:x"><br/></html></xsl:template>
        </xsl:stylesheet>"#;
    let out_ns = transform_str(ns, "<doc/>").unwrap();
    assert!(
        !out_ns.contains("<META"),
        "namespaced html must not be HTML method: {out_ns}"
    );

    // A non-html document element => XML output method.
    let xml = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><doc><br/></doc></xsl:template>
        </xsl:stylesheet>"#;
    let out_xml = transform_str(xml, "<doc/>").unwrap();
    assert!(
        !out_xml.contains("<META"),
        "non-html root must be XML method: {out_xml}"
    );
}

#[test]
fn injects_meta_and_honors_doctype() {
    // §16.2: HTML output adds a Content-Type META as HEAD's first child.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="html"/>
        <xsl:template match="/"><html><head><title>t</title></head><body/></html></xsl:template>
        </xsl:stylesheet>"#;
    let out = transform_str(sheet, "<doc/>").unwrap();
    let meta = out.find(r#"<META http-equiv="Content-Type" content="text/html; charset=utf-8">"#);
    let title = out.find("<title>");
    assert!(
        meta.is_some() && meta < title,
        "META not injected as HEAD's first child: {out}"
    );

    // §16.2: HTML emits a doctype when only doctype-public is given (PUBLIC, no SYSTEM).
    let sheet_dt = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="html" doctype-public="-//W3C//DTD HTML 4.0//EN"/>
        <xsl:template match="/"><html/></xsl:template>
        </xsl:stylesheet>"#;
    let out_dt = transform_str(sheet_dt, "<doc/>").unwrap();
    assert!(
        out_dt.contains(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.0//EN">"#),
        "HTML PUBLIC-only doctype missing: {out_dt}"
    );
}

#[test]
fn html_meta_honors_output_media_type() {
    // §16.2: the injected Content-Type META uses xsl:output's media-type (default text/html).
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="html" media-type="text/xhtml"/>
        <xsl:template match="/"><html><head/></html></xsl:template>
        </xsl:stylesheet>"#;
    let out = transform_str(sheet, "<doc/>").unwrap();
    assert!(
        out.contains(r#"content="text/xhtml; charset=utf-8""#),
        "got: {out}"
    );
}

#[test]
fn emits_public_and_system_doctype() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="html" doctype-public="-//W3C//DTD HTML 4.01//EN" doctype-system="http://www.w3.org/TR/html4/strict.dtd"/><xsl:template match="/"><html><body>hi</body></html></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert!(out.contains(r#"<!DOCTYPE html PUBLIC "-//W3C//DTD HTML 4.01//EN" "http://www.w3.org/TR/html4/strict.dtd">"#), "{out}");
}

#[test]
fn boolean_attrs_and_global_var() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:output method="html"/>
        <xsl:variable name="g" select="'G'"/>
        <xsl:template match="/"><html><body>
        <input type="checkbox" checked="checked"/>
        <p><xsl:value-of select="$g"/></p>
        <br/>
        </body></html></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    assert!(out.contains("<input") && out.contains("checked"), "{out}");
    assert!(out.contains("<p>G</p>"), "{out}");
    assert!(out.contains("<br>"), "{out}");
}

#[test]
fn boolean_attribute_and_empty_elements() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="html"/><xsl:template match="/"><html><body>
        <select><option selected="selected">x</option></select>
        <img src="a.png"/>
        <hr/>
        </body></html></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    // A boolean attribute is minimized to its bare name in HTML output.
    assert!(
        out.contains("selected") && !out.contains(r#"selected="selected""#),
        "{out}"
    );
    // Void elements have no end tag.
    assert!(out.contains("<img") && !out.contains("</img>"), "{out}");
    assert!(out.contains("<hr") && !out.contains("</hr>"), "{out}");
}

#[test]
fn html_doctype_names_html_even_for_a_fragment_root() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (attributes, doctype) in [
        (
            "doctype-public=\"urn:public\"",
            "<!DOCTYPE html PUBLIC \"urn:public\">",
        ),
        (
            "doctype-system=\"urn:system\"",
            "<!DOCTYPE html SYSTEM \"urn:system\">",
        ),
        (
            "doctype-public=\"urn:public\" doctype-system=\"urn:system\"",
            "<!DOCTYPE html PUBLIC \"urn:public\" \"urn:system\">",
        ),
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:output method="html" indent="no" {attributes}/><xsl:template match="/"><root/></xsl:template>"#
        ))).unwrap();
        assert_eq!(
            checked_output(&sheet, &source),
            format!("{doctype}<root></root>")
        );
    }
}

#[test]
fn html_indentation_does_not_change_inline_or_preformatted_text() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:output method="html" indent="yes"/><xsl:template match="/"><html><body><span><b>one</b><i>two</i></span><pre><b>raw</b></pre></body></html></xsl:template>"#
    )).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        "<html><body><span><b>one</b><i>two</i></span><pre><b>raw</b></pre></body></html>"
    );
}

#[test]
fn html_namespaces_uri_attributes_and_raw_text_are_respected() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:output method="html" indent="no"/><xsl:template match="/"><html><foreign xmlns="urn:foreign"><head/><br/><script>&lt;&amp;&#13;</script><input disabled="disabled" href="é" a="&#10;"/><br xmlns=""><span>text</span></br><br/></foreign><a href='é&quot;?a=1&amp;b=2' title="é">é</a><script>&lt;&amp;</script><div disabled="disabled"/><input disabled="disabled"/></html></xsl:template>"#
    )).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        "<html><foreign xmlns=\"urn:foreign\"><head></head><br></br><script>&lt;&amp;&#13;</script><input disabled=\"disabled\" href=\"é\" a=\"&#10;\"></input><br xmlns=\"\"><span>text</span><br></br></foreign><a href=\"%C3%A9%22?a=1&amp;b=2\" title=\"é\">é</a><script><&</script><div disabled=\"disabled\"></div><input disabled></html>"
    );
}

#[test]
fn html_uri_attributes_cover_the_html4_pairs() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (element, attribute) in [
        ("a", "href"),
        ("img", "longdesc"),
        ("input", "usemap"),
        ("object", "classid"),
        ("object", "codebase"),
        ("object", "data"),
        ("q", "cite"),
        ("form", "action"),
        ("body", "background"),
        ("applet", "archive"),
        ("iframe", "src"),
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:output method="html" indent="no"/><xsl:template match="/"><{element} {attribute}="日本&amp;é" title="日本&amp;é"/></xsl:template>"#
        ))).unwrap();
        let actual = checked_output(&sheet, &source);
        assert!(
            actual.contains(&format!(r#"{attribute}="%E6%97%A5%E6%9C%AC&amp;%C3%A9""#)),
            "{actual}"
        );
        assert!(actual.contains(r#"title="日本&amp;é""#), "{actual}");
    }
}
