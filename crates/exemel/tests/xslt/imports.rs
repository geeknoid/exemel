//! Tests for `xsl:import`, `xsl:include`, import precedence and `xsl:apply-imports`.

#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test code"
)]

use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{HEADER, strip_default_decl, transform_str};

#[test]
fn import_ordering_and_required_href_are_enforced() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let resolver = |_h: &str| -> Option<String> {
        Some(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"#
                .to_string(),
        )
    };
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();
    // §2.6.2: xsl:import/include require a non-empty href.
    for href in [
        r"<xsl:import/>",
        r#"<xsl:import href=""/>"#,
        r#"<xsl:include href="  "/>"#,
    ] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{href}<xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
        );
        assert!(
            super::support::transform_str_with_documents(
                &sheet,
                "<r/>",
                &stylesheet_opts,
                &opts,
                &resolver
            )
            .is_err(),
            "must reject: {href}"
        );
    }
    // §2.6.2: xsl:import must precede all other top-level elements (including xsl:include).
    let bad_order = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o/></xsl:template><xsl:import href="a.xsl"/></xsl:stylesheet>"#
    );
    assert!(
        super::support::transform_str_with_documents(
            &bad_order,
            "<r/>",
            &stylesheet_opts,
            &opts,
            &resolver
        )
        .is_err(),
        "import after template must error"
    );
}

#[test]
fn simplified_stylesheet_can_be_imported_and_included() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §2.3: a simplified stylesheet (literal-result-element root carrying xsl:version) may be the
    // target of xsl:import/xsl:include, not only the principal stylesheet. Each stands for a
    // template matching "/".
    let inc =
        r#"<incd xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="1.0">INC</incd>"#;
    let imp =
        r#"<impd xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="1.0">IMP</impd>"#;
    let resolver = |href: &str| -> Option<String> {
        match href {
            "inc.xsl" => Some(inc.to_string()),
            "imp.xsl" => Some(imp.to_string()),
            _ => None,
        }
    };
    let stylesheet_opts = StylesheetOptions::new();
    let opts = TransformationOptions::new();

    let inc_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:include href="inc.xsl"/><xsl:output omit-xml-declaration="yes"/></xsl:stylesheet>"#
    );
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &inc_sheet,
            "<r/>",
            &stylesheet_opts,
            &opts,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, "<incd>INC</incd>");

    // An imported simplified stylesheet has lower import precedence, reached via xsl:apply-imports.
    let imp_sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:import href="imp.xsl"/><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><top/><xsl:apply-imports/></xsl:template></xsl:stylesheet>"#
    );
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &imp_sheet,
            "<r/>",
            &stylesheet_opts,
            &opts,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, "<top></top><impd>IMP</impd>");
}

#[test]
fn apply_imports_without_import_context_is_a_noop() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-imports/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(transform_str(&sheet, "<doc/>").unwrap(), "<out></out>");
}

#[test]
fn include_import_apply_imports_and_document() {
    let main = format!(
        r#"{HEADER}
        <xsl:import href="base.xsl"/>
        <xsl:include href="inc.xsl"/>
        <xsl:template match="/"><root><xsl:call-template name="inc"/><xsl:apply-templates select="/doc/item"/><doc><xsl:value-of select="document('other.xml')/other/value"/></doc><self><xsl:value-of select="document('')/*/@version"/></self></root></xsl:template>
        <xsl:template match="item"><main><xsl:apply-imports/></main></xsl:template>
        </xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        "base.xsl" => Some(format!(
            r#"{HEADER}<xsl:template match="item"><base><xsl:value-of select="."/></base></xsl:template></xsl:stylesheet>"#
        )),
        "inc.xsl" => Some(format!(
            r#"{HEADER}<xsl:template name="inc"><inc/></xsl:template></xsl:stylesheet>"#
        )),
        "other.xml" => Some("<other><value>EXT</value></other>".to_string()),
        _ => None,
    };
    let options = TransformationOptions::new();
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            &main,
            "<doc><item>X</item></doc>",
            &StylesheetOptions::new(),
            &options,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(
        out,
        "<root><inc></inc><main><base>X</base></main><doc>EXT</doc><self>1.0</self></root>"
    );
}

