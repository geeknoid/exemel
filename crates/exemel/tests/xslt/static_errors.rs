//! Tests for static errors reported while compiling a stylesheet.

#![expect(
    clippy::assertions_on_result_states,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::assert_error;
use exemel::ErrorCategory;
use exemel::dom::Document;

use crate::support::{HEADER, compile, transform_str, xml_output_stylesheet, xslt};
use crate::xslt_collected::CollectTransform as _;
use exemel::stream::adapters::StringEventReader;

#[test]
fn static_stylesheet_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §2.2: version is required on xsl:stylesheet / xsl:transform.
    let no_version = format!(
        r#"<xsl:stylesheet xmlns:xsl="{xsl}"><xsl:template match="/"><r/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&no_version, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:stylesheet is missing the required version attribute",
        "",
    );

    // §2.2: a top-level element in the null namespace is an error (non-null namespaces are ignored).
    let null_ns_top = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><out>data</out><xsl:template match="/"><r/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&null_ns_top, "<doc/>"),
        ErrorCategory::InvalidInput,
        "top-level element must not be in the null namespace",
        "",
    );
    let ns_top = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:e="urn:e"><e:data/><xsl:template match="/"><r/></xsl:template></xsl:stylesheet>"#
    );
    assert!(transform_str(&ns_top, "<doc/>").is_ok());

    // §5.5: priority must be a real number.
    for priority in ["1,0", "+", "."] {
        let bad_priority = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/" priority="{priority}"><r/></xsl:template></xsl:stylesheet>"#
        );
        assert_error(
            transform_str(&bad_priority, "<doc/>"),
            ErrorCategory::InvalidInput,
            "xsl:template priority is not a real number",
            "",
        );
    }
    let good_priority = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/" priority="-1.5"><r/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&good_priority, "<doc/>"), "<r></r>");
}

#[test]
fn non_avt_name_attributes_must_be_qnames() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §6/§11: variable/param/with-param/call-template/template names are QNames, not AVTs.
    let bad = [
        r#"<xsl:template match="/"><xsl:variable name="{@ref}" select="1"/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:call-template name="a:b:c"/></xsl:template>"#,
        r#"<xsl:template name="9bad"><o/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "",
            &format!("should reject: {body}"),
        );
    }
}

#[test]
fn unexpected_attributes_on_xsl_elements_are_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let bad = [
        r#"<xsl:template match="/"><xsl:text bogus="1">x</xsl:text></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:comment name="c">x</xsl:comment></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:value-of select="1" nope="y"/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "unexpected attribute",
            &format!("should reject: {body}"),
        );
    }
    // Foreign-namespaced attributes on an XSLT element are permitted (no error).
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns:x="urn:x"><xsl:template match="/" x:hint="a"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<r/>").is_ok(),
        "foreign-namespaced attribute must be accepted"
    );
}

#[test]
fn variable_template_output_static_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let bad = [
        // §11.2: a binding must not have both select and content.
        r#"<xsl:template match="/"><xsl:variable name="v" select="1">x</xsl:variable></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:param name="p" select="1">x</xsl:param></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:with-param name="p" select="1"><![CDATA[x]]></xsl:with-param></xsl:template>"#,
        // §5.3: xsl:template requires match or name.
        r"<xsl:template><o/></xsl:template>",
        // §16: xsl:output enumerated values.
        r#"<xsl:output standalone="foo"/><xsl:template match="/"><o/></xsl:template>"#,
        r#"<xsl:output indent="sure"/><xsl:template match="/"><o/></xsl:template>"#,
        r#"<xsl:output method="bogus"/><xsl:template match="/"><o/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "",
            &format!("should reject: {body}"),
        );
    }
    // Forward-compatible mode tolerates the invalid output value.
    let fwd = format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="{xsl}"><xsl:output indent="sure"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&fwd, "<r/>").is_ok(),
        "forward-compat tolerates invalid output value"
    );

    let comment_only_binding = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:variable name="v" select="'ok'"><!-- ignored for the select/content conflict check --></xsl:variable><xsl:value-of select="$v"/></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&comment_only_binding, "<r/>"), "ok");
}

