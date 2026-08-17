//! Tests for template rules, modes, named templates and built-in templates.

#![expect(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{
    HEADER, P_NAMESPACE_HEADER, checked_output, compile, transform_str,
    transform_str_with_documents, xml_output_stylesheet, xslt,
};
use crate::xslt_collected::CollectTransform as _;
use exemel::Error;
use exemel::Position;
use exemel::stream::adapters::StringEventReader;

#[test]
fn apply_templates_and_modes() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><r><xsl:apply-templates select="/doc/*"/></r></xsl:template>
        <xsl:template match="a"><A><xsl:value-of select="."/></A></xsl:template>
        <xsl:template match="b"><B><xsl:value-of select="."/></B></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc><a>1</a><b>2</b></doc>");
    assert_eq!(out, "<r><A>1</A><B>2</B></r>");
}

#[test]
fn apply_templates_without_mode_uses_default_mode() {
    // A mode-less xsl:apply-templates inside a moded template selects default-mode
    // templates, not templates in the current mode.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:apply-templates select="/r/a" mode="m"/></out></xsl:template>
        <xsl:template match="a" mode="m"><moded><xsl:apply-templates select="b"/></moded></xsl:template>
        <xsl:template match="b" mode="m"><wrong/></xsl:template>
        <xsl:template match="b"><right/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><a><b/></a></r>"),
        "<out><moded><right></right></moded></out>"
    );
}

#[test]
fn call_template_with_param() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:call-template name="greet"><xsl:with-param name="who" select="/doc/name"/></xsl:call-template></xsl:template>
        <xsl:template name="greet"><xsl:param name="who"/><g><xsl:value-of select="$who"/></g></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<doc><name>Bob</name></doc>");
    assert_eq!(out, "<g>Bob</g>");
}

#[test]
fn duplicate_named_template_same_precedence_is_error() {
    // §6: two templates with the same name at the same import precedence is an error.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template name="t" match="a"><a/></xsl:template>
        <xsl:template name="t" match="b"><b/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "duplicate xsl:template name at the same import precedence",
        "",
    );
}

#[test]
fn match_pattern_that_selects_no_node_set_is_an_error() {
    // §5.2: `a or b` is an expression, not a pattern. Anchored as `//a or b`, it yields a boolean,
    // so the transformation reports it instead of silently matching nothing.
    for pattern in ["a or b", "a = 'x'"] {
        let sheet = format!(
            r#"{HEADER}<xsl:template match="{pattern}">matched</xsl:template></xsl:stylesheet>"#
        );
        assert_error(
            transform_str(&sheet, "<a>x</a>"),
            ErrorCategory::InvalidInput,
            "match pattern must select a node-set",
            pattern,
        );
    }
}

#[test]
fn named_template_and_attribute_set_references_match_by_expanded_name() {
    // XSLT 1.0 §6 / §7.1.4: named templates and attribute sets are matched by expanded QName, so a
    // reference through a different prefix bound to the same namespace resolves.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:a="urn:x" xmlns:b="urn:x">
        <xsl:attribute-set name="a:s"><xsl:attribute name="c">black</xsl:attribute></xsl:attribute-set>
        <xsl:template match="/"><out xsl:use-attribute-sets="b:s"><xsl:call-template name="b:t"/></out></xsl:template>
        <xsl:template name="a:t">hit</xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        r#"<out xmlns:a="urn:x" xmlns:b="urn:x" c="black">hit</out>"#
    );
}

#[test]
fn modes_and_built_in_templates() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><r><xsl:apply-templates select="/doc/a" mode="special"/></r></xsl:template>
        <xsl:template match="a" mode="other"><wrong/></xsl:template>
        <xsl:template match="a" mode="special"><ok><xsl:apply-templates/></ok></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc><a>txt</a></doc>"), "<r><ok>txt</ok></r>");

    let empty_sheet = format!("{HEADER}</xsl:stylesheet>");
    assert_eq!(xslt(&empty_sheet, "<doc><!--skip--><a>T</a></doc>"), "T");
}