#[test]
fn caller_loader_supplies_included_stylesheet() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "inc.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="x"><X/></xsl:template></xsl:stylesheet>"#.to_string()
        })
    };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}<xsl:include href="inc.xsl"/><xsl:template match="/"><out><xsl:apply-templates select="//x"/></out></xsl:template></xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &sheet,
        "<doc><x/></doc>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap();
    assert_eq!(strip_default_decl(out.output()), "<out><X></X></out>");
}

#[test]
fn included_top_level_element_using_root_prefix_has_no_duplicate_xmlns() {
    // An included stylesheet's top-level element that uses a prefix declared on the
    // include's root (not on the element itself) must not gain a duplicate xmlns after the
    // source-root namespace re-declaration of import flattening.
    let resolver = |uri: &str| -> Option<String> {
        (uri == "inc.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:ped="urn:ped">
                <ped:data>hi</ped:data>
                <xsl:template match="/"><out><xsl:copy-of select="document('')/xsl:stylesheet/ped:data"/></out></xsl:template>
            </xsl:stylesheet>"#.to_string()
        })
    };
    let opts = TransformationOptions::new();
    let sheet = format!(r#"{HEADER}<xsl:include href="inc.xsl"/></xsl:stylesheet>"#);
    let output = super::support::transform_str_with_documents(
        &sheet,
        "<doc/>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap();
    assert_eq!(
        strip_default_decl(output.output()),
        "<out xmlns:ped=\"urn:ped\"><ped:data xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\">hi</ped:data></out>"
    );
}

#[test]
fn imported_stylesheet_namespace_scope_does_not_leak() {
    // §14.1/§7.1: the importing stylesheet's extension-element-prefixes and namespace declarations
    // are scoped to it, not the imported stylesheet. An imported simplified stylesheet's <foo> is a
    // literal result element (not an extension element from the importer's #default), and it does
    // not inherit the importer's xmlns:foo.
    let resolver = |uri: &str| -> Option<String> {
        (uri == "a.xsl").then(|| {
            r#"<foo xmlns="urn:def" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="1.0"/>"#
                .to_string()
        })
    };
    let opts = TransformationOptions::new();
    let sheet = r##"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        extension-element-prefixes="#default" xmlns:foo="urn:imp" xmlns="urn:def">
        <xsl:import href="a.xsl"/>
        <xsl:template match="/"><xsl:apply-imports/></xsl:template></xsl:stylesheet>"##;
    let out = strip_default_decl(
        super::support::transform_str_with_documents(
            sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &opts,
            &resolver,
        )
        .unwrap()
        .into_output(),
    );
    assert_eq!(out, r#"<foo xmlns="urn:def"></foo>"#);
}

#[test]
fn file_scheme_relative_import_resolves_against_base_uri() {
    // A `file:name` opaque href resolves relative to the importing stylesheet's base URI, so a
    // nested `file:b.xsl` inside `sub/a.xsl` resolves to `sub/b.xsl` (matches Xalan; impincl27).
    let resolver = |uri: &str| -> Option<String> {
        match uri {
            "sub/a.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:import href="file:b.xsl"/></xsl:stylesheet>"#
                    .to_string(),
            ),
            "sub/b.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:template match="/"><ok/></xsl:template></xsl:stylesheet>"#
                    .to_string(),
            ),
            _ => None,
        }
    };
    let opts = TransformationOptions::new();
    let sheet = format!(r#"{HEADER}<xsl:import href="file:sub/a.xsl"/></xsl:stylesheet>"#);
    let out = super::support::transform_str_with_documents(
        &sheet,
        "<doc/>",
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap();
    assert_eq!(strip_default_decl(out.output()), "<ok></ok>");
}

#[test]
fn unresolvable_include_target_is_an_error() {
    // §2.6.1: failing to retrieve an xsl:include/import target is an error, not silently ignored.
    let resolver = |_uri: &str| -> Option<String> { None };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}<xsl:include href="missing.xsl"/><xsl:template match="/"><out/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        super::support::transform_str_with_documents(
            &sheet,
            "<doc/>",
            &StylesheetOptions::new(),
            &opts,
            &resolver
        )
        .is_err()
    );
}

