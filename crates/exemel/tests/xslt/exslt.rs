//! Tests for the built-in EXSLT extension function modules.

#![expect(clippy::unwrap_used, reason = "test code")]

use crate::support::assert_error;
use crate::support::{transform_str, xslt};
use exemel::ErrorCategory;

#[test]
fn module_arity_errors_fail_before_builtin_dispatch() {
    for expression in [
        "math:constant()",
        "math:constant('PI')",
        "math:constant('PI', 3, 4)",
        "math:sin()",
        "set:distinct()",
        "set:intersection(/r)",
        "str:padding()",
        "str:padding(1, '-', 'extra')",
        "str:concat()",
    ] {
        let stylesheet = format!(
            r#"<xsl:stylesheet version="1.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:math="http://exslt.org/math"
                xmlns:set="http://exslt.org/sets"
                xmlns:str="http://exslt.org/strings">
                <xsl:template match="/"><out><xsl:value-of select="{expression}"/></out></xsl:template>
                </xsl:stylesheet>"#
        );
        let error = transform_str(&stylesheet, "<r/>").unwrap_err();
        assert!(
            error.to_string().contains("wrong number of arguments"),
            "{expression}: {error}"
        );
    }
}

#[test]
fn invalid_dynamic_expressions_return_empty_node_sets_without_poisoning_valid_evaluations() {
    let stylesheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:dyn="http://exslt.org/dynamic" exclude-result-prefixes="dyn">
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:variable name="invalid" select="dyn:evaluate('(')"/>
        <xsl:template match="/"><out>
          <xsl:value-of select="$invalid"/>
          <xsl:value-of select="count($invalid)"/>
          <xsl:value-of select="count(dyn:evaluate('(')/x)"/>
          <xsl:value-of select="count(dyn:evaluate(''))"/>
          <xsl:value-of select="dyn:evaluate('(')"/>
          <xsl:value-of select="dyn:evaluate('count(/r/i)')"/>
          <xsl:value-of select="dyn:evaluate('(')"/>
          <xsl:value-of select="dyn:evaluate('count(/r/i)')"/>
        </out></xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(
        transform_str(stylesheet, "<r><i/><i/></r>").unwrap(),
        "<out>00022</out>"
    );
}

#[test]
fn reports_rtf_object_type_and_rejects_unknown_module_functions() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:exsl="http://exslt.org/common"
        exclude-result-prefixes="exsl">
        <xsl:output omit-xml-declaration="yes"/>
        <xsl:template match="/">
            <xsl:variable name="frag"><node>value</node></xsl:variable>
            <out><xsl:value-of select="exsl:object-type($frag)"/></out>
        </xsl:template>
        </xsl:stylesheet>"#;
    assert_eq!(transform_str(sheet, "<doc/>").unwrap(), "<out>RTF</out>");

    for (prefix, uri) in [
        ("set", "http://exslt.org/sets"),
        ("str", "http://exslt.org/strings"),
        ("dyn", "http://exslt.org/dynamic"),
    ] {
        let bad = format!(
            r#"<xsl:stylesheet version="1.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:{prefix}="{uri}">
                <xsl:template match="/"><out><xsl:value-of select="{prefix}:unknown(/doc)"/></out></xsl:template>
            </xsl:stylesheet>"#
        );
        assert_error(
            transform_str(&bad, "<doc/>"),
            ErrorCategory::InvalidInput,
            "undeclared host function",
            &format!("{prefix}:unknown unexpectedly succeeded"),
        );
    }
}