#[test]
fn call_template_with_params_and_element_namespace() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out>
        <xsl:call-template name="greet"><xsl:with-param name="who" select="'world'"/></xsl:call-template>
        <xsl:element name="p:e" namespace="urn:p"><xsl:attribute name="a">v</xsl:attribute>x</xsl:element>
        </out></xsl:template>
        <xsl:template name="greet"><xsl:param name="who">nobody</xsl:param><g>hi <xsl:value-of select="$who"/></g></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<d/>");
    assert!(out.contains("<g>hi world</g>"), "{out}");
    assert!(
        out.contains(r#"<p:e xmlns:p="urn:p" a="v">x</p:e>"#),
        "{out}"
    );
}

#[test]
fn template_sort_document_and_numbering_internal_edges() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "present.xml").then(|| "<data><i>z</i></data>".to_string())
    };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}
        <xsl:output method="html"/>
        <xsl:template match="/"><html><body>
            <?ignored pi?>
            <!-- ignored comment -->
            <xsl:for-each select="/r/i">
                <xsl:sort select="format-number(position(), '0')" order="descending"/>
                <xsl:value-of select="@id"/>
            </xsl:for-each>
            <xsl:for-each select="document('')">self</xsl:for-each>
            <xsl:for-each select="document('absent.xml')/x">missing</xsl:for-each>
            <xsl:for-each select="document('present.xml')/data/i"><xsl:value-of select="."/></xsl:for-each>
            <xsl:element name="br"/>
            <nums><xsl:apply-templates select="/r/text()|/r/comment()"/></nums>
            <xsl:apply-templates select="/r/e"/>
        </body></html></xsl:template>
        <xsl:template match="text()"><xsl:number/>;</xsl:template>
        <xsl:template match="comment()"><xsl:number/>;</xsl:template>
        <xsl:template match="e"/>
        </xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &sheet,
        r#"<r>a<i id="1"/>b<i id="2"/><!--c--><e/></r>"#,
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap()
    .into_output();
    assert!(out.contains("<body>21selfz"), "{out}");
    assert!(out.contains('z'), "{out}");
    assert!(out.contains("<br>") && !out.contains("</br>"), "{out}");
    assert!(out.contains("<nums>1;2;1;</nums>"), "{out}");
}

#[test]
fn selection_and_current_template_rule_errors_are_reported() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for instruction in ["for-each", "apply-templates"] {
        for select in ["1", "'text'", "true()"] {
            let sheet = compile(xml_output_stylesheet(&format!(
                r#"<xsl:template match="/"><xsl:{instruction} select="{select}"/></xsl:template>"#
            )))
            .unwrap();
            let error = sheet.collect_transform(&source).unwrap_err();
            assert!(error.to_string().contains("node-set"), "{error}");
        }
    }
    for body in [
        r#"<xsl:for-each select="."><xsl:apply-imports/></xsl:for-each>"#,
        r#"<xsl:for-each select="."><xsl:call-template name="indirect"/></xsl:for-each>"#,
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/">{body}</xsl:template><xsl:template name="indirect"><xsl:apply-imports/></xsl:template>"#
        )))
        .unwrap();
        let error = sheet.collect_transform(&source).unwrap_err();
        assert!(
            error.to_string().contains("current template rule"),
            "{error}"
        );
    }
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><xsl:for-each select="r"/><xsl:apply-imports/></xsl:template>"#,
    ))
    .unwrap();
    assert_eq!(checked_output(&sheet, &source), "");
}

#[test]
fn built_in_text_template_serializes_unmatched_text_nodes() {
    let output = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}<xsl:output method="text"/>
                <xsl:template match="/"><xsl:apply-templates select="/r/text()"/></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r>before<child/>after</r>",
    )
    .unwrap();
    assert_eq!(output, "beforeafter");
}

