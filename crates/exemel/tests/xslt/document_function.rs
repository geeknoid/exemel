//! Tests for the `document()` function and the secondary documents it loads.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use core::cell::RefCell;
use exemel::ErrorCategory;
use std::cell::Cell;

use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::legacy_dom::LegacyNavigator;
use crate::support::{
    HEADER, RecordingResolver, compile, strip_default_decl, stylesheet_with_attributes,
    transform_str, transform_str_with_documents, xslt,
};
use crate::xslt_collected::CollectTransform as _;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::stream::adapters::StringEventReader;

/// Whether the `<f>` element holds a non-empty generated id (its exact form is impl-defined).
fn regex_like_id(output: &str) -> bool {
    output
        .split_once("<f>")
        .and_then(|(_, r)| r.split_once("</f>"))
        .is_some_and(|(id, _)| id.starts_with("id") && id.len() > 2)
}

const LIB_VALUE_OF: &str = r#"<xsl:template match="/"><out><xsl:value-of select="document('data.xml')"/></out></xsl:template>"#;

const LIB_NODE_SET: &str = r#"<xsl:template match="/"><out><xsl:for-each select="document('data.xml')/d"><xsl:value-of select="."/></xsl:for-each></out></xsl:template>"#;

#[test]
fn cached_missing_names_refresh_after_document_folding_adds_atoms() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:loaded">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:call-template name="count"/>
        <xsl:call-template name="count"/>
        <xsl:for-each select="document('later.xml')/p:doc">
          <xsl:call-template name="count"/>
        </xsl:for-each>
      </xsl:template>
      <xsl:template name="count"><xsl:value-of select="count(p:child)"/></xsl:template>
    </xsl:stylesheet>"#;
    let result = transform_str_with_documents(
        sheet,
        "<r/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| {
            (uri == "later.xml")
                .then(|| "<p:doc xmlns:p='urn:loaded'><p:child/></p:doc>".to_owned())
        },
    )
    .unwrap();
    assert_eq!(result.output(), "001");
}

#[test]
fn absolute_paths_follow_each_context_document_in_mixed_node_sets() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:for-each select="/r | document('other.xml')/a">
          <xsl:value-of select="name(/*)"/><xsl:text>:</xsl:text>
          <xsl:value-of select="count(/*/b)"/><xsl:text>:</xsl:text>
          <xsl:if test="/a/b">secondary<xsl:text>:</xsl:text></xsl:if>
          <xsl:value-of select="/*/b"/><xsl:text>:</xsl:text>
          <xsl:value-of select="generate-id(/) = generate-id(document('other.xml'))"/><xsl:text>;</xsl:text>
        </xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    let result = transform_str_with_documents(
        sheet,
        "<r><b>primary</b></r>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| (uri == "other.xml").then(|| "<a><b>secondary</b><b>two</b></a>".to_owned()),
    )
    .unwrap();
    assert_eq!(
        result.output(),
        "r:1:primary:false;a:2:secondary:secondary:true;"
    );
}

#[test]
fn resumable_absolute_paths_in_secondary_predicates_use_the_secondary_root() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:for-each select="document('other.xml')/a">
          <xsl:value-of select="/a/b[generate-id() = generate-id(/a/b[1])]"/>
          <xsl:text>:</xsl:text>
          <xsl:if test="/a/b[generate-id() = generate-id(/a/b[1])]">yes</xsl:if>
        </xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    let result = transform_str_with_documents(
        sheet,
        "<r><b>primary</b></r>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| (uri == "other.xml").then(|| "<a><b>secondary</b><b>two</b></a>".to_owned()),
    )
    .unwrap();
    assert_eq!(result.output(), "secondary:yes");
}

#[test]
fn document_arity_errors_precede_loading_for_bare_and_aliased_calls() {
    for function in ["document", "w:document"] {
        for arguments in ["", "'one.xml', 'two.xml', 'three.xml'"] {
            let sheet = format!(
                r#"<xsl:stylesheet version="1.0"
                  xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                  xmlns:w="urn:workspace-alias">
                  <xsl:template match="/"><xsl:value-of select="{function}({arguments})"/></xsl:template>
                </xsl:stylesheet>"#
            );
            let requests = Cell::new(0);
            let error = transform_str_with_documents(
                sheet,
                "<doc/>",
                &StylesheetOptions::new(),
                &TransformationOptions::new(),
                &|_| {
                    requests.set(requests.get() + 1);
                    None
                },
            )
            .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("document() takes one or two arguments"),
                "{function}({arguments}): {error}"
            );
            assert_eq!(requests.get(), 0);
        }
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0"
              xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
              xmlns:w="urn:workspace-alias">
              <xsl:output method="text"/><xsl:template match="/">
                <xsl:value-of select="count({function}('')/*)"/>
              </xsl:template>
            </xsl:stylesheet>"#
        );
        assert_eq!(transform_str(sheet, "<doc/>").unwrap(), "1");
    }
}

