//! Tests for variables, parameters and their scoping.

#![expect(clippy::unwrap_used, reason = "test code")]

use core::fmt::Write as _;

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{
    HEADER, checked_output, compile, strip_default_decl, stylesheet_with_attributes, transform_str,
    transform_str_with_options, xml_output_stylesheet, xslt,
};
use crate::xslt_collected::CollectTransform as _;
use exemel::stream::adapters::StringEventReader;

#[test]
fn global_bodies_dispatch_mode_templates_and_bind_late_dependencies() {
    for kind in ["variable", "param"] {
        let sheet = format!(
            r#"{HEADER}
              <xsl:output method="text"/>
              <xsl:{kind} name="v"><xsl:apply-templates select="/r/i" mode="m"/></xsl:{kind}>
              <xsl:variable name="later" select="concat('B', position(), '/', last())"/>
              <xsl:template match="i" mode="m">[<xsl:value-of select="."/><xsl:value-of select="$later"/>]</xsl:template>
              <xsl:template match="/"><xsl:value-of select="$v"/></xsl:template>
            </xsl:stylesheet>"#
        );
        assert_eq!(xslt(&sheet, "<r><i>a</i><i>b</i></r>"), "[aB1/1][bB1/1]");
    }
}

#[test]
fn globals_bind_dependencies_reached_through_templates_and_attribute_sets() {
    let sheet = format!(
        r#"{HEADER}
          <xsl:variable name="a"><xsl:call-template name="t"/></xsl:variable>
          <xsl:variable name="from-set"><e xsl:use-attribute-sets="s"/></xsl:variable>
          <xsl:variable name="b" select="'B'"/>
          <xsl:attribute-set name="s"><xsl:attribute name="value"><xsl:value-of select="$b"/></xsl:attribute></xsl:attribute-set>
          <xsl:template name="t"><xsl:value-of select="$b"/></xsl:template>
          <xsl:template match="/"><out><xsl:value-of select="$a"/><xsl:copy-of select="$from-set"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), r#"<out>B<e value="B"></e></out>"#);
    let set_only = sheet.replace(
        r#"<xsl:variable name="a"><xsl:call-template name="t"/></xsl:variable>"#,
        r#"<xsl:variable name="a" select="'B'"/>"#,
    );
    assert_eq!(xslt(&set_only, "<r/>"), r#"<out>B<e value="B"></e></out>"#);
    let cycle = sheet.replace(r#"name="b" select="'B'""#, r#"name="b" select="$a""#);
    let error = transform_str(&cycle, "<r/>").unwrap_err();
    assert!(
        error.to_string().contains("circular global variable"),
        "{error}"
    );
}

#[test]
fn global_template_dependencies_respect_shadowing_and_namespace_aliases() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:p="urn:values" xmlns:q="urn:values">
      <xsl:output method="text"/>
      <xsl:variable name="a"><xsl:call-template name="t"/></xsl:variable>
      <xsl:variable name="p:b" select="'B'"/>
      <xsl:template name="t">
        <xsl:param name="a" select="'local'"/>
        <xsl:value-of select="concat($a, $q:b)"/>
        <xsl:value-of select="sum(for $a in (1, 2) return $a)"/>
      </xsl:template>
      <xsl:template match="/"><xsl:value-of select="$a"/></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r/>"), "localB3");
}

#[test]
fn global_template_dispatch_preserves_apply_imports() {
    let imported = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:template match="i" mode="m">[<xsl:value-of select="."/>]</xsl:template>
    </xsl:stylesheet>"#;
    let sheet = format!(
        r#"{HEADER}
          <xsl:import href="base.xsl"/>
          <xsl:output method="text"/>
          <xsl:variable name="v"><xsl:apply-templates select="/r/i" mode="m"/></xsl:variable>
          <xsl:template match="i" mode="m"><xsl:text>+</xsl:text><xsl:apply-imports/></xsl:template>
          <xsl:template match="/"><xsl:value-of select="$v"/></xsl:template>
        </xsl:stylesheet>"#
    );
    let resolver = |uri: &str| (uri == "base.xsl").then(|| imported.to_owned());
    let result = crate::support::transform_str_with_documents(
        &sheet,
        "<r><i>a</i><i>b</i></r>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &resolver,
    )
    .unwrap();
    assert_eq!(result.output(), "+[a]+[b]");
}

#[test]
fn global_dependent_patterns_remain_deferred_until_bindings_are_ready() {
    let sheet = r#"<xsl:stylesheet version="2.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:output method="text"/>
      <xsl:variable name="v"><xsl:apply-templates select="/r/i" mode="m"/></xsl:variable>
      <xsl:variable name="pick" select="'b'"/>
      <xsl:template match="i[. = $pick]" mode="m">[<xsl:value-of select="."/>]</xsl:template>
      <xsl:template match="/"><xsl:value-of select="$v"/><xsl:apply-templates select="/r/i" mode="m"/></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r><i>a</i><i>b</i></r>"), "a[b]a[b]");
}

#[test]
fn variable_binding() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:variable name="v" select="'hi'"/><o><xsl:value-of select="$v"/></o></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<o>hi</o>");
}

