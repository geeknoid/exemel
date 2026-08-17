//! Tests for `xsl:key` and the `key()` function.

#![expect(clippy::assertions_on_result_states, reason = "test code")]

use crate::support::assert_error;
use crate::support::{HEADER, transform_str, xslt};
use exemel::ErrorCategory;

#[test]
fn key_match_pattern_that_selects_no_node_set_is_an_error() {
    // §12.2: the match attribute is a pattern; `a or b` yields a boolean, not a node-set.
    let sheet = format!(
        r#"{HEADER}<xsl:key name="k" match="a or b" use="."/>
          <xsl:template match="/"><xsl:value-of select="count(key('k', 'x'))"/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<a>x</a>"),
        ErrorCategory::InvalidInput,
        "match pattern must select a node-set",
        "key pattern",
    );
}

#[test]
fn overlapping_key_predicates_reuse_context_without_duplicates_or_reordering() {
    let sheet = format!(
        r#"{HEADER}<xsl:key name="selected" match="*[@keep] | item[@keep]" use="@id"/>
          <xsl:template match="/"><out>
            <xsl:for-each select="key('selected', 'x')">
              <xsl:value-of select="name()"/><xsl:text>;</xsl:text>
            </xsl:for-each>
          </out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            "<r><other keep='1' id='x'/><item keep='1' id='x'/><item id='x'/></r>"
        ),
        "<out>other;item;</out>"
    );
}

#[test]
fn key_lookups_return_document_order_without_duplicates() {
    let sheet = format!(
        r#"{HEADER}<xsl:key name="k" match="b" use="'x'"/>
          <xsl:key name="k" match="a" use="v"/>
          <xsl:key name="g" match="*[@g]" use="@g"/>
          <xsl:template match="/"><out>
            <xsl:for-each select="key('k', 'x')"><xsl:value-of select="@n"/></xsl:for-each>
            <xsl:text>|</xsl:text>
            <xsl:for-each select="key('g', /r/q)"><xsl:value-of select="@n"/></xsl:for-each>
          </out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            "<r><a n='1'><v>x</v><v>x</v></a><b n='2' g='y'/><a n='3' g='x'><v>x</v></a>\
             <q>y</q><q>x</q><q>y</q></r>"
        ),
        "<out>123|23</out>"
    );
}