#[test]
fn choose_without_when_and_bad_top_level_are_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §9.2: xsl:choose must contain at least one xsl:when.
    let choose = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:choose><xsl:otherwise>x</xsl:otherwise></xsl:choose></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&choose, "<r/>"),
        ErrorCategory::InvalidInput,
        "xsl:choose requires at least one xsl:when",
        "choose without when must error",
    );
    // §2.2: an XSLT instruction (or unknown xsl element) used as a top-level element is an error.
    for top in [
        "<xsl:message>m</xsl:message>",
        "<xsl:fallback/>",
        "<xsl:if test='1'/>",
    ] {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{top}<xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
        );
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "unexpected top-level XSLT element",
            &format!("top-level {top} must error"),
        );
    }
    // A valid choose (with when) is accepted.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:choose><xsl:when test="1">a</xsl:when></xsl:choose></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&ok, "<r/>"), "a");
}

#[test]
fn cdata_section_elements_and_sort_ordering_are_validated() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §16: cdata-section-elements is a list of QNames.
    let cdata = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:output cdata-section-elements=":foo"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&cdata, "<r/>"),
        ErrorCategory::InvalidInput,
        "cdata-section-elements must be a list of QNames",
        "invalid cdata-section-elements QName must error",
    );
    // §10: xsl:sort must be the first child of xsl:for-each.
    let sort = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:for-each select="*"><xsl:variable name="v" select="1"/><xsl:sort select="."/></xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sort, "<r><a/></r>"),
        ErrorCategory::InvalidInput,
        "xsl:sort must be the first child of xsl:for-each",
        "xsl:sort after content must error",
    );
    // A leading xsl:sort is fine.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:for-each select="*"><xsl:sort select="."/><o/></xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<r><a/></r>").is_ok(),
        "leading xsl:sort must be accepted"
    );
}

#[test]
fn current_in_pattern_and_variable_in_key_are_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §12.4: current() must not appear in a match pattern.
    let cur = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="a[current()]"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&cur, "<a/>"),
        ErrorCategory::InvalidInput,
        "current() must not be used in a match pattern",
        "current() in a pattern must error",
    );
    // §12.2: xsl:key match/use must not contain a variable reference.
    let kv = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:variable name="v" select="1"/><xsl:key name="k" match="a" use="$v"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&kv, "<a/>"),
        ErrorCategory::InvalidInput,
        "xsl:key match/use must not contain a variable reference",
        "variable in xsl:key use must error",
    );
    // A pattern whose literal string merely contains the text 'current(' is not a call.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="a[@n='current()']"><o/></xsl:template><xsl:template match="/"><x/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<a/>").is_ok(),
        "current() inside a string literal is fine"
    );
}

#[test]
fn boolean_attributes_and_empty_sort_are_validated() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    let bad = [
        // §16.4: disable-output-escaping must be 'yes' or 'no'.
        r#"<xsl:template match="/"><xsl:text disable-output-escaping="YES">x</xsl:text></xsl:template>"#,
        r#"<xsl:template match="/"><o><xsl:value-of select="'x'" disable-output-escaping="maybe"/></o></xsl:template>"#,
        // §13: xsl:message terminate must be 'yes' or 'no'.
        r#"<xsl:template match="/"><xsl:message terminate="always">m</xsl:message></xsl:template>"#,
        // §10: xsl:sort must be empty.
        r#"<xsl:template match="/"><xsl:for-each select="*"><xsl:sort>x</xsl:sort></xsl:for-each></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r><a/></r>"),
            ErrorCategory::InvalidInput,
            "",
            &format!("should reject: {body}"),
        );
    }
}

#[test]
fn misplaced_instructions_are_rejected_in_strict_mode() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §10/§11/§2.6.2: xsl:sort/param/with-param/include placement is enforced in strict 1.0 mode.
    let bad = [
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{X}"><xsl:template match="/"><p><xsl:sort select="."/></p></xsl:template></xsl:stylesheet>"#,
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{X}"><xsl:template match="/"><p><xsl:param name="x"/></p></xsl:template></xsl:stylesheet>"#,
    ];
    for tmpl in bad {
        let sheet = tmpl.replace("{X}", xsl);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "is not allowed here",
            &format!("should reject: {tmpl}"),
        );
    }
    // §2.5: forward-compatible mode (version != 1.0) tolerates a misplaced element (fallback path).
    let fwd = format!(
        r#"<xsl:stylesheet version="1.5" xmlns:xsl="{xsl}"><xsl:template match="/"><p><xsl:sort select="."/>ok</p></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&fwd, "<r/>").is_ok(),
        "forward-compat must not reject placement"
    );
}