#[test]
fn duplicate_variable_bindings_are_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §11.1: two bindings of the same name with overlapping scope are an error.
    let dup_local = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:param name="x" select="1"/><xsl:variable name="x" select="2"/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&dup_local, "<r/>"),
        ErrorCategory::InvalidInput,
        "duplicate variable/param binding in the same scope",
        "param+variable same name must error",
    );
    let dup_global = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:variable name="g" select="1"/><xsl:variable name="g" select="2"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&dup_global, "<r/>"),
        ErrorCategory::InvalidInput,
        "duplicate variable/param binding in the same scope",
        "duplicate global must error",
    );
    // Distinct names, and the same name in disjoint sibling templates, are fine.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:variable name="x" select="1"/><xsl:value-of select="$x"/></xsl:template><xsl:template match="a"><xsl:variable name="x" select="2"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&ok, "<r/>"), "1");
}

#[test]
fn variable_name_is_compared_by_expanded_name() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §11: a variable name is a QName compared by expanded name, so a reference through a different
    // prefix that binds the same namespace resolves to the same variable.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:txt="urn:h" xmlns:new="urn:h" exclude-result-prefixes="txt new"><xsl:output omit-xml-declaration="yes"/><xsl:variable name="txt:me" select="'Wizard'"/><xsl:template match="/"><out><xsl:value-of select="$new:me"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>Wizard</out>");
}

#[test]
fn circular_global_variable_is_reported() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="a" select="$a"/>
        <xsl:template match="/"><out><xsl:value-of select="$a"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    let error = assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "circular global variable reference: a",
        "",
    );
    assert!(error.is_well_formedness(), "{error}");
}

#[test]
fn caller_local_variables_are_not_visible_in_called_templates() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §11: a template invoked by apply-templates/call-template sees only global variables and its
    // parameters, not the caller's local variables. Here the local X inside <title> must not leak to
    // the sibling <hit>, which sees the global X instead.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:variable name="X" select="'global'"/><xsl:template match="/"><xsl:apply-templates select="r/d"/></xsl:template><xsl:template match="d"><title><xsl:variable name="X" select="'local'"/><xsl:value-of select="$X"/></title><hit><xsl:value-of select="$X"/></hit></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><d/></r>"),
        "<title>local</title><hit>global</hit>"
    );
}

#[test]
fn per_owner_context_cache_does_not_leak_local_bindings() {
    // The evaluation context is cached per owning instruction, so a context carrying locals must
    // never be the one that gets cached: two calls of the same template with different parameter
    // values evaluate the same `xsl:value-of`, and each must see its own binding.
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="g" select="'G'"/>
        <xsl:template name="show">
            <xsl:param name="p" select="'none'"/>
            <xsl:value-of select="concat($g, '-', $p, ';')"/>
        </xsl:template>
        <xsl:template match="/">
            <xsl:call-template name="show"/>
            <xsl:call-template name="show"><xsl:with-param name="p" select="'one'"/></xsl:call-template>
            <xsl:call-template name="show"/>
            <xsl:call-template name="show"><xsl:with-param name="p" select="'two'"/></xsl:call-template>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r/>"),
        "G-none;G-one;G-none;G-two;",
        "a cached context leaked a local binding across calls"
    );
}