#[test]
fn transform_dispatch_edges_are_observable() {
    let built_in_positions = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><out><xsl:apply-templates select="/r"/></out></xsl:template>
                <xsl:template match="text()"><xsl:value-of select="position()"/>:<xsl:value-of select="."/>,</xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r>a<b/>c</r>",
    )
    .unwrap();
    assert!(
        built_in_positions.contains("1:a,3:c,"),
        "{built_in_positions}"
    );

    let element_and_attribute_recovery = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><out>
                <xsl:element name="p:e" namespace="">x</xsl:element>
                <xsl:element name="p:made" xmlns:p="urn:p">y</xsl:element>
                <xsl:element name="bad:name"><xsl:attribute name="a">ignored</xsl:attribute>z</xsl:element>
                <e><xsl:attribute name="q:a">ignored</xsl:attribute><xsl:attribute name="xml:lang">en</xsl:attribute></e>
                </out></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(
        element_and_attribute_recovery.contains("<e>x</e>"),
        "{element_and_attribute_recovery}"
    );
    assert!(
        element_and_attribute_recovery.contains("<p:made>y</p:made>"),
        "{element_and_attribute_recovery}"
    );
    assert!(
        element_and_attribute_recovery.contains('z'),
        "{element_and_attribute_recovery}"
    );
    assert!(
        !element_and_attribute_recovery.contains("ignored"),
        "{element_and_attribute_recovery}"
    );
    assert!(
        element_and_attribute_recovery.contains(r#"<e xml:lang="en"></e>"#),
        "{element_and_attribute_recovery}"
    );
}

const DISPATCH_LIST: &str = r#"<list><item>a</item><item k="v">b</item><item>c</item></list>"#;