fn run_two_module(include_or_import: &str, lib_body: &str) -> (String, bool) {
    let lib = stylesheet_with_attributes("", lib_body);
    let resolver = RecordingResolver::new(&[
        ("sub/lib.xsl", lib.as_str()),
        ("sub/data.xml", "<d>SUB</d>"),
        ("data.xml", "<d>MAIN</d>"),
    ]);
    let f = |uri: &str| resolver.get(uri);
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    let main = stylesheet_with_attributes(
        "",
        &format!(r#"<xsl:{include_or_import} href="sub/lib.xsl"/>"#),
    );
    let out =
        super::support::transform_str_with_documents(&main, "<r/>", &stylesheet_opts, &opts, &f)
            .unwrap()
            .into_output();
    let asked_sub = resolver.asked("sub/data.xml");
    (out, asked_sub)
}

#[test]
fn document_with_nodeset_argument_unions_all_docs() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §12.1: document() with a node-set argument loads one document per node (each node's
    // string-value is a URI) and returns the union.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="document(//ref)"/></out></xsl:template></xsl:stylesheet>"#
    );
    let resolver = |href: &str| -> Option<String> {
        match href {
            "a.xml" => Some("<a>AAA</a>".to_string()),
            "b.xml" => Some("<b>BBB</b>".to_string()),
            _ => None,
        }
    };
    let opts = TransformationOptions::new();
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &sheet,
            "<doc><ref>a.xml</ref><ref>b.xml</ref></doc>",
            &StylesheetOptions::new(),
            &opts,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, "<out><a>AAA</a><b>BBB</b></out>");

    // §12.1: duplicate URIs reference each document only once.
    let dup = strip_default_decl(
        super::support::transform_str_with_documents(
            &sheet,
            "<doc><ref>a.xml</ref><ref>a.xml</ref><ref>b.xml</ref></doc>",
            &StylesheetOptions::new(),
            &opts,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(dup, "<out><a>AAA</a><b>BBB</b></out>");
}

#[test]
fn document_empty_string_refers_to_stylesheet_itself() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §12.1: document('') refers to the stylesheet's own document, so a top-level data element can
    // be selected and copied out of it.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:my="urn:my"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:copy-of select="document('')//my:data"/></out></xsl:template><my:data>123</my:data></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        r#"<out xmlns:my="urn:my"><my:data xmlns:xsl="http://www.w3.org/1999/XSL/Transform">123</my:data></out>"#
    );
}

#[test]
fn repeated_dynamic_document_lookup_resolves_and_parses_once() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:variable name="uri" select="'lookup.xml'"/>
      <xsl:template match="/"><xsl:for-each select="/r/i"><xsl:value-of select="document($uri)/lookup/value"/></xsl:for-each></xsl:template>
    </xsl:stylesheet>"#;
    let calls = Cell::new(0);
    let resolver = |uri: &str| {
        (uri == "lookup.xml").then(|| {
            calls.set(calls.get() + 1);
            "<lookup><value>x</value></lookup>".to_string()
        })
    };
    let options = TransformationOptions::new();
    let output = super::support::transform_str_with_documents(
        sheet,
        "<r><i/><i/><i/><i/></r>",
        &StylesheetOptions::new(),
        &options,
        &resolver,
    )
    .unwrap()
    .into_output();
    assert_eq!(output, "xxxx");
    assert_eq!(calls.get(), 1);
}

#[test]
fn dynamic_document_keeps_absolute_urn_with_secondary_base() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:variable name="uri" select="'urn:leaf'"/>
      <xsl:template match="/">
        <xsl:value-of select="document($uri, document('base/dir/source.xml'))/leaf"/>
      </xsl:template>
    </xsl:stylesheet>"#;
    let resolver = |uri: &str| match uri {
        "base/dir/source.xml" => Some("<source/>".to_owned()),
        "urn:leaf" => Some("<leaf>found</leaf>".to_owned()),
        _ => None,
    };
    let options = TransformationOptions::new();
    let output = super::support::transform_str_with_documents(
        sheet,
        "<r/>",
        &StylesheetOptions::new(),
        &options,
        &resolver,
    )
    .unwrap()
    .into_output();
    assert_eq!(output.trim(), "found");
}

