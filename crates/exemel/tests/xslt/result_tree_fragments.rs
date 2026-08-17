//! Tests for result tree fragments and their conversions.

#![expect(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use crate::support::{HEADER, P_NAMESPACE_HEADER, checked_output, compile, transform_str, xslt};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

#[test]
fn absolute_paths_in_fragment_predicates_use_the_fragment_root() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:variable name="fragment"><a>fragment</a><b/></xsl:variable>
        <xsl:value-of select="exsl:node-set($fragment)/a[/b]"/>
        <xsl:text>:</xsl:text>
        <xsl:for-each select="exsl:node-set($fragment)/a">
          <xsl:value-of select="/a"/><xsl:text>:</xsl:text>
          <xsl:value-of select="count(/b)"/><xsl:text>:</xsl:text>
          <xsl:value-of select="generate-id(/) = generate-id(exsl:node-set($fragment))"/>
        </xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<r/>"), "fragment:fragment:1:true");
}

#[test]
fn boolean_of_result_tree_fragment_is_always_true() {
    // XSLT 1.0 §11.1: an RTF has one root node, so even an empty fragment is true.
    let sheet = format!(
        r#"{HEADER}
        <xsl:variable name="empty"><xsl:value-of select="''"/></xsl:variable>
        <xsl:variable name="full">x</xsl:variable>
        <xsl:template match="/"><out><a><xsl:value-of select="boolean($empty)"/></a><b><xsl:value-of select="boolean($full)"/></b></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out><a>true</a><b>true</b></out>");
}

#[test]
fn variable_and_param_result_tree_fragments() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:param name="unused">top</xsl:param>
        <xsl:variable name="body">body<xsl:value-of select="/doc/name"/><xsl:text>!</xsl:text></xsl:variable>
        <xsl:template match="/">
            <xsl:call-template name="emit"><xsl:with-param name="p">param<xsl:value-of select="/doc/@id"/></xsl:with-param></xsl:call-template>
        </xsl:template>
        <xsl:template name="emit"><xsl:param name="p"/><out><xsl:value-of select="$body"/>:<xsl:value-of select="$p"/></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, r#"<doc id="4"><name>X</name></doc>"#),
        "<out>bodyX!:param4</out>"
    );
}

#[test]
fn rtf_string_value_excludes_markup_comments_pis_and_attributes() {
    // The fragment's string value is accumulated as its character data is written rather than
    // re-derived from the parsed fragment, so it must still match the XPath string value:
    // element and attribute markup, comments and processing instructions contribute nothing,
    // while text, CDATA and disable-output-escaping text all do.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:variable name="f">
                <e a="attr-not-in-string-value">one<n b="also-not">two</n></e>
                <xsl:comment>comment-not-in-string-value</xsl:comment>
                <xsl:processing-instruction name="pi">pi-not-in-string-value</xsl:processing-instruction>
                <xsl:text disable-output-escaping="yes">&lt;raw&gt;</xsl:text>
                <xsl:value-of select="/r/@v"/>
            </xsl:variable>
            <xsl:value-of select="$f"/>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    // `<raw>` is the fragment's string value; emitting it with value-of escapes it again, since
    // disable-output-escaping applies to the fragment's own serialization, not to this one.
    assert_eq!(xslt(&sheet, r#"<r v="four"/>"#), "onetwo&lt;raw&gt;four");
}

#[test]
fn rtf_string_value_matches_node_set_string_value() {
    // The accumulated string value and the string value of the reified fragment are two
    // computations of the same thing; they must agree.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:variable name="f"><a>x</a><!--c--><b>y<c>z</c></b></xsl:variable>
            <xsl:value-of select="$f"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="string(exsl:node-set($f))" xmlns:exsl="http://exslt.org/common"/>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<r/>");
    let (accumulated, reified) = out.split_once('|').expect("both halves emitted");
    assert_eq!(accumulated, "xyz");
    assert_eq!(accumulated, reified);
}

#[test]
fn node_set_of_rtf_is_navigable() {
    // §11.1 EXSLT node-set() exposes an RTF as a navigable node-set.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common" extension-element-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="rtf"><a><b>X</b><b>Y</b></a></xsl:variable>
          <out><xsl:for-each select="exsl:node-set($rtf)/a/b"><i><xsl:value-of select="."/></i></xsl:for-each></out>
          <c><xsl:value-of select="count(exsl:node-set($rtf)/a/b)"/></c>
          <p><xsl:value-of select="exsl:node-set($rtf)/a/b[2]"/></p>
        </xsl:template>
        </xsl:stylesheet>"#;
    let out = xslt(sheet, "<doc/>");
    assert_eq!(out, "<out><i>X</i><i>Y</i></out><c>2</c><p>Y</p>");
}

#[test]
fn apply_templates_over_a_node_set_fragment_uses_user_templates() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="f"><item>a</item></xsl:variable>
          <out><xsl:apply-templates select="exsl:node-set($f)/*"/></out>
        </xsl:template>
        <xsl:template match="*"><x/></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(xslt(sheet, "<doc/>"), "<out><x></x></out>");
}

#[test]
fn apply_templates_over_a_node_set_fragment_uses_user_templates_among_many() {
    let mut fillers = String::new();
    for i in 0..8 {
        write!(
            fillers,
            r#"<xsl:template match="filler{i}"><filler/></xsl:template>"#
        )
        .unwrap();
    }
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
        <xsl:variable name="global"><item>g1</item><item>g2</item></xsl:variable>
        <xsl:template match="/">
          <xsl:variable name="local"><item>l1</item><item>l2</item></xsl:variable>
          <out><xsl:apply-templates select="exsl:node-set($local)/item"/></out>
          <out><xsl:apply-templates select="exsl:node-set($global)/item"/></out>
          <out><xsl:apply-templates select="exsl:node-set($local)/item"/></out>
        </xsl:template>
        <xsl:template match="item[1]"><first><xsl:value-of select="."/></first></xsl:template>
        {fillers}
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<doc/>"),
        "<out><first>l1</first>l2</out><out><first>g1</first>g2</out><out><first>l1</first>l2</out>"
    );
}