#[test]
fn nested_import_href_resolves_against_importer_base() {
    // A relative href in an imported stylesheet resolves against that stylesheet's location, not
    // the top-level stylesheet's (§3.2). Here child.xsl (under sub/) imports "grandchild.xsl",
    // which must resolve to sub/grandchild.xsl.
    let resolver = |uri: &str| -> Option<String> {
        match uri {
            "sub/child.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:import href="grandchild.xsl"/>
                    <xsl:template match="/"><out><xsl:value-of select="$g"/></out></xsl:template>
                    </xsl:stylesheet>"#
                    .to_string(),
            ),
            "sub/grandchild.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:variable name="g" select="'resolved'"/>
                    </xsl:stylesheet>"#
                    .to_string(),
            ),
            _ => None,
        }
    };
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="sub/child.xsl"/>
        </xsl:stylesheet>"#;
    let opts = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                sheet,
                "<doc/>",
                &StylesheetOptions::new(),
                &opts,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out>resolved</out>"
    );
}

#[test]
fn included_import_precedence_is_lower_than_importer() {
    // main includes f (same precedence as main); f imports g (lower precedence). For a template
    // conflict on "foo", f's template outranks the imported g's (§2.6.2).
    let resolver = |uri: &str| -> Option<String> {
        match uri {
            "f.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:import href="g.xsl"/>
                    <xsl:template match="foo"><good/></xsl:template>
                    </xsl:stylesheet>"#
                    .to_string(),
            ),
            "g.xsl" => Some(
                r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                    <xsl:template match="foo"><bad/></xsl:template>
                    </xsl:stylesheet>"#
                    .to_string(),
            ),
            _ => None,
        }
    };
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:include href="f.xsl"/>
        <xsl:template match="/"><out><xsl:apply-templates select="foo"/></out></xsl:template>
        </xsl:stylesheet>"#;
    let opts = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                sheet,
                "<foo/>",
                &StylesheetOptions::new(),
                &opts,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out><good></good></out>"
    );
}

#[test]
fn imported_global_variable_is_overridden_by_importer() {
    // §11.4: a global variable in the importing stylesheet has higher import precedence than a
    // same-named one from an imported stylesheet, so the importer's value wins.
    let resolver = |uri: &str| -> Option<String> {
        (uri == "imp.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:variable name="v" select="'imported'"/></xsl:stylesheet>"#
                .to_string()
        })
    };
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="imp.xsl"/>
        <xsl:variable name="v" select="'main'"/>
        <xsl:template match="/"><out><xsl:value-of select="$v"/></out></xsl:template>
        </xsl:stylesheet>"#;
    let opts = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                sheet,
                "<doc/>",
                &StylesheetOptions::new(),
                &opts,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out>main</out>"
    );
}

#[test]
fn imported_named_template_is_overridden_by_importer() {
    // §6 + §2.6.2: same-named templates at different import precedences are not duplicates; the
    // importing stylesheet's higher-precedence named template is the one invoked.
    let resolver = |uri: &str| -> Option<String> {
        (uri == "imp.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template name="emit"><out>imported</out></xsl:template></xsl:stylesheet>"#
                .to_string()
        })
    };
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="imp.xsl"/>
        <xsl:template name="emit"><out>main</out></xsl:template>
        <xsl:template match="/"><xsl:call-template name="emit"/></xsl:template>
        </xsl:stylesheet>"#;
    let opts = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                sheet,
                "<doc/>",
                &StylesheetOptions::new(),
                &opts,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out>main</out>"
    );
}