#[test]
fn unresolved_named_references_are_errors() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §6: xsl:call-template must name a defined template.
    let call = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:call-template name="ghost"/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&call, "<r/>"),
        ErrorCategory::InvalidInput,
        "xsl:call-template names an undefined template 'ghost'",
        "call to undefined template must error",
    );
    // §7.1.4: use-attribute-sets must name a defined attribute-set.
    let uas = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:element name="o" use-attribute-sets="nope"/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&uas, "<r/>"),
        ErrorCategory::InvalidInput,
        "use-attribute-sets names an undefined attribute-set 'nope'",
        "undefined attribute-set reference must error",
    );
    // Defined references are accepted.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:attribute-set name="s"><xsl:attribute name="a">1</xsl:attribute></xsl:attribute-set><xsl:template match="/"><xsl:call-template name="t"/></xsl:template><xsl:template name="t"><xsl:element name="o" use-attribute-sets="s"/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<r/>").is_ok(),
        "defined references must be accepted"
    );
}

#[test]
fn enumerated_and_name_attribute_values_are_validated() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §10/§7.7/§7.6.3/§5.7: out-of-range enum values and invalid names are static errors.
    let bad = [
        r#"<xsl:template match="/"><xsl:for-each select="*"><xsl:sort order="backwards"/></xsl:for-each></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:for-each select="*"><xsl:sort case-order="unknown"/></xsl:for-each></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:for-each select="*"><xsl:sort data-type="bogus"/></xsl:for-each></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:number level="unknown"/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:number letter-value="unknown"/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:processing-instruction name="xml">x</xsl:processing-instruction></xsl:template>"#,
        r#"<xsl:template match="/" mode="::"><o/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r><a/></r>"),
            ErrorCategory::InvalidInput,
            "",
            &format!("should reject: {body}"),
        );
    }
    // A computed (AVT) sort order is not statically rejected.
    let avt = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:for-each select="*"><xsl:sort order="{{'ascending'}}"/><o/></xsl:for-each></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&avt, "<r><a/></r>").is_ok(),
        "AVT order must not be statically rejected"
    );
}

#[test]
fn malformed_attribute_value_templates_are_rejected() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §7.6.2: an unterminated '{' or an undoubled '}' in an AVT is a static error.
    let bad = [
        r#"<xsl:template match="/"><o a="{.//x"/></xsl:template>"#,
        r#"<xsl:template match="/"><o a="first}last"/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:element name="{local-name()"/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "attribute value template",
            &format!("should reject: {body}"),
        );
    }
    // Doubled braces and a well-formed expression are accepted.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o a="{{{{lit}}}}" b="{{name()}}"/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<r/>").is_ok(),
        "valid AVT must be accepted"
    );
}

#[test]
fn required_instruction_attributes_are_enforced() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §17: a missing required attribute on an XSLT instruction is a must-signal static error.
    let bad = [
        r#"<xsl:template match="/"><xsl:call-template/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:element>x</xsl:element></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:copy-of/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:value-of/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:for-each>x</xsl:for-each></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:if>x</xsl:if></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:variable/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:processing-instruction/></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "requires a",
            &format!("should reject: {body}"),
        );
    }
}

#[test]
fn decimal_format_and_attribute_set_validation() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §12.3: single-character control attributes must be one character.
    let multi = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:decimal-format decimal-separator="xx"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&multi, "<r/>"),
        ErrorCategory::InvalidInput,
        "xsl:decimal-format decimal-separator must be a single character",
        "multi-char separator must error",
    );
    // §12.3: same-named decimal-format declared twice with conflicting values is an error.
    let dup = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:decimal-format name="d" infinity="Inf"/><xsl:decimal-format name="d" infinity="Other"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&dup, "<r/>"),
        ErrorCategory::InvalidInput,
        "duplicate xsl:decimal-format with conflicting values",
        "conflicting duplicate must error",
    );
    // Declaring the same decimal-format twice with identical values is allowed.
    let same = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:decimal-format name="d" infinity="Inf"/><xsl:decimal-format name="d" infinity="Inf"/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&same, "<r/>").is_ok(),
        "identical duplicate is allowed"
    );
    // A single custom default decimal-format is allowed (must not conflict with the implicit default).
    let custom_default = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:decimal-format decimal-separator=","/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&custom_default, "<r/>").is_ok(),
        "custom default is allowed"
    );
    // §7.1.4: xsl:attribute-set requires a name.
    let noname = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:attribute-set/><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&noname, "<r/>"),
        ErrorCategory::InvalidInput,
        "xsl:attribute-set requires a name attribute",
        "attribute-set without name must error",
    );
}

