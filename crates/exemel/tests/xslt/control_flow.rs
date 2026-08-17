//! Tests for `xsl:for-each`, `xsl:if` and `xsl:choose`.

use crate::support::{HEADER, xslt};

#[test]
fn for_each_and_attributes() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <list><xsl:for-each select="/items/item"><entry id="{{@n}}"><xsl:value-of select="."/></entry></xsl:for-each></list>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(
        &sheet,
        r#"<items><item n="1">a</item><item n="2">b</item></items>"#,
    );
    assert_eq!(
        out,
        r#"<list><entry id="1">a</entry><entry id="2">b</entry></list>"#
    );
}

#[test]
fn if_and_choose() {
    let sheet = format!(
        r#"{HEADER}
        <xsl:template match="/">
            <xsl:for-each select="/nums/n">
                <xsl:if test=". > 1"><big><xsl:value-of select="."/></big></xsl:if>
                <xsl:choose>
                    <xsl:when test=". = 1"><one/></xsl:when>
                    <xsl:otherwise><other/></xsl:otherwise>
                </xsl:choose>
            </xsl:for-each>
        </xsl:template>
        </xsl:stylesheet>"#
    );
    let out = xslt(&sheet, "<nums><n>1</n><n>3</n></nums>");
    assert_eq!(
        out,
        "<one/><big>3</big><other/>"
            .replace("<one/>", "<one></one>")
            .replace("<other/>", "<other></other>")
    );
}