#[test]
fn imported_match_template_can_apply_imports() {
    let resolver = |uri: &str| -> Option<String> {
        (uri == "imp.xsl").then(|| {
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:template match="item"><imported><xsl:value-of select="."/></imported></xsl:template></xsl:stylesheet>"#
                .to_string()
        })
    };
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:import href="imp.xsl"/>
        <xsl:template match="/"><out><xsl:apply-templates select="/r/item"/></out></xsl:template>
        <xsl:template match="item"><main><xsl:apply-imports/></main></xsl:template>
        </xsl:stylesheet>"#;
    let opts = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                sheet,
                "<r><item>x</item></r>",
                &StylesheetOptions::new(),
                &opts,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out><main><imported>x</imported></main></out>"
    );
}

#[test]
fn import_precedence_later_import_and_apply_imports() {
    // xsl:apply-imports uses only template rules imported into the stylesheet containing the
    // current rule (§5.6): b imports a, so b's apply-imports reaches a's template -> "BA". (A
    // sibling import of a into the main sheet would NOT be reachable from b's apply-imports.)
    let main = format!(
        r#"{HEADER}<xsl:import href="b.xsl"/>
        <xsl:template match="/"><xsl:apply-templates select="/doc"/></xsl:template></xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        "a.xsl" => Some(format!(
            r#"{HEADER}<xsl:template match="doc">A</xsl:template></xsl:stylesheet>"#
        )),
        "b.xsl" => Some(format!(
            r#"{HEADER}<xsl:import href="a.xsl"/><xsl:template match="doc">B<xsl:apply-imports/></xsl:template></xsl:stylesheet>"#
        )),
        _ => None,
    };
    let out = super::support::transform_str_with_documents(
        &main,
        "<doc/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &resolver,
    )
    .unwrap()
    .into_output();
    assert_eq!(strip_default_decl(out), "BA");
}

#[test]
fn apply_imports_without_imports_reverts_to_built_in() {
    // A template whose stylesheet imports nothing has no templates for apply-imports, so it
    // reverts to the built-in rules rather than a lower-precedence sibling import (§5.6).
    let main = format!(
        r#"{HEADER}<xsl:import href="b.xsl"/>
        <xsl:template match="/"><xsl:apply-templates select="/doc"/></xsl:template></xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        // Imported by the MAIN sheet (sibling of b), so NOT reachable from b's apply-imports.
        "a.xsl" => Some(format!(
            r#"{HEADER}<xsl:template match="doc">A</xsl:template></xsl:stylesheet>"#
        )),
        "b.xsl" => Some(format!(
            r#"{HEADER}<xsl:template match="doc">B<xsl:apply-imports/></xsl:template></xsl:stylesheet>"#
        )),
        _ => None,
    };
    // Main imports a AND b; b (later) wins for "doc"; its apply-imports finds nothing it imported,
    // so it reverts to the built-in (no output for the empty doc element) -> just "B".
    let main = main.replace(
        r#"<xsl:import href="b.xsl"/>"#,
        r#"<xsl:import href="a.xsl"/><xsl:import href="b.xsl"/>"#,
    );
    let out = super::support::transform_str_with_documents(
        &main,
        "<doc/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &resolver,
    )
    .unwrap()
    .into_output();
    assert_eq!(strip_default_decl(out), "B");
}