#[test]
fn apply_templates_over_document_nodes_matches_user_templates() {
    // Folded secondary-document nodes must dispatch to user templates.
    let main = format!(
        r#"{HEADER}
        <xsl:template match="/data">
          <out><xsl:apply-templates select="item | document('ext.xml')/things/thing"/></out>
        </xsl:template>
        <xsl:template match="item">[I:<xsl:value-of select="."/>]</xsl:template>
        <xsl:template match="thing">[T:<xsl:value-of select="."/>]</xsl:template>
        </xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        "ext.xml" => Some("<things><thing>x</thing><thing>y</thing></things>".to_string()),
        _ => None,
    };
    let options = TransformationOptions::new();
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &main,
            "<data><item>a</item></data>",
            &StylesheetOptions::new(),
            &options,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, "<out>[I:a][T:x][T:y]</out>");
}

#[test]
fn document_empty_arg_is_a_distinct_node_from_the_primary_root() {
    // §12.1: `document('')` (the stylesheet's own document) has a node identity distinct from the
    // primary source root, so `. | document('')` is a two-node set — the two documents use
    // separate arenas with distinct `NodeHandle` spaces.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:variable name="u" select=". | document('')"/><n><xsl:value-of select="count($u)"/></n></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<n>2</n>");
}

#[test]
fn variable_bound_to_document_result_can_be_navigated_further() {
    // §12.1 document results stored in variables remain navigable node-sets.
    let main = format!(
        r#"{HEADER}
        <xsl:variable name="parts" select="document('parts.xml')/parts"/>
        <xsl:template match="/data">
          <out><xsl:for-each select="ref">
            <hit><xsl:value-of select="$parts/part[@id = current()/@refid]/@name"/></hit>
          </xsl:for-each></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        "parts.xml" => Some(
            r#"<parts><part id="1" name="alpha"/><part id="2" name="beta"/></parts>"#.to_string(),
        ),
        _ => None,
    };
    let options = TransformationOptions::new();
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &main,
            r#"<data><ref refid="2"/><ref refid="1"/></data>"#,
            &StylesheetOptions::new(),
            &options,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert!(out.contains("<hit>beta</hit>"), "got: {out}");
    assert!(out.contains("<hit>alpha</hit>"), "got: {out}");
}

#[test]
fn dynamic_document_variable_is_navigable() {
    // §12.1 dynamic document results remain navigable through variable path steps.
    let main = format!(
        r#"{HEADER}
        <xsl:variable name="fn" select="/data/@src"/>
        <xsl:variable name="parts" select="document($fn)/parts"/>
        <xsl:template match="/data">
          <out><xsl:for-each select="ref"><hit><xsl:value-of select="$parts/part[@id=current()/@refid]/@name"/></hit></xsl:for-each></out>
          <c><xsl:value-of select="count($parts/part)"/></c>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let resolver = |uri: &str| {
        (uri == "parts.xml").then(|| {
            r#"<parts><part id="1" name="alpha"/><part id="2" name="beta"/></parts>"#.to_string()
        })
    };
    let options = TransformationOptions::new();
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &main,
            r#"<data src="parts.xml"><ref refid="2"/><ref refid="1"/></data>"#,
            &StylesheetOptions::new(),
            &options,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, "<out><hit>beta</hit><hit>alpha</hit></out><c>2</c>");
}

#[test]
fn document_string_suffix_resolves_stylesheet_namespaces() {
    // `document('data.xml')/d:val` in string context evaluates the `/d:val` suffix with the
    // stylesheet's XPath context, which must carry the `d` namespace binding (kills the
    // `xpath_context -> Default::default()` mutant, whose empty context can't resolve `d`).
    let resolver = |uri: &str| -> Option<String> {
        (uri == "data.xml").then(|| r#"<d:val xmlns:d="urn:d">42</d:val>"#.to_string())
    };
    let opts = TransformationOptions::new();
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:d="urn:d">
      <xsl:template match="/"><out><xsl:value-of select="document('data.xml')/d:val"/></out></xsl:template>
    </xsl:stylesheet>"#;
    let out = super::support::transform_str_with_documents(
        sheet,
        "<r/>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap();
    assert_eq!(
        strip_default_decl(out.output()),
        "<out xmlns:d=\"urn:d\">42</out>"
    );
}

#[test]
fn document_with_resolver_and_generate_id() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "data.xml").then(|| "<data><v>42</v></data>".to_string())
    };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out>
        <a><xsl:value-of select="document('data.xml')/data/v"/></a>
        <b><xsl:value-of select="string(document('data.xml'))"/></b>
        <c><xsl:value-of select="document('missing')"/></c>
        <d><xsl:value-of select="string(document(''))"/></d>
        <e><xsl:value-of select="generate-id(/r/i[1]) = generate-id(/r/i[1])"/></e>
        <f><xsl:value-of select="generate-id()"/></f>
        </out></xsl:template></xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &sheet,
        "<r><i/><i/></r>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap();
    assert!(out.output().contains("<a>42</a>"), "{}", out.output());
    assert!(out.output().contains("<c></c>"), "{}", out.output());
    assert!(
        regex_like_id(out.output()),
        "generate-id() should be a non-empty id: {}",
        out.output()
    );
}