#[test]
fn variable_rtf_string_value_includes_conditional_content() {
    // A variable whose body uses xsl:if / literal result elements must have the full
    // instantiated text as its string-value.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:variable name="v"><xsl:for-each select="/r/i"><xsl:if test=". != 'skip'"><b><xsl:value-of select="."/></b></xsl:if></xsl:for-each></xsl:variable>
            <out><xsl:value-of select="$v"/></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><i>a</i><i>skip</i><i>b</i></r>"),
        "<out>ab</out>"
    );
}

#[test]
fn fragments_are_not_node_sets_for_apply_templates_or_for_each() {
    for instruction in ["for-each", "apply-templates"] {
        let sheet = format!(
            r#"{HEADER}
            <xsl:template match="/">
                <xsl:variable name="frag"><item>bad</item></xsl:variable>
                <xsl:{instruction} select="$frag"/>
            </xsl:template>
            </xsl:stylesheet>"#
        );
        let error = transform_str(&sheet, "<doc/>").unwrap_err();
        assert!(error.to_string().contains("node-set"), "{error}");
    }
}

#[test]
fn rtf_copy_of_copies_nodes_not_only_string_value() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:variable name="v"><a>t</a></xsl:variable><out><xsl:copy-of select="$v"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out><a>t</a></out>");
}

/// Fragment attributes preserve whitespace and markup-significant characters verbatim.
#[test]
fn fragment_attribute_keeps_the_exact_characters_it_was_given() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="frag">
            <a><xsl:attribute name="v"><xsl:value-of select="/doc/@v"/></xsl:attribute></a>
          </xsl:variable>
          <r><xsl:value-of select="string-length(exsl:node-set($frag)/a/@v)"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="translate(exsl:node-set($frag)/a/@v, '&#9;&#10;&#13;', 'TNR')"/>
          </r>
        </xsl:template>
        </xsl:stylesheet>"#;
    // The source attribute holds `<&"` then tab, newline, carriage return, then `>`: eight
    // characters, every one of which the round trip had to encode and decode to survive.
    let source = "<doc v=\"&lt;&amp;&quot;&#9;&#10;&#13;&gt;\"/>";
    assert_eq!(xslt(sheet, source), "<r>7|&lt;&amp;\"TNR&gt;</r>");
}

/// Fragment comments and processing instructions retain §7.4/§7.5 recovery and remain visible to
/// `node-set()`.
#[test]
fn fragment_carries_comments_and_processing_instructions() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="frag">
            <xsl:comment>a--b-</xsl:comment>
            <xsl:processing-instruction name="pi">go?&gt;on</xsl:processing-instruction>
          </xsl:variable>
          <r>
            <xsl:value-of select="count(exsl:node-set($frag)/comment())"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="exsl:node-set($frag)/comment()"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="exsl:node-set($frag)/processing-instruction('pi')"/>
            <xsl:text>|</xsl:text>
            <xsl:copy-of select="$frag"/>
          </r>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<r>1|a- -b- |go? &gt;on|<!--a- -b- --><?pi go? >on?></r>"
    );
}

