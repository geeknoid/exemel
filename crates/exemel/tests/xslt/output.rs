//! Tests for `xsl:output` and the `xml` and `text` output methods.

#![expect(clippy::unwrap_used, reason = "test code")]

use exemel::dom::Document;

use crate::support::{HEADER, checked_output, compile, strip_default_decl, transform_str, xslt};
use crate::xslt_collected::CollectTransform as _;
use exemel::stream::adapters::StringEventReader;

#[test]
#[expect(clippy::panic, reason = "unexpected effects fail the text fixture")]
fn text_producers_preserve_unicode_and_escaping_across_the_inline_limit() {
    use exemel::stream::adapters::StringEventReader;
    use exemel::xslt::{TransformationItem, TransformationOptions};
    use std::num::NonZeroUsize;

    for length in [511usize, 512, 513, 515, 1025] {
        let value = "x".repeat(length - 4) + "λ&>";
        assert_eq!(value.len(), length);
        let escaped = value.replace('&', "&amp;").replace('>', "&gt;");
        let source = Document::parse(StringEventReader::from_str(&format!(
            "<r><n>{escaped}</n></r>"
        )))
        .unwrap();
        for body in [
            escaped.clone(),
            format!("<xsl:text>{escaped}</xsl:text>"),
            "<xsl:value-of select='.'/>".into(),
            "<xsl:copy-of select='text()'/>".into(),
        ] {
            let text = format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
                 <xsl:output method='text'/><xsl:template match='/'>\
                 <xsl:for-each select='r/n'>{body}</xsl:for-each>\
                 </xsl:template></xsl:stylesheet>"
            );
            let sheet = compile(&text).unwrap();
            for chunk_size in [64, 65536] {
                let memory = bytesbuf::mem::GlobalPool::new();
                let options = TransformationOptions::new()
                    .with_output_chunk_size(NonZeroUsize::new(chunk_size).unwrap());
                let mut output = Vec::new();
                for item in sheet.transform_with_options(&source, options, &memory) {
                    let TransformationItem::Output(mut bytes) = item.unwrap() else {
                        panic!("unexpected text fixture effect");
                    };
                    bytes.consume_all_slices(|bytes| {
                        assert!(bytes.len() <= chunk_size);
                        output.extend_from_slice(bytes);
                    });
                }
                assert_eq!(String::from_utf8(output).unwrap(), value);
            }
        }
    }
}

#[test]
fn short_cdata_and_captured_fragments_keep_serialized_content() {
    let prefix = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>";
    let cdata = format!(
        "{prefix}<xsl:output omit-xml-declaration='yes' cdata-section-elements='n'/>\
         <xsl:template match='/'><n><xsl:value-of select='/r'/></n>\
         </xsl:template></xsl:stylesheet>"
    );
    assert_eq!(
        xslt(&cdata, "<r>λ]]&gt;&amp;&lt;</r>"),
        "<n><![CDATA[λ]]]]><![CDATA[>&<]]></n>"
    );
    let fragment = format!(
        "{prefix}<xsl:output omit-xml-declaration='yes'/>\
         <xsl:template match='/'><xsl:variable name='fragment'>\
         <out><xsl:text>λ]]&gt;&amp;&lt;</xsl:text></out></xsl:variable>\
         <xsl:copy-of select='$fragment'/></xsl:template></xsl:stylesheet>"
    );
    assert_eq!(xslt(&fragment, "<r/>"), "<out>λ]]&gt;&amp;&lt;</out>");
}

#[test]
fn automatic_output_method_preserves_unescaped_prolog_text() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:text disable-output-escaping="yes">&lt;!--raw--&gt;</xsl:text><out/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<!--raw--><out></out>");
    for (element, expected) in [
        ("<out/>", " \t\n<out></out>"),
        ("<html><br/></html>", " \t\n<html><br></html>"),
    ] {
        let sheet = format!(
            r#"{HEADER}<xsl:template match="/"><xsl:text disable-output-escaping="yes"> &#9;&#10;</xsl:text>{element}</xsl:template></xsl:stylesheet>"#
        );
        assert_eq!(xslt(&sheet, "<doc/>"), expected);
    }
}

#[test]
fn xml_output_escapes_whitespace_in_attributes() {
    // XML serialization must escape tab/newline/CR in attribute values as character references so
    // they survive attribute-value normalization on re-parse; CR is escaped in text too.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:attribute name="a"><xsl:text>x&#9;y&#10;z</xsl:text></xsl:attribute><xsl:text>p&#13;q&#10;r</xsl:text></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<out a=\"x&#9;y&#10;z\">p&#13;q\nr</out>"
    );
}

#[test]
fn xml_output_ignores_doctype_public_without_system() {
    // §16.1: the XML output method emits a doctype only when doctype-system is specified.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" doctype-public="-//x//EN"/>
        <xsl:template match="/"><out/></xsl:template>
        </xsl:stylesheet>"#;
    let out = transform_str(sheet, "<doc/>").unwrap();
    assert!(
        !out.contains("DOCTYPE"),
        "XML must not emit a doctype without doctype-system: {out}"
    );
}

