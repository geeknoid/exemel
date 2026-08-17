//! Tests for `xsl:number`.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::xslt::{StylesheetOptions, TransformationOptions};

use crate::support::{
    HEADER, checked_output, compile, strip_default_decl, stylesheet_with_attributes, transform_str,
    xml_output_stylesheet, xslt,
};
use exemel::stream::adapters::StringEventReader;

fn num(value: &str, format: &str) -> String {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number value="{value}" format="{format}"/></xsl:template></xsl:stylesheet>"#
    );
    xslt(&sheet, "<d/>")
}

#[test]
fn default_numbering_distinguishes_namespace_prefixes() {
    let stylesheet = format!(
        r#"{HEADER}<xsl:template match="/"><out>
          <xsl:for-each select="/r/namespace::* | /r/i/namespace::*">
            <n><xsl:number/></n>
          </xsl:for-each>
        </out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&stylesheet, "<r xmlns:a='urn:a' xmlns:b='urn:b'><i/></r>"),
        "<out><n>1</n><n>1</n><n>1</n><n>1</n><n>1</n><n>1</n></out>"
    );
}

#[test]
fn number_level_multiple_default_count_uses_numbered_node_class() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.7: with level="multiple" and no count, only ancestor-or-self nodes of the SAME class as
    // the numbered node are counted — the differently-named root must not add a spurious level.
    let sheet = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output omit-xml-declaration="yes"/><xsl:template match="/"><out><xsl:for-each select="//chapter"><n><xsl:number level="multiple"/></n></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let data = "<book><chapter>a</chapter><chapter>b<chapter>b1</chapter><chapter>b2</chapter></chapter></book>";
    assert_eq!(
        xslt(&sheet, data),
        "<out><n>1</n><n>2</n><n>2.1</n><n>2.2</n></out>"
    );
}

#[test]
fn xsl_number_format_applies_prefix_and_suffix() {
    // §7.7.1: the format string's leading/trailing non-alphanumeric parts are a prefix/suffix
    // around the formatted number, for level="single"/"any"/value (not just "multiple").
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:for-each select="/r/i"><xsl:number level="any" format="(A) "/><xsl:value-of select="."/></xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r><i>a</i><i>b</i></r>"),
        "<out>(A) a(B) b</out>"
    );
}

#[test]
fn xsl_number_empty_count_pattern_is_error() {
    // §7.7: the xsl:number count pattern must be a non-empty, valid pattern.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number count=""/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:number count/from is not a valid pattern",
        "",
    );
}

#[test]
fn xsl_number_grouping_separator_must_be_single_char() {
    // §7.7: xsl:number grouping-separator is a single character; a multi-char literal is an error.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number level="any" grouping-size="2" grouping-separator="toobig"/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:number grouping-separator must be a single character",
        "",
    );
}

#[test]
fn computed_grouping_separator_requires_one_character() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:number value="12345"
        grouping-size="3" grouping-separator="{{/doc/@separator}}"/>
        </xsl:template></xsl:stylesheet>"#
    );
    for source in ["<doc separator='ab'/>", "<doc separator=''/>"] {
        let error = transform_str(&sheet, source).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("xsl:number grouping-separator must be a single character")
        );
    }
    assert_eq!(
        xslt(&sheet, "<doc separator='\u{1f33c}'/>"),
        "12\u{1f33c}345"
    );
}

#[test]
fn xsl_number_count_pattern_can_use_key_function() {
    // §7.7 / §12.2: an xsl:number count pattern may use key(); the pattern must be evaluated
    // through the key machinery, not the plain pattern evaluator.
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:key name="k" match="n" use="@flag"/>
        <xsl:template match="/doc"><out><xsl:apply-templates select="n"/></out></xsl:template>
        <xsl:template match="n"><xsl:number count="key('k','yes')" level="any" format="1 "/></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        xslt(
            sheet,
            r#"<doc><n flag="yes"/><n flag="no"/><n flag="yes"/></doc>"#
        ),
        "<out>1 1 2 </out>"
    );
}

#[test]
fn number_formats() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out><xsl:number value="2" format="a"/>:<xsl:number value="2" format="A"/>:<xsl:number value="2" format="i"/>:<xsl:number value="2" format="I"/>|<xsl:for-each select="/items/item"><xsl:number count="item" format="01"/>:<xsl:number value="position()" format="A"/>:<xsl:number value="position()" format="i"/>;</xsl:for-each></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<items><item/><item/><item/></items>"),
        "<out>b:B:ii:II|01:A:i;02:B:ii;03:C:iii;</out>"
    );
}

