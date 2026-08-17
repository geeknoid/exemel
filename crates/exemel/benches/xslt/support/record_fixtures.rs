use std::fmt::Write as _;

pub(crate) fn canonical(width: usize, records: usize, sparse: bool) -> (String, String, String) {
    assert!(width > 0);
    let mut source = String::from(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
         <xsl:output method='xml' omit-xml-declaration='yes'/>\
         <xsl:template match='/'><out><xsl:apply-templates select='r/item'/></out></xsl:template>\
         <xsl:template match='item'><row>",
    );
    let mut row = String::from("<item>");
    for i in 0..width {
        write!(source, "<n><xsl:value-of select='f{i}'/></n>").unwrap();
        if !sparse || i == 0 {
            write!(row, "<f{i}>v</f{i}>").unwrap();
        }
    }
    row.push_str("</item>");
    source.push_str("</row></xsl:template></xsl:stylesheet>");
    let rendered_row = if sparse {
        format!("<row><n>v</n>{}</row>", "<n></n>".repeat(width - 1))
    } else {
        format!("<row>{}</row>", "<n>v</n>".repeat(width))
    };
    (
        source,
        format!("<r>{}</r>", row.repeat(records)),
        format!("<out>{}</out>", rendered_row.repeat(records)),
    )
}