/// A prefix declared on a fragment element must be in scope for its descendants, which is the
/// ancestor lookup the direct build performs in place of the reader's namespace stack. The
/// unprefixed element under the default-namespace declaration checks the same lookup for the
/// default namespace.
#[test]
fn fragment_resolves_a_prefix_declared_on_an_ancestor_within_it() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common" xmlns:p="urn:p" xmlns:d="urn:d"
        exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="frag"><p:outer xmlns="urn:d"><p:inner/><plain/></p:outer></xsl:variable>
          <r>
            <xsl:value-of select="count(exsl:node-set($frag)/p:outer/p:inner)"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="count(exsl:node-set($frag)/p:outer/d:plain)"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="count(exsl:node-set($frag)//plain)"/>
          </r>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        r#"<r xmlns:p="urn:p" xmlns:d="urn:d">1|1|0</r>"#
    );
}

/// A fragment's nodes are built straight into the workspace arena, so a namespace declared on one
/// of its top-level nodes must be resolved as the node is built and stay resolvable through
/// `node-set()`.
#[test]
fn result_tree_fragment_keeps_its_namespaces() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common" xmlns:p="urn:p" exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="frag"><p:a>one</p:a><b>two</b></xsl:variable>
          <r>
            <xsl:value-of select="count(exsl:node-set($frag)/p:a)"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="exsl:node-set($frag)/p:a"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="exsl:node-set($frag)/b"/>
            <xsl:text>|</xsl:text>
            <xsl:copy-of select="$frag"/>
          </r>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        r#"<r xmlns:p="urn:p">1|one|two|<p:a>one</p:a><b>two</b></r>"#
    );
}

/// A fragment need not be a single element: bare text and several top-level siblings hang directly
/// off the fragment's root, and both the string value and the node-set view of the result must
/// reflect that.
#[test]
fn result_tree_fragment_may_be_text_or_several_siblings() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common" exclude-result-prefixes="exsl">
        <xsl:template match="/">
          <xsl:variable name="text">bare text</xsl:variable>
          <xsl:variable name="many"><a>1</a>mid<a>2</a></xsl:variable>
          <r>
            <xsl:value-of select="$text"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="$many"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of select="count(exsl:node-set($many)/a)"/>
            <xsl:text>|</xsl:text>
            <xsl:copy-of select="$many"/>
          </r>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<doc/>"),
        "<r>bare text|1mid2|2|<a>1</a>mid<a>2</a></r>"
    );
}

/// A detached host keeps result-tree fragments outside source-tree queries and numbering.
#[test]
fn result_tree_fragment_stays_out_of_the_source_tree() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
          <xsl:for-each select="//item">
            <xsl:variable name="frag"><item/><item/></xsl:variable>
            <n><xsl:number level="any" count="item"/></n>
            <c><xsl:value-of select="count(//item)"/></c>
          </xsl:for-each>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    // Two source items: numbering and the global count must see exactly those two, never the four
    // extra <item> elements the two fragments create.
    assert_eq!(
        xslt(&sheet, "<doc><item/><item/></doc>"),
        "<n>1</n><c>2</c><n>2</n><c>2</c>"
    );
}

#[test]
fn empty_scalar_fragment_keeps_rtf_coercions() {
    let sheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:e="http://exslt.org/common"><xsl:output method="text"/><xsl:template match="/"><xsl:variable name="v"><empty/></xsl:variable><xsl:variable name="alias" select="$v"/><xsl:value-of select="boolean($alias)"/>|<xsl:value-of select="count($alias)"/>|<xsl:value-of select="e:object-type($alias)"/>|<xsl:value-of select="$alias = ''"/></xsl:template></xsl:stylesheet>"#,
    ).unwrap();
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    assert_eq!(checked_output(&sheet, &source), "true|1|RTF|true");
}

#[test]
fn transform_rtf_number_and_stylesheet_space_edges() {
    let rtf = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><xsl:variable name="v"><html><body><br/></body></html></xsl:variable><out><xsl:copy-of select="$v"/></out></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(rtf.contains("<br></br>"), "{rtf}");

    let number = transform_str(
        format!(
            r#"{P_NAMESPACE_HEADER}
                <xsl:template match="/"><out><xsl:number value="1234" grouping-size="0" grouping-separator=","/></out></xsl:template>
                </xsl:stylesheet>"#
        ),
        "<r/>",
    )
    .unwrap();
    assert!(number.contains(">1234</out>"), "{number}");

    let spaces = transform_str(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
                <xsl:template match="/" xml:space="preserve"> <out/> </xsl:template>
            </xsl:stylesheet>"#,
        "<r/>",
    )
    .unwrap();
    assert!(spaces.contains(" <out></out> "), "{spaces}");
}

#[test]
fn result_tree_fragment_with_multiple_doe_text_nodes_copies_raw_in_order() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
          <xsl:variable name="frag">
            <xsl:value-of disable-output-escaping="yes" select="'&lt;a/&gt;'"/>
            <xsl:text>|</xsl:text>
            <xsl:value-of disable-output-escaping="yes" select="'&lt;b/&gt;'"/>
          </xsl:variable>
          <out><xsl:copy-of select="$frag"/></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out><a/>|<b/></out>");
}