#[test]
fn per_owner_context_cache_keeps_shadowed_global_visible() {
    // A local that shadows a global must shadow it only for the evaluation that declares it; the
    // cached per-owner context still holds the global value for every other owner.
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="g" select="'G'"/>
        <xsl:template name="shadow">
            <xsl:param name="g" select="'L'"/>
            <xsl:value-of select="$g"/>
        </xsl:template>
        <xsl:template match="/">
            <xsl:value-of select="$g"/>
            <xsl:call-template name="shadow"/>
            <xsl:value-of select="$g"/>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), "GLG");
}

#[test]
fn per_owner_context_cache_recursion_sees_own_parameter() {
    // Recursion re-enters the same owner at every depth with a different parameter, which is the
    // case a cache keyed on the owner alone would get wrong.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template name="down">
            <xsl:param name="n" select="3"/>
            <xsl:value-of select="$n"/>
            <xsl:if test="$n &gt; 0">
                <xsl:call-template name="down"><xsl:with-param name="n" select="$n - 1"/></xsl:call-template>
            </xsl:if>
        </xsl:template>
        <xsl:template match="/"><xsl:call-template name="down"/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<r/>"), "3210");
}

#[test]
fn per_owner_context_cache_scopes_namespaces_to_the_owner() {
    // The cached context carries the owner's in-scope namespaces, so two templates binding the
    // same prefix to different URIs must not share an entry.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="a" xmlns:n="urn:one"><xsl:value-of select="count(n:x)"/></xsl:template>
        <xsl:template match="b" xmlns:n="urn:two"><xsl:value-of select="count(n:x)"/></xsl:template>
        <xsl:template match="/"><xsl:apply-templates select="r/a | r/b"/></xsl:template>
        </xsl:stylesheet>"#
    );
    let source = r#"<r><a><x xmlns="urn:one"/></a><b><x xmlns="urn:one"/></b></r>"#;
    assert_eq!(xslt(&sheet, source), "10");
}

#[test]
fn external_transforms_isolate_frames_while_preserving_bindings_and_messages() {
    let sheet = r#"<xsl:stylesheet version="1.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xmlns:exsl="http://exslt.org/common">
  <xsl:output method="text"/>
  <xsl:param name="global" select="'default'"/>
  <xsl:template match="/">
    <xsl:variable name="outer" select="concat($global, '-outer')"/>
    <xsl:for-each select="document('items.xml')/items/item">
      <xsl:variable name="outer" select="concat($outer, '-', @id)"/>
      <xsl:variable name="fragment"><f><xsl:value-of select="$outer"/></f></xsl:variable>
      <xsl:message><xsl:value-of select="concat($outer, ':', exsl:node-set($fragment)/f)"/></xsl:message>
      <xsl:call-template name="recurse">
        <xsl:with-param name="label" select="concat($outer, '/', exsl:node-set($fragment)/f)"/>
        <xsl:with-param name="n" select="2"/>
      </xsl:call-template>
    </xsl:for-each>
    <xsl:text>after:</xsl:text><xsl:value-of select="$outer"/><xsl:text>|</xsl:text>
    <xsl:apply-templates select="document('other.xml')/items/item">
      <xsl:with-param name="p" select="$outer"/>
    </xsl:apply-templates>
  </xsl:template>
  <xsl:template name="recurse">
    <xsl:param name="label"/><xsl:param name="n"/>
    <xsl:choose>
      <xsl:when test="$n = 0"><xsl:value-of select="$label"/><xsl:text>|</xsl:text></xsl:when>
      <xsl:otherwise><xsl:call-template name="recurse">
        <xsl:with-param name="label" select="$label"/>
        <xsl:with-param name="n" select="$n - 1"/>
      </xsl:call-template></xsl:otherwise>
    </xsl:choose>
  </xsl:template>
  <xsl:template match="item">
    <xsl:param name="p"/>
    <xsl:variable name="local" select="concat($p, '-', @id)"/>
    <xsl:message><xsl:value-of select="concat('apply:', $local)"/></xsl:message>
    <xsl:value-of select="$local"/><xsl:text>|</xsl:text>
  </xsl:template>
</xsl:stylesheet>"#;
    let resolver = |uri: &str| match uri {
        "items.xml" => Some("<items><item id=\"A\"/><item id=\"B\"/></items>".to_owned()),
        "other.xml" => Some("<items><item id=\"C\"/></items>".to_owned()),
        _ => None,
    };
    let options = TransformationOptions::new().with_param("global", "HOST");
    let result = super::support::compile(sheet)
        .unwrap()
        .collect_transform_with_documents(
            &Document::parse(StringEventReader::from_str("<root/>")).unwrap(),
            &options,
            &resolver,
        )
        .unwrap();

    assert_eq!(
        result.output(),
        "HOST-outer-A/HOST-outer-A|HOST-outer-B/HOST-outer-B|after:HOST-outer|HOST-outer-C|"
    );
    assert_eq!(
        result.messages(),
        [
            "HOST-outer-A:HOST-outer-A",
            "HOST-outer-B:HOST-outer-B",
            "apply:HOST-outer-C",
        ]
    );
}