#[test]
fn methods_cdata_html_text_and_disable_escaping() {
    let xml_sheet = format!(
        r#"{HEADER}<xsl:output omit-xml-declaration="no" encoding="UTF-8" doctype-system="x.dtd" cdata-section-elements="script"/><xsl:template match="/"><script><xsl:text>if (a &lt; b) {{}}</xsl:text></script></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&xml_sheet, "<doc/>"),
        r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE script SYSTEM "x.dtd"><script><![CDATA[if (a < b) {}]]></script>"#
    );

    let html_sheet = format!(
        r#"{HEADER}<xsl:output method="html"/><xsl:template match="/"><html><body><br/><input checked="checked"/><script>if (a &lt; b) {{}}</script></body></html></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&html_sheet, "<doc/>"),
        "<html><body><br><input checked><script>if (a < b) {}</script></body></html>"
    );

    let text_sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/"><xsl:text disable-output-escaping="yes">&lt;raw&gt;</xsl:text><xsl:value-of select="/doc/a" disable-output-escaping="yes"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&text_sheet, "<doc><a>&lt;ok&gt;</a></doc>"),
        "<raw><ok>"
    );
}

#[test]
fn indent_produces_pretty_tree() {
    let sheet = format!(
        r#"{HEADER}<xsl:output indent="yes"/><xsl:template match="/"><a><b>t</b><c/></a></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    assert!(
        out.contains('\n'),
        "indented output should contain newlines: {out:?}"
    );
    assert!(out.contains("<b>t</b>"), "{out:?}");
}