#[test]
fn xsl_key_and_key_function_validation() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let sheet = |body: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}<xsl:template match="/"><r/></xsl:template></xsl:stylesheet>"#
        )
    };
    // §12.2: xsl:key requires a valid name, a match pattern, and a use expression.
    assert_error(
        transform_str(sheet(r#"<xsl:key match="a" use="b"/>"#), "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:key requires name, match, and use attributes",
        "",
    ); // no name
    assert_error(
        transform_str(sheet(r#"<xsl:key name="" match="a" use="b"/>"#), "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:key name is not a valid QName",
        "",
    );
    assert_error(
        transform_str(
            sheet(r##"<xsl:key name="#" match="a" use="b"/>"##),
            "<doc/>",
        ),
        ErrorCategory::InvalidInput,
        "xsl:key name is not a valid QName",
        "",
    );
    assert_error(
        transform_str(sheet(r#"<xsl:key name="k" use="b"/>"#), "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:key requires name, match, and use attributes",
        "",
    ); // no match
    assert_error(
        transform_str(sheet(r#"<xsl:key name="k" match="$$" use="b"/>"#), "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:key match is not a valid pattern",
        "",
    );
    assert_error(
        transform_str(
            sheet(r#"<xsl:key name="k" match="current()" use="b"/>"#),
            "<doc/>",
        ),
        ErrorCategory::InvalidInput,
        "xsl:key match must not use current()",
        "",
    );
    assert_error(
        transform_str(sheet(r#"<xsl:key name="k" match="a"/>"#), "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:key requires name, match, and use attributes",
        "",
    ); // no use

    // A well-formed key is accepted.
    assert!(
        transform_str(
            sheet(r#"<xsl:key name="k" match="a" use="@id"/>"#),
            "<doc/>"
        )
        .is_ok()
    );

    // §12.2: key() takes two arguments and its first must name a declared key.
    let with_key = |call: &str| {
        format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:key name="k" match="a" use="@id"/><xsl:template match="/"><xsl:value-of select="{call}"/></xsl:template></xsl:stylesheet>"#
        )
    };
    assert_error(
        transform_str(with_key("key('k')"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'key': got 1",
        "",
    ); // one arg
    assert_error(
        transform_str(with_key("key('k','a','b')"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'key': got 3",
        "",
    ); // three args
    assert_error(
        transform_str(with_key("key('nope','a')"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "key() references an undeclared key",
        "",
    ); // undeclared
    assert_error(
        transform_str(with_key("count(key('k'))"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "wrong number of arguments for host function 'key': got 1",
        "",
    ); // nested one arg
    assert_error(
        transform_str(with_key("count(key('nope','a'))"), "<doc/>"),
        ErrorCategory::InvalidInput,
        "key() references an undeclared key",
        "",
    ); // nested undeclared
    assert!(transform_str(with_key("key('k','x')"), "<doc/>").is_ok());
}

#[test]
fn malformed_key_definition_is_a_compile_error_even_when_unused() {
    // §12.2: a syntactically malformed use/match expression is a static error, signaled when the
    // stylesheet is compiled, whether or not the key is ever consulted. (The expensive index
    // *build* remains lazy; only the cheap syntax check is eager.)
    let sheet = format!(
        r#"{HEADER}<xsl:key name="k" match="i" use="1 +"/>
        <xsl:template match="/"><out>ok</out></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<r><i/></r>"),
        ErrorCategory::InvalidInput,
        "xsl:key use is not a valid expression",
        "",
    );
}

#[test]
fn used_key_with_a_bad_definition_surfaces_the_deferred_error() {
    // Consulting the key forces its lazy build; the malformed `use` expression then fails, and the
    // error is surfaced even though the `key()` call here is nested inside `count(...)` (the
    // deferred-error path).
    let sheet = format!(
        r#"{HEADER}<xsl:key name="k" match="i" use="1 +"/>
        <xsl:template match="/"><out><xsl:value-of select="count(key('k', 'x'))"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<r><i/></r>"),
        ErrorCategory::InvalidInput,
        "xsl:key use is not a valid expression",
        "",
    );
}

#[test]
fn key_single_arg_generate_id_and_param_defaults() {
    let sheet = format!(
        r#"{HEADER}<xsl:key name="k" match="i" use="@id"/>
        <xsl:template match="/"><out>
        <a><xsl:value-of select="count(key('k','1'))"/></a>
        <b><xsl:value-of select="generate-id(//i)"/></b>
        <c><xsl:call-template name="t"/></c>
        </out></xsl:template>
        <xsl:template name="t"><xsl:param name="p">dflt</xsl:param><xsl:value-of select="$p"/></xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, r#"<r><i id="1"/></r>"#);
    // key() looks up the matching node by its use value.
    assert!(out.contains("<a>1</a>"), "{out}");
    // generate-id of a node set returns a non-empty id.
    assert!(out.contains("<b>id"), "{out}");
    // A param with no supplied value uses its default.
    assert!(out.contains("<c>dflt</c>"), "{out}");
}

#[test]
fn key_function_looks_up_nodes_by_use_value() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:key name="by-id" match="item" use="@id"/>
        <xsl:template match="/"><out><xsl:for-each select="/doc/ref"><xsl:value-of select="key('by-id', @target)/name"/>;</xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &sheet,
            r#"<doc><item id="a"><name>A</name></item><item id="b"><name>B</name></item><ref target="b"/><ref target="a"/></doc>"#
        ),
        "<out>B;A;</out>"
    );
}