/// The origins of the `item` elements that a dispatch cell applies templates to: a name, top-level
/// declarations, and the body of the named template that applies them.
fn dispatch_origins() -> [(&'static str, String, String); 5] {
    let fragment = format!(r#"<xsl:variable name="fragment">{DISPATCH_LIST}</xsl:variable>"#);
    let apply_fragment = r#"<xsl:apply-templates select="exsl:node-set($fragment)/list/item"/>"#;
    [
        (
            "source",
            String::new(),
            r#"<xsl:apply-templates select="/list/item"/>"#.into(),
        ),
        (
            "global document()",
            r#"<xsl:variable name="loaded" select="document('lookup.xml')"/>"#.into(),
            r#"<xsl:apply-templates select="$loaded/list/item"/>"#.into(),
        ),
        (
            "template document()",
            String::new(),
            r#"<xsl:apply-templates select="document('lookup.xml')/list/item"/>"#.into(),
        ),
        (
            "local fragment",
            String::new(),
            format!("{fragment}{apply_fragment}"),
        ),
        ("global fragment", fragment, apply_fragment.into()),
    ]
}

/// The template sets that shape the template index, each with the output it gives for the list.
fn dispatch_template_sets() -> [(&'static str, String, &'static str); 4] {
    let item = r#"<xsl:template match="item"><i><xsl:value-of select="."/></i></xsl:template>"#;
    let plain = "<i>a</i><i>b</i><i>c</i>";
    let mut fillers = String::new();
    for i in 0..6 {
        write!(
            fillers,
            r#"<xsl:template match="filler{i}"><filler/></xsl:template>"#
        )
        .unwrap();
    }
    let mut other_modes = String::new();
    for i in 1..8 {
        write!(
            other_modes,
            r#"<xsl:template match="item" mode="m{i}"><m/></xsl:template>"#
        )
        .unwrap();
    }
    [
        ("two templates", item.into(), plain),
        ("identical name tail", format!("{item}{other_modes}"), plain),
        (
            "mixed simple patterns",
            format!(
                r#"{item}<xsl:template match="item[@k='v']"><k><xsl:value-of select="."/></k></xsl:template>{fillers}"#
            ),
            "<i>a</i><k>b</k><i>c</i>",
        ),
        (
            "general patterns",
            r#"<xsl:template match="list/item"><i><xsl:value-of select="."/></i></xsl:template><xsl:template match="item[2]" priority="1"><second><xsl:value-of select="."/></second></xsl:template>"#
                .into(),
            "<i>a</i><second>b</second><i>c</i>",
        ),
    ]
}

#[test]
fn dispatch_agrees_across_node_origins_template_sets_and_call_sites() {
    let call_sites = [
        ("template body", "", r#"<xsl:call-template name="run"/>"#),
        (
            "global variable body",
            r#"<xsl:variable name="result"><xsl:call-template name="run"/></xsl:variable>"#,
            r#"<xsl:copy-of select="$result"/>"#,
        ),
    ];
    let mut failures = Vec::new();
    for (origin, origin_globals, run) in dispatch_origins() {
        for (set, templates, expected) in dispatch_template_sets() {
            for (call_site, site_globals, out) in call_sites {
                // The root template comes first, so the item templates form the tail of the list.
                let sheet = format!(
                    r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
                    <xsl:output omit-xml-declaration="yes"/>
                    {origin_globals}{site_globals}
                    <xsl:template match="/"><out>{out}</out></xsl:template>
                    <xsl:template name="run">{run}</xsl:template>
                    {templates}
                    </xsl:stylesheet>"#
                );
                let output = transform_str_with_documents(
                    &sheet,
                    DISPATCH_LIST,
                    &StylesheetOptions::default(),
                    &TransformationOptions::default(),
                    &|uri| {
                        uri.ends_with("lookup.xml")
                            .then(|| DISPATCH_LIST.to_string())
                    },
                )
                .map(crate::xslt_collected::CollectedResult::into_output);
                let expected = format!("<out>{expected}</out>");
                if output.as_ref().ok() != Some(&expected) {
                    failures.push(format!("{origin} × {set} × {call_site}: {output:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn built_in_rule_copies_long_text_and_attribute_values() {
    let long = "x".repeat(600);
    let sheet = xml_output_stylesheet(
        r#"<xsl:template match="/"><xsl:apply-templates select="r/@a | r/text()"/></xsl:template>"#,
    );
    assert_eq!(
        xslt(&sheet, &format!("<r a='{long}'>{long}y</r>")),
        format!("{long}{long}y")
    );
}

#[test]
fn identical_name_tail_indexing_reports_every_work_meter_failure() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let [_, (_, templates, expected), ..] = dispatch_template_sets();
    let sheet = compile(format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="list/item"/></out></xsl:template>
        {templates}
        </xsl:stylesheet>"#
    ))
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(DISPATCH_LIST)).unwrap();
    for allowed in 0.. {
        let calls = AtomicUsize::new(0);
        let meter = |_units| {
            if calls.fetch_add(1, Ordering::Relaxed) < allowed {
                Ok(())
            } else {
                Err(Error::depth_limit_exceeded(Position::START)
                    .with_context("meter stopped transform"))
            }
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        match sheet.collect_transform_with_options(&source, &options) {
            Ok(result) => {
                assert_eq!(result.output(), format!("<out>{expected}</out>"));
                break;
            }
            Err(error) => {
                assert!(
                    error.to_string().contains("meter stopped transform"),
                    "{error}"
                );
                assert!(calls.load(Ordering::Relaxed) > allowed);
            }
        }
    }
}

#[test]
fn prefixed_name_tests_exceeding_inline_cache_width_still_match() {
    let sheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
             <xsl:output method="text"/>
             <xsl:template match="/"><xsl:value-of select="count(/r/p:very_long_element_local_name)"/></xsl:template>
           </xsl:stylesheet>"#,
    )
    .unwrap();
    let source = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><p:very_long_element_local_name/><p:very_long_element_local_name/></r>"#,
    ))
    .unwrap();
    assert_eq!(sheet.collect_transform(&source).unwrap().output(), "2");
}
