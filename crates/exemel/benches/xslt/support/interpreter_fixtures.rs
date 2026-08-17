use std::fmt::Write as _;

pub(crate) const TEXT_PREFIX: &str = "<xsl:stylesheet version='1.0' xmlns:p0='urn:0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
     <xsl:output method='text'/><xsl:template match='/'>";

pub(crate) const MODE_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:apply-templates select="/root/*" mode="short"/><xsl:apply-templates select="/root/*" mode="long"/></out></xsl:template>
  <xsl:template match="a" mode="short"><a><xsl:value-of select="."/></a></xsl:template>
  <xsl:template match="b" mode="short"><b><xsl:value-of select="."/></b></xsl:template>
  <xsl:template match="a" mode="long"><a-long><xsl:value-of select="."/></a-long></xsl:template>
  <xsl:template match="b" mode="long"><b-long><xsl:value-of select="."/></b-long></xsl:template>
</xsl:stylesheet>"#;

pub(crate) const AVT_SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:for-each select="/root/item"><n id="{@id}" pos="row-{position()}" k="v-{position()}-{@id}" class="c{position()} x{@id}"><xsl:value-of select="."/></n></xsl:for-each></out></xsl:template>
</xsl:stylesheet>"#;

pub(crate) fn mode_xml(records: usize) -> String {
    let mut source = String::from("<root>");
    for index in 0..records {
        let name = if index % 2 == 0 { "a" } else { "b" };
        write!(source, "<{name}>{index}</{name}>").unwrap();
    }
    source.push_str("</root>");
    source
}

pub(crate) fn avt_xml(records: usize) -> String {
    let mut source = String::from("<root>");
    for index in 0..records {
        write!(source, "<item id=\"{index}\">{index}</item>").unwrap();
    }
    source.push_str("</root>");
    source
}

pub(crate) fn append_dispatch(
    stylesheet: &mut String,
    input: &mut String,
    width: usize,
    records: usize,
) -> String {
    stylesheet.push_str("<xsl:apply-templates select='r/*'/></xsl:template>");
    for index in 0..width {
        write!(
            stylesheet,
            "<xsl:template match='n{index}'>x</xsl:template>"
        )
        .unwrap();
    }
    for index in 0..records {
        write!(input, "<n{}/>", index % width).unwrap();
    }
    "x".repeat(records)
}

pub(crate) fn append_count(stylesheet: &mut String, index: usize) {
    write!(
        stylesheet,
        "<xsl:value-of xmlns:p{index}='urn:{index}' select=\"count(p0:child)\"/>"
    )
    .unwrap();
}