#[test]
fn stylesheet_containers_reject_text_and_cdata_but_accept_whitespace() {
    for container in ["stylesheet", "transform"] {
        for content in ["not allowed", "<![CDATA[not allowed]]>"] {
            let source = format!(
                "<xsl:{container} version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
                 {content}<xsl:template match='/'><out/></xsl:template></xsl:{container}>"
            );
            let nested = format!(
                "{HEADER}<xsl:template match='/'><xsl:{container} version='1.0'>\
                 {content}</xsl:{container}></xsl:template></xsl:stylesheet>"
            );
            for source in [source, nested] {
                let error = compile(&source).unwrap_err();
                assert!(
                    error.to_string().contains("character data not allowed"),
                    "{error}"
                );
            }
        }
        let source = format!(
            "<xsl:{container} version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
             \t\n<![CDATA[ \t\n]]><xsl:template match='/'><out/></xsl:template></xsl:{container}>"
        );
        assert_eq!(xslt(&source, "<r/>"), "<out></out>");
    }
}

#[test]
fn instruction_content_models_are_enforced() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §5.4/§7.5/§7.6/§9.2/§7.1.3: element-only content models reject disallowed children.
    let bad = [
        // apply-templates admits only sort/with-param.
        r#"<xsl:template match="/"><xsl:apply-templates><xsl:template match="a"/></xsl:apply-templates></xsl:template>"#,
        // call-template admits only with-param (not sort).
        r#"<xsl:template match="/"><xsl:call-template name="x"><xsl:sort/></xsl:call-template></xsl:template>"#,
        // choose admits only when/otherwise (not a literal element).
        r#"<xsl:template match="/"><xsl:choose><hello/></xsl:choose></xsl:template>"#,
        // xsl:text admits no child elements.
        r#"<xsl:template match="/"><xsl:text>a<b/>c</xsl:text></xsl:template>"#,
    ];
    for body in bad {
        let sheet =
            format!(r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}">{body}</xsl:stylesheet>"#);
        assert_error(
            transform_str(&sheet, "<r/>"),
            ErrorCategory::InvalidInput,
            "disallowed child of",
            &format!("should reject: {body}"),
        );
    }
    // attribute-set admits only xsl:attribute.
    let bad_set = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:attribute-set name="s"><lit/></xsl:attribute-set><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&bad_set, "<r/>"),
        ErrorCategory::InvalidInput,
        "disallowed child of xsl:attribute-set",
        "attribute-set with a literal child must error",
    );
    // A valid choose is accepted.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><xsl:choose><xsl:when test="true()">t</xsl:when><xsl:otherwise>o</xsl:otherwise></xsl:choose></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&ok, "<r/>"), "t");
}

#[test]
fn undeclared_prefix_in_prefix_lists_is_an_error() {
    let xsl = "http://www.w3.org/1999/XSL/Transform";
    // §14.1 / §7.1.1: a token in extension-element-prefixes / exclude-result-prefixes
    // must be a namespace prefix declared in scope; an undeclared prefix is a static error.
    let ext = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" extension-element-prefixes="undef"><xsl:template match="/"><o/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&ext, "<r/>"),
        ErrorCategory::InvalidInput,
        "undeclared namespace prefix 'undef' in extension-element-prefixes",
        "undeclared extension prefix must error",
    );
    let exc = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}"><xsl:template match="/"><o xsl:exclude-result-prefixes="undef"/></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&exc, "<r/>"),
        ErrorCategory::InvalidInput,
        "undeclared namespace prefix 'undef' in exclude-result-prefixes",
        "undeclared exclude prefix must error",
    );
    // A declared prefix (and #default) is accepted.
    let ok = format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="{xsl}" xmlns="urn:default" xmlns:e="urn:e" extension-element-prefixes="e #default"><xsl:template match="/"><o xmlns=""/></xsl:template></xsl:stylesheet>"#
    );
    assert!(
        transform_str(&ok, "<r/>").is_ok(),
        "declared prefix must be accepted"
    );
}