#[test]
fn number_grouping_attributes_are_honored() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <out><xsl:number value="12345" grouping-size="3" grouping-separator=","/></out>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(xslt(&sheet, "<doc/>"), "<out>12,345</out>");
}

#[test]
fn default_number_counts_only_same_name_siblings() {
    // With no count attribute, xsl:number counts only preceding siblings of the same
    // element type, so each differently-named element is numbered 1.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><out><xsl:for-each select="/r/*"><xsl:number/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<r><a/><b/><a/><b/></r>"),
        "<out>1,1,2,2,</out>"
    );
}

#[test]
fn xsl_number_formats_cover_edges() {
    // Alphabetic.
    assert_eq!(num("1", "a"), "a");
    assert_eq!(num("26", "a"), "z");
    assert_eq!(num("27", "a"), "aa");
    assert_eq!(num("28", "A"), "AB");
    assert_eq!(num("0", "a"), "0"); // value <= 0 falls back to the number
    assert_eq!(num("-3", "a"), "-3");
    // Roman.
    assert_eq!(num("4", "i"), "iv");
    assert_eq!(num("3999", "I"), "MMMCMXCIX");
    assert_eq!(num("4000", "i"), "4000"); // out of range
    assert_eq!(num("0", "i"), "0");
    // Zero-padded decimal.
    assert_eq!(num("7", "001"), "007");
    assert_eq!(num("-7", "01"), "-7");
    // Plain and unknown format tokens.
    assert_eq!(num("42", "1"), "42");
    // The lone non-alphanumeric token is both the first and last token (§7.7.1).
    assert_eq!(num("42", "?"), "?42?");
}

#[test]
fn xsl_number_empty_when_no_target_and_single_stops_at_from() {
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//leaf"><xsl:number count="d" from="stop"/>|<xsl:number count="missing"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&sheet, "<d><stop><sec><leaf/></sec></stop></d>"),
        "<out>|</out>"
    );
}

#[test]
fn xsl_number_levels_multiple_any_and_format_variants() {
    // level="multiple" numbers each ancestor-or-self matching count, outermost first.
    let sheet = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//li"><n><xsl:number level="multiple" count="li" format="1.1"/></n><xsl:text>;</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    // Nested lists: outer li(1) contains li(1.1), li(1.2); outer li(2).
    let src = "<doc><ol><li><ol><li/><li/></ol></li><li/></ol></doc>";
    assert_eq!(
        xslt(&sheet, src),
        "<out><n>1</n>;<n>1.1</n>;<n>1.2</n>;<n>2</n>;</out>"
    );

    // level="any" counts every matching node in document order across the tree.
    let any = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//x"><xsl:number level="any" count="x"/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&any, "<r><a><x/></a><x/><b><x/></b></r>"),
        "<out>1,2,3,</out>"
    );

    // level="any" with from= restarts the count after each from-matching node.
    let any_from = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//x"><xsl:number level="any" count="x" from="reset"/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&any_from, "<r><x/><x/><reset/><x/></r>"),
        "<out>1,2,1,</out>"
    );

    // A format string with a prefix and suffix wraps the whole list.
    let wrapped = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//i"><xsl:number level="multiple" count="s|i" format="(1.1)"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        xslt(&wrapped, "<d><s><i/></s></d>").contains("(1.1)"),
        "wrapped"
    );
}

#[test]
fn xsl_number_default_counting_and_edges() {
    // Default counting (no count/level): counts same-class element siblings, and skips
    // sibling nodes of other kinds (CDATA/text) via the counting-class check.
    let dflt = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="/r/item"><xsl:number/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&dflt, "<r><![CDATA[cd]]><item/>tx<item/></r>"),
        "<out>1,2,</out>"
    );

    // count with an ancestor match: the numbered node itself is not a section, but an
    // ancestor is.
    let anc = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//leaf"><xsl:number count="sec"/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&anc, "<d><sec><leaf/></sec><sec><leaf/></sec></d>"),
        "<out>1,2,</out>"
    );

    // count matching nothing yields 0.
    let none = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//leaf"><xsl:number count="nomatch"/></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&none, "<d><leaf/></d>"), "<out></out>");

    // level="any" without an explicit count counts same-class nodes across the tree.
    let any = format!(
        r#"{HEADER}<xsl:template match="p"><xsl:number level="any"/><xsl:text>,</xsl:text></xsl:template><xsl:template match="/"><out><xsl:apply-templates select="//p"/></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&any, "<r><p/><s><p/></s><p/></r>"),
        "<out>1,2,3,</out>"
    );

    // level="multiple" with a from= boundary stops the ancestor walk.
    let mult = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//li"><xsl:number level="multiple" count="li" from="body"/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&mult, "<doc><body><li/><li/></body></doc>"),
        "<out>1,2,</out>"
    );
}

