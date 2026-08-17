use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;
use std::fmt::Write as _;

pub(crate) fn dispatch_sheet(templates: usize) -> String {
    let mut source = String::from(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/"><out><xsl:apply-templates select="/root/*"/></out></xsl:template>"#,
    );
    for index in 0..templates {
        write!(
            source,
            r#"<xsl:template match="t{index}"><t{index}><xsl:value-of select="."/></t{index}></xsl:template>"#
        )
        .unwrap();
    }
    source.push_str("</xsl:stylesheet>");
    source
}

pub(crate) fn many_inputs(templates: usize, documents: usize) -> (Stylesheet, Vec<Document>) {
    let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
    let sheet = Stylesheet::compile(parse(&dispatch_sheet(templates)))
        .unwrap()
        .into_result()
        .unwrap();
    let mut sources = Vec::with_capacity(documents);
    for document in 0..documents {
        let mut source = String::from("<root>");
        for field in 0..4 {
            let name = (document + field) % templates;
            write!(source, "<t{name}>{document}-{field}</t{name}>").unwrap();
        }
        source.push_str("</root>");
        sources.push(parse(&source));
    }
    (sheet, sources)
}