#[test]
fn name_attribute_with_undeclared_prefix_is_error() {
    // §2.4: a prefixed name QName must use a declared namespace prefix.
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/"><xsl:call-template name="my:t"/></xsl:template>
        <xsl:template name="my:t"><x/></xsl:template>
        </xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&sheet, "<doc/>"),
        ErrorCategory::InvalidInput,
        "xsl:call-template name uses an undeclared namespace prefix",
        "",
    );
}

#[test]
fn required_static_errors_are_not_silently_ignored() {
    for body in [
        r#"<xsl:template match="/"><xsl:value-of select=".">text</xsl:value-of></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:apply-imports><xsl:fallback/></xsl:apply-imports></xsl:template>"#,
        r#"<xsl:template name="named" mode="m"/>"#,
        r#"<xsl:template match="/">text<xsl:param name="late"/></xsl:template>"#,
        r#"<xsl:template match="/"><xsl:for-each select="*">text<xsl:sort/></xsl:for-each></xsl:template>"#,
        r#"<xsl:template match="/"><out/><xsl:param name="late"/></xsl:template>"#,
        r#"<xsl:template match="/"/>top-level text"#,
    ] {
        assert_error(
            compile(xml_output_stylesheet(body)),
            ErrorCategory::InvalidInput,
            "",
            body,
        );
    }

    let forwards = xml_output_stylesheet(
        r#"<xsl:template match="/"><xsl:apply-imports><xsl:new><xsl:fallback/></xsl:new></xsl:apply-imports></xsl:template>"#,
    )
    .replace("version=\"1.0\"", "version=\"2.0\"");
    assert_error(
        compile(forwards),
        ErrorCategory::InvalidInput,
        "disallowed child of xsl:apply-imports",
        "accepted invalid apply-imports content",
    );
    assert_error(
        compile(
            xml_output_stylesheet(r#"<xsl:template match="/"/>"#).replace(
                "<xsl:stylesheet version",
                "<xsl:stylesheet mode=\"invalid\" version",
            ),
        ),
        ErrorCategory::InvalidInput,
        "unexpected attribute on xsl:stylesheet",
        "accepted an unexpected stylesheet attribute",
    );
    assert!(
        compile(xml_output_stylesheet(
            r#"<xsl:template match="/"><!-- comment --> <xsl:param name="first"/><xsl:text>text</xsl:text></xsl:template>"#
        ))
        .is_ok(),
        "rejected a correctly positioned template parameter"
    );
}

#[test]
fn reserved_element_namespace_and_unbound_default_directives_fail() {
    let source = Document::parse(StringEventReader::from_str(
        r#"<r ns="http://www.w3.org/2000/xmlns/"/>"#,
    ))
    .unwrap();
    for namespace in ["http://www.w3.org/2000/xmlns/", "{/r/@ns}"] {
        let sheet = compile(xml_output_stylesheet(&format!(
            r#"<xsl:template match="/"><xsl:element name="bad" namespace="{namespace}"/></xsl:template>"#
        ))).unwrap();
        let error = sheet.collect_transform(&source).unwrap_err();
        assert!(error.to_string().contains("reserved xmlns namespace"));
    }
    for directive in ["extension-element-prefixes", "exclude-result-prefixes"] {
        let sheet = format!(
            r##"<x xsl:version="1.0" xsl:{directive}="#default" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"##
        );
        assert_error(
            compile(sheet),
            ErrorCategory::InvalidInput,
            "undeclared namespace prefix '#default'",
            &format!("accepted unbound #default in {directive}"),
        );
        let sheet = format!(
            r##"<x xmlns="urn:bound" xsl:version="1.0" xsl:{directive}="#default" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"/>"##
        );
        assert!(
            compile(sheet).is_ok(),
            "rejected bound #default in {directive}"
        );
    }
}