#[test]
fn xsl_number_default_classes_count_the_same_as_a_per_target_walk() {
    // Default numbering (no count/from) is answered from a counting stream computed in one pass
    // per parent, rather than by walking to each target in turn. The two must agree everywhere the
    // walk had an answer, including its stranger corners — which is what this pins down.

    // Every node kind at once, at level="any": text and CDATA share a class, comments and PIs each
    // have their own, and elements are classed by expanded name. Each target is numbered within
    // its own class, so the counters advance independently.
    let any = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="//node()"><xsl:value-of select="name()"/><xsl:number level="any"/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(
            &any,
            "<r>t1<a/><!--c--><?pi?><a/><b/><![CDATA[t2]]><a/></r>"
        ),
        "<out>r1,1,a1,1,pi1,a2,b1,2,a3,</out>"
    );

    // Attributes have no preceding siblings, so their position is one (§7.7).
    let attrs = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="/r/i/@a"><xsl:number/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(
        xslt(&attrs, r#"<r><i a="x"/><i a="y"/></r>"#),
        "<out>1,1,</out>"
    );

    // Each external document has its own preceding/ancestor axes and counting streams.
    let secondary = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:for-each select="document('ext.xml')//thing"><xsl:number level="any"/><xsl:text>:</xsl:text><xsl:number/><xsl:text>,</xsl:text></xsl:for-each></out></xsl:template></xsl:stylesheet>"#
    );
    let resolver = |uri: &str| match uri {
        "ext.xml" => Some("<things><thing/><thing/><thing/></things>".to_string()),
        _ => None,
    };
    let options = TransformationOptions::new();
    assert_eq!(
        strip_default_decl(
            super::support::transform_str_with_documents(
                &secondary,
                "<r><thing/><thing/></r>",
                &StylesheetOptions::new(),
                &options,
                &resolver
            )
            .unwrap()
            .into_output()
        ),
        "<out>1:1,2:2,3:3,</out>"
    );
}

#[test]
fn number_counts_roots_attributes_and_pi_targets() {
    let source = Document::parse(StringEventReader::from_str(
        r#"<r a="a" b="b"><?one a?><?two b?><?one c?><!--first--><!--second--><x/><cut/><x/><x/></r>"#,
    )).unwrap();
    let sheet = compile(xml_output_stylesheet(r#"<xsl:template match="/"><out><xsl:number/>|<xsl:number level="multiple" count="/"/>|<xsl:for-each select="r/@*"><xsl:number/>:<xsl:number level="multiple" count="@*"/>:<xsl:number level="any" count="node()|/|@*"/>:<xsl:number level="any" count="node()|/|@*" from="r"/>;</xsl:for-each>|<xsl:for-each select="r/processing-instruction()"><xsl:number/>:<xsl:number level="any"/>;</xsl:for-each>|<xsl:for-each select="r/comment()"><xsl:number/>;</xsl:for-each></out></xsl:template>"#)).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        "<out>1|1|1:1:3:1;1:1:3:1;|1:1;1:1;2:2;|1;2;</out>"
    );
    for (count, from) in [("x", "cut"), ("x|missing", "cut|missing")] {
        let sheet = compile(xml_output_stylesheet(&format!(r#"<xsl:template match="/"><out><xsl:for-each select="r/*"><xsl:number level="any" count="{count}" from="{from}"/>;</xsl:for-each></out></xsl:template>"#))).unwrap();
        assert_eq!(checked_output(&sheet, &source), "<out>1;1;1;2;</out>");
    }
}

#[test]
fn level_any_numbers_follow_document_order_in_an_edited_source() {
    let mut source = Document::parse(StringEventReader::from_str("<r><x/><x/></r>")).unwrap();
    let root = source.document_element().unwrap().handle().as_node();
    // A prepended element is stored after the siblings it precedes in document order.
    let first = source.create_element("x").unwrap().into_handle().as_node();
    source.edit(root).unwrap().prepend_child(first).unwrap();
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:for-each select="r/x"><xsl:number level="any"/>:<xsl:number level="any" count="x"/>;</xsl:for-each></out></xsl:template>"#,
    ))
    .unwrap();
    assert_eq!(checked_output(&sheet, &source), "<out>1:1;2:2;3:3;</out>");
}

#[test]
fn number_uses_whole_format_tokens_and_both_outer_separators() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (format, expected) in [
        ("01", "05"),
        ("000010", "5"),
        ("000002", "5"),
        ("aZ", "5"),
        ("*", "*5*"),
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(r#"<xsl:template match="/"><out><xsl:number value="5" format="{format}"/></out></xsl:template>"#))).unwrap();
        assert_eq!(
            checked_output(&sheet, &source),
            format!("<out>{expected}</out>")
        );
    }
}

#[test]
fn number_boundaries_do_not_reset_siblings_and_empty_any_has_no_zero() {
    let source = Document::parse(StringEventReader::from_str(
        "<r><n/><boundary/><n/><boundary><n/></boundary><n/></r>",
    ))
    .unwrap();
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:for-each select="r//n"><xsl:number from="boundary"/><xsl:text>|</xsl:text></xsl:for-each></out></xsl:template>"#
    )).unwrap();
    assert_eq!(checked_output(&sheet, &source), "<out>1|2|1|3|</out>");
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:for-each select="r/*"><v><xsl:number level="any" count="boundary" format="(1)"/></v></xsl:for-each></out></xsl:template>"#
    )).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        "<out><v></v><v>(1)</v><v>(1)</v><v>(2)</v><v>(2)</v></out>"
    );
}