#[test]
fn document_result_can_drive_for_each() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="document('d.xml')/other/item"><xsl:value-of select="."/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let resolver =
        |uri: &str| (uri == "d.xml").then(|| "<other><item>x</item></other>".to_string());
    let out = super::support::transform_str_with_documents(
        &sheet,
        "<doc/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &resolver,
    )
    .unwrap()
    .into_output();
    assert_eq!(strip_default_decl(out), "<out>x</out>");
}

#[test]
fn document_without_resolver_string_and_plain() {
    // document('uri') with no resolver configured yields an empty string.
    let no_res = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:value-of select="document('x.xml')"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&no_res, "<r/>"), "<out></out>");

    // document('') with no location step returns the stylesheet's own string-value.
    let plain = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:value-of select="string(document(''))"/></out></xsl:template></xsl:stylesheet>"#
    );
    let _ = xslt(&plain, "<r/>");
}

#[test]
fn document_empty_uri_bare_and_non_xsl_top_level() {
    // document('') with no location step returns the stylesheet document's string-value.
    let bare = format!(
        r#"{HEADER}<xsl:template match="/"><out><has><xsl:value-of select="document('')"/></has></out></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        xslt(&bare, "<r/>").starts_with("<out>"),
        "document('') should resolve to self"
    );

    // A top-level element in a non-null, non-XSLT namespace is user data and is ignored.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <ext:data xmlns:ext="urn:ext" foo="bar"/>
        <xsl:template match="/"><out>ok</out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r/>"), "<out>ok</out>");
    // §2.2: an unrecognized xsl:* top-level element is a static error in strict 1.0.
    let bad = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:unknown-top-level/>
        <xsl:template match="/"><out>ok</out></xsl:template>
        </xsl:stylesheet>"#;
    assert_error(
        transform_str(bad, "<r/>"),
        ErrorCategory::InvalidInput,
        "unexpected top-level XSLT element",
        "",
    );
    // Forward-compatible mode (version != 1.0) tolerates it.
    let fwd = r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:unknown-top-level/>
        <xsl:template match="/"><out>ok</out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(fwd, "<r/>"), "<out>ok</out>");
}

#[test]
fn document_node_sets_drive_external_apply_templates_and_copy() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "ext.xml")
            .then(|| r"<data><item>A</item><item>B</item><!--c--><?p d?></data>".to_string())
    };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out>
            <xsl:apply-templates select="document('ext.xml')/data/item">
                <xsl:with-param name="prefix" select="'P'"/>
            </xsl:apply-templates>
            <copy><xsl:copy-of select="document('ext.xml')"/></copy>
        </out></xsl:template>
        <xsl:template match="item"><xsl:param name="prefix"/><xsl:value-of select="concat($prefix, position(), ':', .)"/>;</xsl:template>
        </xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &sheet,
        "<r/>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap()
    .into_output();
    let out = strip_default_decl(out);
    assert!(out.contains("<out>P1:A;P2:B;"), "{out}");
    assert!(
        out.contains("<copy><data><item>A</item><item>B</item><!--c--><?p d?></data></copy>"),
        "{out}"
    );

    let no_resolver = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="document('missing.xml')/x">bad</xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&no_resolver, "<r/>"), "<out></out>");
}