#[test]
fn global_variable_dependencies_are_bound_before_use() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="a" select="'A'"/>
        <xsl:variable name="b" select="concat($a, 'B')"/>
        <xsl:template match="/"><out><xsl:value-of select="$b"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>AB</out>");
}

#[test]
fn global_dependency_errors_and_attribute_references() {
    let circular = format!(
        r#"{HEADER}
        <xsl:variable name="a" select="$b"/>
        <xsl:variable name="b" select="$a"/>
        <xsl:template match="/"><out><xsl:value-of select="$a"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    let error = assert_error(
        transform_str(&circular, "<r/>"),
        ErrorCategory::InvalidInput,
        "circular global variable reference: a",
        "",
    );
    assert!(error.is_well_formedness(), "{error}");

    let missing = format!(
        r#"{HEADER}
        <xsl:variable name="a" select="$missing"/>
        <xsl:template match="/"><out><xsl:value-of select="$a"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&missing, "<r/>"),
        ErrorCategory::InvalidInput,
        "unbound variable '$missing'",
        "",
    );

    let attr_dep = format!(
        r#"{HEADER}
        <xsl:variable name="a"><e attr="{{$b}}">text</e></xsl:variable>
        <xsl:variable name="b" select="'bound'"/>
        <xsl:template match="/"><out><xsl:value-of select="$a"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&attr_dep, "<r/>"), "<out>text</out>");
}

#[test]
fn host_param_overrides_default_but_variable_is_immutable() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:param name="greeting">default</xsl:param>
        <xsl:variable name="fixed">const</xsl:variable>
        <xsl:template match="/"><out><g><xsl:value-of select="$greeting"/></g><f><xsl:value-of select="$fixed"/></f></out></xsl:template>
        </xsl:stylesheet>"#
    );
    // Host value overrides the param default.
    let opts = TransformationOptions::new().with_param("greeting", "hello");
    assert_eq!(
        strip_default_decl(
            transform_str_with_options(&sheet, "<doc/>", &StylesheetOptions::new(), &opts)
                .unwrap()
                .into_output()
        ),
        "<out><g>hello</g><f>const</f></out>"
    );
    // A value aimed at a variable name (not a param) is ignored; unknown names are harmless.
    let opts = TransformationOptions::new()
        .with_param("fixed", "override")
        .with_param("nonexistent", "x");
    assert_eq!(
        strip_default_decl(
            transform_str_with_options(&sheet, "<doc/>", &StylesheetOptions::new(), &opts)
                .unwrap()
                .into_output()
        ),
        "<out><g>default</g><f>const</f></out>"
    );
}