#[test]
fn number_recovery_uses_numeric_string_without_formatting() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (expression, expected) in [
        ("'1ab'", "NaN"),
        ("0 div 0", "NaN"),
        ("1 div 0", "Infinity"),
        ("-1 div 0", "-Infinity"),
        ("0.42", "0.42"),
        ("-0.42", "-0.42"),
        ("-1.6", "-1.6"),
        ("0", "0"),
        ("-0", "0"),
        ("/missing", "NaN"),
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/"><out><xsl:number value="{expression}" format="(001)" grouping-size="3" grouping-separator=","/></out></xsl:template>"#
        ))).unwrap();
        assert_eq!(
            checked_output(&sheet, &source),
            format!("<out>{expected}</out>"),
            "{expression}"
        );
    }
}

#[test]
fn number_values_do_not_saturate_at_machine_integer_bounds() {
    let source = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    for (value, format, expected) in [
        ("0.5", "1", "1"),
        ("1.5", "1", "2"),
        ("9223372036854775808", "1", "9223372036854775808"),
        ("18446744073709551616", "1", "18446744073709551616"),
        (
            "18446744073709551616",
            "(0000000000000000000001)",
            "(0018446744073709551616)",
        ),
        ("9223372036854775808", "A", "CRPXNLSKVLJFHH"),
        ("18446744073709551616", "a", "gkgwbylwrxtlpp"),
        ("18446744073709551616", "I", "18446744073709551616"),
    ] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/"><out><xsl:number value="{value}" format="{format}"/></out></xsl:template>"#
        ))).unwrap();
        assert_eq!(
            checked_output(&sheet, &source),
            format!("<out>{expected}</out>"),
            "{value} {format}"
        );
    }
    let sheet = compile(xml_output_stylesheet(
        r#"<xsl:template match="/"><out><xsl:number value="18446744073709551616" grouping-size="3" grouping-separator=","/></out></xsl:template>"#
    )).unwrap();
    assert_eq!(
        checked_output(&sheet, &source),
        "<out>18,446,744,073,709,551,616</out>"
    );
}

#[test]
fn stable_number_streams_match_dynamic_patterns_with_resets() {
    let source = "<root><item/><item/><reset/><item/><item/></root>";
    for level in ["single", "any"] {
        let stable = stylesheet_with_attributes(
            "",
            &format!(
                r#"<xsl:template match="/"><xsl:for-each select="/root/*"><xsl:number level="{level}" count="item" from="reset"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>"#
            ),
        );
        let dynamic = stylesheet_with_attributes(
            "",
            &format!(
                r#"<xsl:template match="/"><xsl:for-each select="/root/*"><xsl:number level="{level}" count="item[true()]" from="reset[true()]"/><xsl:text>,</xsl:text></xsl:for-each></xsl:template>"#
            ),
        );
        assert_eq!(
            transform_str(stable, source).unwrap(),
            transform_str(dynamic, source).unwrap(),
            "stable pattern changed {level} numbering"
        );
    }
}