#[test]
fn cyclic_include_is_rejected_not_overflowed() {
    // A resolver whose included stylesheet includes itself must be reported as an error rather
    // than recursing until the stack overflows.
    let resolver = |uri: &str| -> Option<String> {
        match uri {
            "self.xsl" => Some(format!(
                r#"{HEADER}<xsl:include href="self.xsl"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
            )),
            _ => None,
        }
    };
    let main = format!(
        r#"{HEADER}<xsl:include href="self.xsl"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    let options = TransformationOptions::new();
    let result = super::support::transform_str_with_documents(
        &main,
        "<doc/>",
        &StylesheetOptions::new(),
        &options,
        &resolver,
    );
    assert!(
        result.is_err(),
        "cyclic include should error, got {result:?}"
    );
}

#[test]
fn import_sort_element_and_call_template_edge_paths() {
    let resolver = |uri: &str| -> Option<String> {
        match uri {
            "base.xsl" => Some(
                r#"<xsl:stylesheet version="1.0"
                    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                    xmlns:q="urn:q">
                    <xsl:template match="i"><base><xsl:value-of select="@id"/></base></xsl:template>
                </xsl:stylesheet>"#
                    .to_string(),
            ),
            "items.xml" => Some("<items><i id=\"a\"/><i id=\"b\"/></items>".to_string()),
            _ => None,
        }
    };
    let opts = TransformationOptions::new();
    let sheet = format!(
        r#"{HEADER}
        <xsl:import href="base.xsl"/>
        <xsl:template match="/"><out>
            <xsl:variable name="sort-type" select="'text'"/>
            <xsl:variable name="sort-order" select="'ascending'"/>
            <xsl:variable name="case-order" select="'lower-first'"/>
            <xsl:for-each select="document('items.xml')/items/i">
                <xsl:sort select="@id" data-type="{{$sort-type}}" order="{{$sort-order}}" case-order="{{$case-order}}"/>
                <xsl:value-of select="@id"/>
            </xsl:for-each>
            <xsl:apply-templates select="/r/i"/>
            <xsl:element name="made" namespace="urn:made">E</xsl:element>
            <xsl:call-template name="named"><xsl:with-param name="p" select="'P'"/></xsl:call-template>
        </out></xsl:template>
        <xsl:template match="i"><xsl:apply-imports/></xsl:template>
        <xsl:template name="named"><xsl:param name="p"/><n><xsl:value-of select="$p"/></n></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &sheet,
        r#"<r><i id="x"/></r>"#,
        &StylesheetOptions::new(),
        &opts,
        &resolver,
    )
    .unwrap()
    .into_output();
    let out = strip_default_decl(out);
    assert!(out.contains("ab"), "{out}");
    assert!(out.contains(r#"<base xmlns:q="urn:q">x</base>"#), "{out}");
    assert!(out.contains(r#"<made xmlns="urn:made">E</made>"#), "{out}");
    assert!(out.contains("<n>P</n>"), "{out}");
}

#[test]
fn cor77_apply_imports_inside_variable_and_attribute_preserves_precedence_and_mode() {
    let base = format!(
        r#"{HEADER}
        <xsl:template match="item"><base-default/>def:<xsl:value-of select="."/></xsl:template>
        <xsl:template match="item" mode="m"><base-mode/>mod:<xsl:value-of select="."/></xsl:template>
        </xsl:stylesheet>"#
    );
    let main = format!(
        r#"{HEADER}
        <xsl:import href="base.xsl"/>
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/">
          <out>
            <xsl:apply-templates select="/r/item"/>
            <xsl:apply-templates select="/r/item" mode="m"/>
          </out>
        </xsl:template>
        <xsl:template match="item">
          <xsl:variable name="rtf"><xsl:apply-imports/></xsl:variable>
          <def><xsl:attribute name="a"><xsl:apply-imports/></xsl:attribute><xsl:copy-of select="$rtf"/></def>
        </xsl:template>
        <xsl:template match="item" mode="m">
          <xsl:variable name="rtf"><xsl:apply-imports/></xsl:variable>
          <mod><xsl:attribute name="a"><xsl:apply-imports/></xsl:attribute><xsl:copy-of select="$rtf"/></mod>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = super::support::transform_str_with_documents(
        &main,
        "<r><item>hi</item></r>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
        &|uri| (uri == "base.xsl").then(|| base.clone()),
    )
    .unwrap()
    .into_output();
    assert_eq!(
        out,
        r#"<out><def a="def:hi"><base-default></base-default>def:hi</def><mod a="mod:hi"><base-mode></base-mode>mod:hi</mod></out>"#
    );
}