#[test]
fn host_param_string_coerces_in_numeric_context() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:param name="n">1</xsl:param>
        <xsl:template match="/"><out><xsl:value-of select="$n * 2"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    let opts = TransformationOptions::new().with_param("n", "21");
    assert_eq!(
        strip_default_decl(
            transform_str_with_options(&sheet, "<doc/>", &StylesheetOptions::new(), &opts)
                .unwrap()
                .into_output()
        ),
        "<out>42</out>"
    );
}

#[test]
fn unmatched_with_param_is_not_visible() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:call-template name="t"><xsl:with-param name="p" select="'bad'"/></xsl:call-template></out></xsl:template>
        <xsl:template name="t"><xsl:param name="q" select="'ok'"/><xsl:value-of select="$q"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>ok</out>");
}

#[test]
fn empty_bindings_are_empty_strings_not_root_fragments() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for kind in ["variable", "param"] {
        for content in ["", "  \n <!-- comment -->"] {
            let sheet = compile(xml_output_stylesheet(&format!(
                r#"<xsl:{kind} name="empty">{content}</xsl:{kind}><xsl:template match="/"><out><xsl:value-of select="boolean($empty)"/>|<xsl:value-of select="$empty = true()"/>|<xsl:value-of select="true() = $empty"/></out></xsl:template>"#
            )))
            .unwrap();
            assert_eq!(
                checked_output(&sheet, &source),
                "<out>false|false|false</out>"
            );
        }
    }
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><xsl:variable name="empty"/><xsl:variable name="fragment"><xsl:text/></xsl:variable><out><xsl:value-of select="boolean($empty)"/>|<xsl:value-of select="boolean($fragment)"/></out></xsl:template>"#,
    ))
    .unwrap();
    assert_eq!(checked_output(&sheet, &source), "<out>false|true</out>");
}