#[test]
fn cdata_section_splits_embedded_terminator() {
    let sheet = format!(
        r#"{HEADER}<xsl:output cdata-section-elements="data"/><xsl:template match="/"><data><xsl:text>a]]&gt;b</xsl:text></data></xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc/>");
    // The `]]>` terminator inside CDATA must be split across two sections.
    assert!(out.contains("<![CDATA[a]]]]><![CDATA[>b]]>"), "{out}");
}

#[test]
fn text_output_method_strips_markup() {
    let sheet = format!(
        r#"{HEADER}<xsl:output method="text"/><xsl:template match="/">before<wrap><inner/></wrap><xsl:comment>c</xsl:comment><xsl:processing-instruction name="pi">d</xsl:processing-instruction>after</xsl:template></xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    // The text method emits only character data, discarding element/comment/PI markup.
    assert!(out.contains("before") && out.contains("after"), "{out}");
    assert!(!out.contains("<wrap>") && !out.contains("<!--"), "{out}");
}

#[test]
fn xml_output_default_includes_declaration() {
    let sheet =
        format!(r#"{HEADER}<xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#);
    assert!(
        transform_str(&sheet, "<doc/>")
            .unwrap()
            .starts_with(r#"<?xml version="1.0"?>"#)
    );
}

#[test]
fn custom_output_method_and_empty_number_format() {
    // A prefixed-QName (extension) output method is accepted (§16: not a static error).
    let custom = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:v="urn:v"><xsl:output method="v:custom"/><xsl:template match="/"><out>x</out></xsl:template></xsl:stylesheet>"#;
    assert_eq!(
        transform_str(custom, "<r/>").unwrap(),
        "<?xml version=\"1.0\"?><out xmlns:v=\"urn:v\">x</out>"
    );

    // A number format string with no format tokens falls back to the default "1" token.
    let empty = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//i"><xsl:number level="multiple" count="i" format="-"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&empty, "<d><i/></d>"), "<out>-1-</out>");
}

#[test]
fn copy_of_element_applies_output_cdata_section_elements() {
    // Output settings apply to copied subtrees.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output cdata-section-elements="note"/>
      <xsl:template match="/"><out><xsl:copy-of select="/doc/note"/></out></xsl:template>
    </xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc><note>a &lt; b</note></doc>");
    assert_eq!(out, "<out><note><![CDATA[a < b]]></note></out>");
}

#[test]
fn disable_output_escaping_survives_rtf_copy_of_but_not_string_value() {
    // §16.4: d-o-e text captured in a variable/RTF is emitted raw when the fragment is copied
    // (xsl:copy-of), but escaped when the RTF is taken as a string (xsl:value-of) — the latter
    // being the error case the spec recovers from by ignoring d-o-e. The intent survives the RTF
    // serialize/re-parse round-trip via a private marker text node.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:variable name="v"><xsl:text disable-output-escaping="yes">&lt;b&gt;&amp;</xsl:text></xsl:variable>
        <xsl:template match="/"><r><copy><xsl:copy-of select="$v"/></copy><str><xsl:value-of select="$v"/></str></r></xsl:template>
        </xsl:stylesheet>"#;
    // copy-of emits raw `<b>&`; value-of escapes to `&lt;b&gt;&amp;`.
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<r><copy><b>&</copy><str>&lt;b&gt;&amp;</str></r>"
    );
}

#[test]
fn literal_element_named_like_the_private_doe_marker_is_copied_normally() {
    // A user element sharing the marker's local name remains ordinary markup.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:variable name="v"><__xslt_doe>&lt;b&gt;&amp;</__xslt_doe></xsl:variable>
        <xsl:template match="/"><r><xsl:copy-of select="$v"/></r></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<r><__xslt_doe>&lt;b&gt;&amp;</__xslt_doe></r>"
    );
}

#[test]
fn standalone_declarations_require_a_document_result() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for value in ["yes", "no"] {
        let make = |body: &str, method: &str, omit: &str| {
            format!(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output standalone="{value}" method="{method}" omit-xml-declaration="{omit}"/><xsl:template match="/">{body}</xsl:template></xsl:stylesheet>"#
            )
        };
        let sheet = compile(make("<out/>", "xml", "no")).unwrap();
        assert_eq!(
            checked_output(&sheet, &source),
            format!(r#"<?xml version="1.0" standalone="{value}"?><out></out>"#)
        );
        for body in ["<out/><out/>", "<out/>text", ""] {
            let sheet = compile(make(body, "xml", "no")).unwrap();
            let error = sheet.collect_transform(&source).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("standalone declaration requires an XML document"),
                "{error}"
            );
        }
        let sheet = compile(make("<out/><out/>", "xml", "yes")).unwrap();
        assert_eq!(checked_output(&sheet, &source), "<out></out><out></out>");
        let sheet = compile(make("<out/>text", "text", "no")).unwrap();
        assert_eq!(checked_output(&sheet, &source), "text");
    }
}

#[test]
fn streamed_cdata_preserves_multibyte_and_terminator_across_chunks() {
    let text = format!("{}]]>🦀{}", "a".repeat(510), "b".repeat(520));
    let header = crate::support::HEADER;
    let sheet = format!(
        r#"{header}<xsl:output cdata-section-elements="data"/>
        <xsl:template match="/"><data><xsl:value-of select="/r"/></data></xsl:template>
        </xsl:stylesheet>"#
    );
    let source = text.replace("]]>", "]]&gt;");
    let output = strip_default_decl(transform_str(sheet, format!("<r>{source}</r>")).unwrap());
    let escaped = text.replace("]]>", "]]]]><![CDATA[>");
    assert_eq!(output, format!("<data><![CDATA[{escaped}]]></data>"));
}

#[test]
fn streamed_comment_and_pi_preserve_unicode_across_chunk_boundaries() {
    let comment = format!("{}🦀{}-x", "a".repeat(511), "b".repeat(520));
    let target = format!("p{}é{}", "a".repeat(510), "z".repeat(6));
    let data = format!("{}🦀{}?&gt;ok", "d".repeat(511), "e".repeat(520));
    let header = crate::support::HEADER;
    let sheet = format!(
        r#"{header}<xsl:template match="/"><out>
        <xsl:comment>{comment}</xsl:comment>
        <xsl:processing-instruction name="{target}">{data}</xsl:processing-instruction>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let output = strip_default_decl(transform_str(sheet, "<r/>").unwrap());
    let data = data.replace("&gt;", ">").replace("?>", "? >");
    assert_eq!(
        output,
        format!("<out><!--{comment}--><?{target} {data}?></out>")
    );
}

#[test]
fn cor75_cdata_section_elements_match_by_expanded_name() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:a="urn:cdata">
             <xsl:output method="xml" omit-xml-declaration="yes" cdata-section-elements="a:code"/>
             <xsl:template match="/">
               <out>
                 <b:code xmlns:b="urn:cdata">1&lt;2</b:code>
                 <a:code xmlns:a="urn:other">3&lt;4</a:code>
               </out>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let out = transform_str(&sheet, "<r/>").unwrap();
    assert!(
        out.contains(r#"<b:code xmlns:b="urn:cdata"><![CDATA[1<2]]></b:code>"#),
        "cross-prefix same-URI element must serialize as CDATA: {out}"
    );
    assert!(
        out.contains(r#"<a:code xmlns:a="urn:other">3&lt;4</a:code>"#),
        "same-prefix different-URI element must NOT serialize as CDATA: {out}"
    );
}

#[test]
fn output_encoding_and_media_type_parameters_are_validated() {
    let header = crate::support::HEADER;
    let valid = compile(format!(
        r#"{header}<xsl:output method="html" media-type="text/html; charset=utf-8; version=5"/>
        <xsl:template match="/"><html/></xsl:template></xsl:stylesheet>"#
    ))
    .unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert!(checked_output(&valid, &source).contains("<html></html>"));

    for (attrs, expected) in [
        (r#"encoding="""#, "xsl:output encoding"),
        (
            r#"media-type="text/html; missing-equals""#,
            "xsl:output media-type",
        ),
        (
            r#"media-type="text/html; charset=""#,
            "xsl:output media-type",
        ),
        (r#"media-type="text/html; =utf-8""#, "xsl:output media-type"),
    ] {
        let sheet = format!(
            r#"{header}<xsl:output {attrs}/><xsl:template match="/"><r/></xsl:template></xsl:stylesheet>"#
        );
        let error = compile(&sheet).unwrap_err();
        assert!(error.to_string().contains(expected), "{attrs}: {error}");
    }
}
