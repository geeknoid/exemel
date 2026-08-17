#![expect(clippy::unwrap_used, reason = "test assertions")]

use super::support::compile;
use crate::xslt_collected::CollectTransform as _;
use exemel::compile::CompilationStep;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{CompilationError, CompilationResource, Stylesheet, StylesheetOptions};

fn document(source: &str) -> Document {
    Document::parse(StringEventReader::from_str(source)).unwrap()
}

#[test]
fn dec10_late_forward_globals_and_xml_space_survive_public_execution() {
    let stylesheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/>
        <xsl:variable name="first" select="concat($later, '!')"/>
        <xsl:param name="later" select="'ready'"/>
        <xsl:template match="/" xml:space="preserve"> <xsl:value-of select="$first"/> </xsl:template>
        </xsl:stylesheet>"#,
    ).unwrap();
    assert_eq!(
        stylesheet
            .collect_transform(&document("<r/>"))
            .unwrap()
            .output(),
        " ready! "
    );
}

#[test]
fn dec10_late_later_template_alternatives_still_obey_the_tree_limit() {
    let alternatives = vec!["i"; 200].join("|");
    let stylesheet = |pattern: &str| {
        document(&format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/><xsl:param name="p" select="'value'"/>
        <xsl:template name="named"/>
        <xsl:template match="{pattern}"/>
        </xsl:stylesheet>"#,
        ))
    };
    let limit = 8192;
    let single = format!("i{}", " ".repeat(alternatives.len() - 1));
    assert_eq!(single.len(), alternatives.len());
    assert!(matches!(
        Stylesheet::compile_with_options(
            stylesheet(&single),
            StylesheetOptions::new().with_max_stylesheet_tree_bytes(limit),
        )
        .unwrap(),
        CompilationStep::Complete(_)
    ));
    assert!(matches!(
        Stylesheet::compile_with_options(
            stylesheet(&alternatives),
            StylesheetOptions::new().with_max_stylesheet_tree_bytes(limit)
        ),
        Err(CompilationError::ResourceLimit {
            resource: CompilationResource::StylesheetTreeBytes,
            limit: 8192,
            ..
        })
    ));
}

#[test]
fn dec10_late_decimal_pictures_keep_padding_and_zero_sized_grouping() {
    let stylesheet = compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="text"/>
        <xsl:template match="/"><xsl:value-of select="format-number(7.5, '000.00')"/>
        <xsl:text>|</xsl:text><xsl:number value="12345" grouping-size="0" grouping-separator=","/>
        </xsl:template></xsl:stylesheet>"#,
    )
    .unwrap();
    assert_eq!(
        stylesheet
            .collect_transform(&document("<r/>"))
            .unwrap()
            .output(),
        "007.50|12345"
    );
}
