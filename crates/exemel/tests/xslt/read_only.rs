#![expect(clippy::unwrap_used, reason = "test code")]
//! Compare transformations through owned and read-only navigators with the string helper.

use super::support::transform_str;
use crate::xslt_collected::CollectTransform as _;
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::TransformationOptions;

const SHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/catalog">
    <report count="{count(book)}">
      <xsl:for-each select="book">
        <xsl:sort select="@id"/>
        <item id="{@id}"><xsl:value-of select="title"/></item>
      </xsl:for-each>
    </report>
  </xsl:template>
</xsl:stylesheet>"#;

const SOURCE: &str = r#"<catalog>
  <book id="b2"><title>Beta</title></book>
  <book id="b1"><title>Alpha</title></book>
  <book id="b3"><title>Gamma</title></book>
</catalog>"#;

#[test]
fn transform_matches_on_document_and_read_only_source() {
    let sheet = super::support::compile(SHEET).unwrap();
    let doc = Document::parse(StringEventReader::from_str(SOURCE)).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");

    let from_doc = sheet.collect_transform(&doc).unwrap().into_output();
    let from_ro = sheet.collect_transform(&ro).unwrap().into_output();

    assert_eq!(from_doc, from_ro);
    assert!(
        from_doc.contains(r#"<report count="3">"#),
        "got: {from_doc}"
    );
    assert!(
        from_doc.contains(r#"<item id="b1">Alpha</item>"#),
        "got: {from_doc}"
    );
}

#[test]
fn source_exercises_core_instructions() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:key name="by-id" match="item" use="@id"/>
          <xsl:template match="/">
            <out>
              <xsl:apply-templates select="/root/item">
                <xsl:sort select="@id" order="descending"/>
                <xsl:with-param name="mark" select="'!'"/>
              </xsl:apply-templates>
              <hit><xsl:value-of select="count(key('by-id', 'a'))"/></hit>
              <xsl:copy-of select="/root/comment()"/>
            </out>
          </xsl:template>
          <xsl:template match="item">
            <xsl:param name="mark"/>
            <i n="{position()}"><xsl:number count="item"/><xsl:value-of select="$mark"/><xsl:choose><xsl:when test="@id='b'">B</xsl:when><xsl:otherwise>A</xsl:otherwise></xsl:choose></i>
          </xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root><item id="a"/><item id="b"/><!--c--></root>"#,
    ))
    .unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    assert_eq!(
        sheet.collect_transform(&doc).unwrap().into_output(),
        sheet.collect_transform(&ro).unwrap().into_output()
    );
}

/// These three stylesheets exercise preparation steps shared by both navigator types:
/// whitespace stripping, the stylesheet self-document, and the namespace axis.
#[test]
fn transform_agrees_with_the_string_helper_on_source_preparation() {
    let cases = [
        (
            "strip-space",
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:strip-space elements="*"/>
  <xsl:template match="/"><n><xsl:value-of select="count(/r/node())"/></n></xsl:template>
</xsl:stylesheet>"#,
            "<r>  <a/>  <b/>  </r>",
        ),
        (
            "document('')",
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><n><xsl:value-of select="count(/ | document(''))"/></n></xsl:template>
</xsl:stylesheet>"#,
            "<r/>",
        ),
        (
            "namespace axis",
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" omit-xml-declaration="yes"/>
  <xsl:template match="/"><n><xsl:value-of select="count(/r/namespace::*)"/></n></xsl:template>
</xsl:stylesheet>"#,
            r#"<r xmlns:p="urn:p"/>"#,
        ),
    ];

    for (what, sheet_xml, source_xml) in cases {
        let expected = transform_str(sheet_xml, source_xml).unwrap();
        let sheet = super::support::compile(sheet_xml).unwrap();
        let doc = Document::parse(StringEventReader::from_str(source_xml)).unwrap();
        let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");

        assert_eq!(
            sheet.collect_transform(&doc).unwrap().into_output(),
            expected,
            "{what}: Stylesheet::transform diverged from the parsed-source baseline"
        );
        assert_eq!(
            sheet.collect_transform(&ro).unwrap().into_output(),
            expected,
            "{what}: read-only source diverged from the parsed-source baseline"
        );
        // A preparation step that silently did nothing on *both* paths would make the comparison
        // above vacuous, so pin the value the preparation is supposed to produce.
        assert!(expected.contains("<n>2</n>"), "{what}: got {expected}");
    }
}

#[test]
fn source_accepts_transform_options() {
    let sheet = super::support::compile(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:output method="xml" omit-xml-declaration="yes"/>
          <xsl:param name="name"/>
          <xsl:template match="/"><out><xsl:value-of select="$name"/></out></xsl:template>
        </xsl:stylesheet>"#,
    )
    .unwrap();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let ro = ReadOnlyDocument::from_document(&doc).expect("document fits read-only storage");
    let options = TransformationOptions::new().with_param("name", "read-only");

    let expected = sheet
        .collect_transform_with_options(&doc, &options)
        .unwrap();
    let actual = sheet.collect_transform_with_options(&ro, &options).unwrap();
    assert_eq!(actual.output(), "<out>read-only</out>");
    assert_eq!(actual.output(), expected.output());
    assert_eq!(actual.messages(), expected.messages());
}