#[test]
fn math_trig_log_and_padding_edge_functions() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:math="http://exslt.org/math" xmlns:str="http://exslt.org/strings">
      <xsl:template match="/"><out><m><xsl:value-of select="math:exp(0)"/>,<xsl:value-of select="math:log(1)"/>,<xsl:value-of select="math:sin(0)"/>,<xsl:value-of select="math:cos(0)"/>,<xsl:value-of select="math:tan(0)"/>,<xsl:value-of select="math:asin(0)"/>,<xsl:value-of select="math:acos(1)"/>,<xsl:value-of select="math:atan(0)"/>,<xsl:value-of select="math:atan2(0,-1)"/></m><p>[<xsl:value-of select="str:padding(1 div 0)"/>]</p></out></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r/>"),
        "<out xmlns:math=\"http://exslt.org/math\" xmlns:str=\"http://exslt.org/strings\"><m>1,0,0,1,0,0,0,0,3.141592653589793</m><p>[]</p></out>"
    );
}

#[test]
fn math_functions() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:math="http://exslt.org/math">
      <xsl:template match="/"><out><a><xsl:value-of select="math:min(/nums/n)"/></a><b><xsl:value-of select="math:max(/nums/n)"/></b><c><xsl:value-of select="math:sqrt(16)"/></c><d><xsl:value-of select="math:power(2,10)"/></d><e><xsl:value-of select="math:abs(-5)"/></e></out></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<nums><n>3</n><n>1</n><n>2</n></nums>"),
        "<out xmlns:math=\"http://exslt.org/math\"><a>1</a><b>3</b><c>4</c><d>1024</d><e>5</e></out>"
    );
}

#[test]
fn set_functions() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:set="http://exslt.org/sets">
      <xsl:template match="/"><out><a><xsl:value-of select="count(set:distinct(/r/x))"/></a><b><xsl:value-of select="count(set:difference(/r/x, /r/x[2]))"/></b><c><xsl:value-of select="set:has-same-node(/r/x, /r/x[1])"/></c><d><xsl:value-of select="count(set:leading(/r/x, /r/x[3]))"/></d><e><xsl:value-of select="count(set:trailing(/r/x, /r/x[1]))"/></e></out></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r><x>1</x><x>2</x><x>1</x></r>"),
        "<out xmlns:set=\"http://exslt.org/sets\"><a>2</a><b>2</b><c>true</c><d>2</d><e>2</e></out>"
    );
}

#[test]
fn string_common_and_dynamic_functions() {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:str="http://exslt.org/strings" xmlns:exsl="http://exslt.org/common" xmlns:dyn="http://exslt.org/dynamic">
      <xsl:template match="/"><out><a><xsl:value-of select="str:concat(/r/x)"/></a><b><xsl:value-of select="str:padding(5, '-')"/></b><c><xsl:value-of select="exsl:object-type(/r/x)"/>,<xsl:value-of select="exsl:object-type('s')"/>,<xsl:value-of select="exsl:object-type(1)"/>,<xsl:value-of select="exsl:object-type(true())"/></c><d><xsl:value-of select="dyn:evaluate('1 + 2')"/></d></out></xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r><x>1</x><x>2</x><x>1</x></r>"),
        "<out xmlns:str=\"http://exslt.org/strings\" xmlns:exsl=\"http://exslt.org/common\" xmlns:dyn=\"http://exslt.org/dynamic\"><a>121</a><b>-----</b><c>node-set,string,number,boolean</c><d>3</d></out>"
    );
}