#[test]
fn global_dependencies_observe_avts_and_lexical_scope() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for literal in ["$b", "{{$b}}", "{'$b'}"] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:variable name="a"><out title="{literal}"/></xsl:variable><xsl:variable name="b" select="$a"/><xsl:template match="/"><xsl:copy-of select="$a"/></xsl:template>"#
        ))).unwrap();
        let value = checked_output(&sheet, &source);
        assert!(value.contains("$b"), "{value}");
    }
    let local = compile(xml_output_stylesheet(r#"<xsl:variable name="a"><xsl:variable name="b" select="'local'"/><out title="{$b}"/></xsl:variable><xsl:variable name="b" select="$a"/><xsl:template match="/"><xsl:copy-of select="$a"/></xsl:template>"#)).unwrap();
    assert_eq!(
        checked_output(&local, &source),
        "<out title=\"local\"></out>"
    );
    for body in [
        r#"<xsl:variable name="a"><out title="{$b}"/></xsl:variable><xsl:variable name="b" select="$a"/>"#,
        r#"<xsl:variable name="a" select="$b"/><xsl:variable name="b" select="$a"/>"#,
        r#"<xsl:variable name="a"><scope><xsl:variable name="b" select="'local'"/></scope><out title="{$b}"/></xsl:variable><xsl:variable name="b" select="$a"/>"#,
    ] {
        let sheet = compile(xml_output_stylesheet(body)).unwrap();
        let error = sheet.collect_transform(&source).unwrap_err();
        assert!(error.to_string().contains("circular global"), "{error}");
    }
}

#[test]
fn global_index_resolves_late_declarations_and_rejects_duplicate_bindings() {
    let stylesheet = stylesheet_with_attributes(
        "",
        r#"<xsl:variable name="a" select="$b"/>
           <xsl:variable name="b" select="'new'"/>
           <xsl:template match="/"><xsl:value-of select="$a"/></xsl:template>"#,
    );
    let out = transform_str(&stylesheet, "<d/>").unwrap();
    assert!(out.contains("new"), "late declaration must resolve: {out}");

    let duplicate = stylesheet_with_attributes(
        "",
        r#"<xsl:variable name="b" select="'old'"/>
           <xsl:variable name="b" select="'new'"/>
           <xsl:template match="/"><xsl:value-of select="$b"/></xsl:template>"#,
    );
    assert!(
        transform_str(&duplicate, "<d/>")
            .expect_err("same-precedence duplicate globals are invalid")
            .is_well_formedness()
    );
}

#[test]
fn per_record_filters_over_global_node_sets_charge_only_the_kept_nodes() {
    const RECORDS: usize = 9;
    const ENTRIES: usize = 3;
    let sheet = format!(
        r#"{HEADER}
          <xsl:output method="text"/>
          <xsl:variable name="all" select="/r/item"/>
          <xsl:variable name="lookup" select="/r/entry"/>
          <xsl:template match="/">
            <xsl:for-each select="/r/item">
              <xsl:value-of select="concat($all[last()]/@id, ':', $lookup[@id = current()/@ref]/@name, ';')"/>
            </xsl:for-each>
          </xsl:template>
        </xsl:stylesheet>"#
    );
    let mut source = String::from("<r>");
    for i in 0..ENTRIES {
        write!(source, r#"<entry id="{i}" name="n{i}"/>"#).unwrap();
    }
    let mut expected = String::new();
    for i in 0..RECORDS {
        write!(source, r#"<item id="{i}" ref="{}"/>"#, i % ENTRIES).unwrap();
        write!(expected, "{}:n{};", RECORDS - 1, i % ENTRIES).unwrap();
    }
    source.push_str("</r>");
    let output = transform_str_with_options(
        &sheet,
        &source,
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
    )
    .unwrap()
    .into_output();
    assert_eq!(output, expected);
}

#[test]
fn captured_text_bodies_keep_long_unescaped_attribute_and_borrowed_values() {
    let long = "x".repeat(600);
    let sheet = xml_output_stylesheet(&format!(
        r#"<xsl:template match="r">
          <xsl:variable name="raw"><e/><xsl:text disable-output-escaping="yes">&amp;{long}</xsl:text></xsl:variable>
          <xsl:variable name="attribute"><xsl:value-of select="@a"/></xsl:variable>
          <xsl:copy-of select="$raw"/>|<xsl:value-of select="string-length($attribute)"/>|<t><xsl:attribute name="a"><xsl:value-of select="."/></xsl:attribute></t>
        </xsl:template>"#
    ));
    assert_eq!(
        xslt(&sheet, &format!("<r a='{long}'>{long}</r>")),
        format!("<e></e>&{long}|600|<t a=\"{long}\"></t>")
    );
}

#[test]
fn cor73_variables_params_and_with_param_match_by_expanded_name_and_isolate_rebound_prefixes() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // 1. Cross-prefix resolution for local variables and <xsl:with-param> -> <xsl:param>.
    // 2. Same lexical prefix `p` bound to distinct URIs must NOT collide or shadow.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">
             <xsl:output method="text"/>
             <xsl:variable xmlns:a="urn:shared" name="a:g" select="'global'"/>
             <xsl:template match="/">
               <xsl:variable xmlns:p="urn:one" name="p:v" select="'one'"/>
               <xsl:variable xmlns:p="urn:two" name="p:v" select="'two'"/>
               <xsl:value-of xmlns:b="urn:shared" select="$b:g"/>|
               <xsl:value-of xmlns:x="urn:one" select="$x:v"/>|
               <xsl:value-of xmlns:y="urn:two" select="$y:v"/>|
               <xsl:call-template name="t">
                 <xsl:with-param xmlns:s="urn:param" name="s:p" select="'passed'"/>
               </xsl:call-template>
             </xsl:template>
             <xsl:template name="t">
               <xsl:param xmlns:r="urn:param" name="r:p" select="'default'"/>
               <xsl:value-of xmlns:z="urn:param" select="$z:p"/>
             </xsl:template>
           </xsl:stylesheet>"#
    );
    let out: String = xslt(&sheet, "<doc/>")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(out, "global|one|two|passed");
}