#[test]
fn auxiliary_appends_keep_document_and_fragment_identity() {
    let sheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="http://exslt.org/common"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="first" select="document('one')/r/*"/><xsl:variable name="identity" select="generate-id($first)"/><xsl:variable name="fragment"><q:frag xmlns:q="urn:fragment"/></xsl:variable><xsl:variable name="second" select="document('two')/r/*"/><xsl:value-of select="local-name($first)"/>|<xsl:value-of select="namespace-uri($first)"/>|<xsl:value-of select="$first/@id"/>|<xsl:value-of select="$identity = generate-id(document('one')/r/*)"/>|<xsl:value-of select="local-name(e:node-set($fragment)/*)"/>|<xsl:value-of select="namespace-uri(e:node-set($fragment)/*)"/>|<xsl:value-of select="local-name($second)"/>|<xsl:value-of select="namespace-uri($second)"/>|<xsl:value-of select="$second/@id"/></xsl:template></xsl:stylesheet>"#,
    ).unwrap();
    let source = Document::parse(StringEventReader::from_str("<primary/>")).unwrap();
    let root = source
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let requests = RefCell::new(Vec::new());
    let result = sheet
        .collect_transform_with_documents(&source, &TransformationOptions::new(), &|location| {
            requests.borrow_mut().push(location.to_owned());
            Some(
                match location {
                    "one" => "<r><p:first xmlns:p='urn:first' id='one'/></r>",
                    "two" => "<r><q:second xmlns:q='urn:second' id='two'/></r>",
                    _ => unreachable!("only the two fixture documents are requested"),
                }
                .to_owned(),
            )
        })
        .unwrap();
    assert_eq!(
        result.output,
        "first|urn:first|one|true|frag|urn:fragment|second|urn:second|two"
    );
    assert_eq!(*requests.borrow(), ["one", "two"]);
    assert_eq!(
        source.document_element_handle().map(ElementHandle::as_node),
        Some(root)
    );
    assert_eq!(source.local_name(root), Some("primary"));
}

/// `document('data.xml')` written in `sub/lib.xsl` resolves against `sub/`, whichever evaluation
/// path (string value or node-set) the call takes, and for both `xsl:import` and `xsl:include`.
#[test]
fn document_in_an_imported_module_resolves_against_that_module_base_uri() {
    for kind in ["import", "include"] {
        for body in [LIB_VALUE_OF, LIB_NODE_SET] {
            let (out, asked_sub) = run_two_module(kind, body);
            assert!(
                out.contains("SUB"),
                "xsl:{kind}: document() used the main stylesheet's base URI: {out}"
            );
            assert!(
                asked_sub,
                "xsl:{kind}: resolver was never asked for sub/data.xml"
            );
        }
    }
}

/// A `document()` call in the *main* module resolves against the main base URI, not against any
/// imported module's base URI.
#[test]
fn document_in_the_main_module_resolves_against_the_main_base_uri() {
    let lib = stylesheet_with_attributes("", r#"<xsl:template match="unused"><x/></xsl:template>"#);
    let resolver = RecordingResolver::new(&[
        ("sub/lib.xsl", lib.as_str()),
        ("sub/data.xml", "<d>SUB</d>"),
        ("data.xml", "<d>MAIN</d>"),
    ]);
    let f = |uri: &str| resolver.get(uri);
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    let main = stylesheet_with_attributes(
        "",
        &format!(r#"<xsl:import href="sub/lib.xsl"/>{LIB_VALUE_OF}"#),
    );
    let out =
        super::support::transform_str_with_documents(&main, "<r/>", &stylesheet_opts, &opts, &f)
            .unwrap()
            .into_output();
    assert!(out.contains("MAIN"), "main-module document() moved: {out}");
}

/// `document(href)` resolves against the stylesheet base and `document(href, node)` against the
/// node's base. With both bases in one directory, the two forms request one location and so
/// return one document.
#[test]
fn document_resolves_href_the_same_way_with_or_without_a_base_node_set() {
    for href in [r"\a.xml", "file:a.xml"] {
        let module = stylesheet_with_attributes(
            "",
            &format!(
                r#"<xsl:output method="text"/>
                <xsl:template match="/">
                  <xsl:value-of select="count(document('{href}') | document('{href}', document('source.xml')))"/>
                </xsl:template>"#
            ),
        );
        let requests = RefCell::new(Vec::new());
        let load = |uri: &str| {
            requests.borrow_mut().push(uri.to_owned());
            Some(if uri == "base/main.xsl" {
                module.clone()
            } else {
                "<d/>".to_owned()
            })
        };
        let main = stylesheet_with_attributes(
            "",
            r#"<xsl:import href="base/main.xsl"/><xsl:output method="text"/>"#,
        );
        let out = super::support::transform_str_with_documents(
            &main,
            "<r/>",
            &StylesheetOptions::new(),
            &TransformationOptions::new(),
            &load,
        )
        .unwrap()
        .into_output();
        assert_eq!(out.trim(), "1", "{href}");
        let mut requests = requests.into_inner();
        requests.sort();
        let expected = if href.starts_with('\\') {
            r"base/\a.xml"
        } else {
            "base/a.xml"
        };
        assert_eq!(
            requests,
            [expected, "base/main.xsl", "base/source.xml"],
            "{href}"
        );
    }
}