#[test]
fn edge_functions_and_global_dynamic_evaluate() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:math="http://exslt.org/math"
        xmlns:set="http://exslt.org/sets"
        xmlns:str="http://exslt.org/strings"
        xmlns:exsl="http://exslt.org/common"
        xmlns:dyn="http://exslt.org/dynamic">
        <xsl:variable name="dyn-count" select="count(dyn:evaluate('/r/i'))"/>
        <xsl:template match="/"><out>
            <const><xsl:value-of select="math:constant('PI', 3)"/>:<xsl:value-of select="math:constant('NOPE', 2)"/></const>
            <hi><xsl:for-each select="math:highest(/r/i)"><xsl:value-of select="@id"/></xsl:for-each></hi>
            <lo><xsl:for-each select="math:lowest(/r/i)"><xsl:value-of select="@id"/></xsl:for-each></lo>
            <min><xsl:value-of select="math:min(/r/i)"/></min>
            <inter><xsl:value-of select="count(set:intersection(/r/i, /r/i[@id='b']))"/></inter>
            <trail><xsl:value-of select="count(set:trailing(/r/i, /r/missing))"/></trail>
            <pad><xsl:value-of select="str:padding(-2)"/>[<xsl:value-of select="str:padding(4)"/>][<xsl:value-of select="str:padding(3, '')"/>]</pad>
            <types><xsl:value-of select="exsl:object-type(/r/i)"/>/<xsl:value-of select="exsl:object-type(true())"/></types>
            <dyn><xsl:value-of select="$dyn-count"/></dyn>
        </out></xsl:template>
    </xsl:stylesheet>"#;
    let out = xslt(
        sheet,
        r#"<r><i id="a">2</i><i id="b">5</i><i id="c">bad</i><i id="d">5</i></r>"#,
    );
    assert!(out.contains("<const>3.14:NaN</const>"), "{out}");
    // EXSLT highest/lowest compare against max/min, which are NaN for this input.
    assert!(out.contains("<hi></hi>"), "{out}");
    assert!(out.contains("<lo></lo>"), "{out}");
    assert!(out.contains("<min>NaN</min>"), "{out}");
    assert!(out.contains("<inter>1</inter>"), "{out}");
    // EXSLT trailing returns the first argument when the second argument is empty.
    assert!(out.contains("<trail>4</trail>"), "{out}");
    assert!(out.contains("<pad>[    ][   ]</pad>"), "{out}");
    assert!(out.contains("<types>node-set/boolean</types>"), "{out}");
    assert!(out.contains("<dyn>4</dyn>"), "{out}");

    // §14: an unavailable extension function is an error when actually called.
    let bad = sheet.replace("math:min(/r/i)", "math:nope()");
    assert_error(
        transform_str(&bad, "<r/>"),
        ErrorCategory::InvalidInput,
        "undeclared host function 'math:nope'",
        "",
    );
}

#[test]
fn set_boundaries_use_the_first_node_of_the_second_set() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:set="http://exslt.org/sets">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:value-of select="count(set:leading(/r/i, /r/outside | /r/i[2]))"/><xsl:text>:</xsl:text>
        <xsl:value-of select="count(set:trailing(/r/i, /r/outside | /r/i[2]))"/><xsl:text>:</xsl:text>
        <xsl:value-of select="count(set:leading(/r/i, /r/missing))"/><xsl:text>:</xsl:text>
        <xsl:value-of select="count(set:trailing(/r/i, /r/missing))"/><xsl:text>:</xsl:text>
        <xsl:for-each select="set:leading(/r/i, /r/i[2] | /r/i[3])"><xsl:value-of select="."/></xsl:for-each><xsl:text>:</xsl:text>
        <xsl:for-each select="set:trailing(/r/i, /r/i[2] | /r/i[3])"><xsl:value-of select="."/></xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(sheet, "<r><outside/><i>1</i><i>2</i><i>3</i></r>"),
        "0:0:3:3:1:3"
    );
}

#[test]
fn numeric_extremes_keep_all_ties_in_document_order() {
    let sheet = r#"<xsl:stylesheet version="1.0"
        xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
        xmlns:math="http://exslt.org/math">
      <xsl:output method="text"/>
      <xsl:template match="/">
        <xsl:for-each select="math:highest(/r/i)"><xsl:value-of select="@id"/></xsl:for-each><xsl:text>|</xsl:text>
        <xsl:for-each select="math:lowest(/r/i)"><xsl:value-of select="@id"/></xsl:for-each>
      </xsl:template>
    </xsl:stylesheet>"#;
    assert_eq!(
        xslt(
            sheet,
            r#"<r><i id="a">2</i><i id="b">5</i><i id="c">2</i><i id="d">5</i></r>"#
        ),
        "bd|ac"
    );
}
