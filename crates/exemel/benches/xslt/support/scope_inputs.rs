use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;

pub(super) struct ScopeInputs {
    sheet: Stylesheet,
    source: Document,
    expected: Box<str>,
    memory: GlobalPool,
}

impl ScopeInputs {
    pub(super) fn new(kind: &str, records: usize) -> Self {
        let body = match kind {
            // Union avoids the direct-attribute lowering that bypasses evaluation contexts.
            "locals" => {
                r#"
                <xsl:template match="/">
                  <out><xsl:variable name="rows" select="r/item"/>
                    <xsl:for-each select="$rows"><n>
                      <xsl:value-of select="@id | @id"/><xsl:value-of select="@id | @id"/>
                      <xsl:value-of select="@id | @id"/><xsl:value-of select="@id | @id"/>
                      <xsl:value-of select="@id | @id"/>
                    </n></xsl:for-each>
                  </out>
                </xsl:template>"#
            }
            "parameters" => {
                r#"
                <xsl:template match="/">
                  <out><xsl:for-each select="r/item">
                    <xsl:apply-templates select=".">
                      <xsl:with-param name="a" select="1"/>
                      <xsl:with-param name="b" select="2"/>
                      <xsl:with-param name="c" select="3"/>
                      <xsl:with-param name="d" select="4"/>
                    </xsl:apply-templates>
                  </xsl:for-each></out>
                </xsl:template>
                <xsl:template match="item">
                  <xsl:param name="a"/><xsl:param name="b"/>
                  <xsl:param name="c"/><xsl:param name="d"/>
                  <n><xsl:value-of select="@id"/>:<xsl:value-of select="$a"/>
                    <xsl:value-of select="$b"/><xsl:value-of select="$c"/>
                    <xsl:value-of select="$d"/></n>
                </xsl:template>"#
            }
            _ => panic!("unknown scope fixture: {kind}"),
        };
        Self::build(body, records, |expected, id| {
            if kind == "locals" {
                write!(expected, "<n>{id}{id}{id}{id}{id}</n>").unwrap();
            } else {
                write!(expected, "<n>{id}:1234</n>").unwrap();
            }
        })
    }

    /// A loop body that declares `width` locals, then evaluates one expression that reads only the
    /// last of them and one that reads none.
    pub(super) fn wide_locals(width: usize, records: usize) -> Self {
        let mut body = String::from(
            r#"<xsl:template match="/"><out><xsl:for-each select="r/item">"#,
        );
        for local in 0..width {
            write!(body, r#"<xsl:variable name="v{local}" select="@id"/>"#).unwrap();
        }
        // Union avoids the direct-attribute lowering that bypasses evaluation contexts.
        write!(
            body,
            r#"<n><xsl:value-of select="$v{}"/><xsl:value-of select="@id | @id"/></n>"#,
            width - 1
        )
        .unwrap();
        body.push_str("</xsl:for-each></out></xsl:template>");
        Self::build(&body, records, |expected, id| {
            write!(expected, "<n>{id}{id}</n>").unwrap();
        })
    }

    fn build(body: &str, records: usize, row: impl Fn(&mut String, usize)) -> Self {
        let sheet = format!(
            r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output method="xml" omit-xml-declaration="yes"/>{body}</xsl:stylesheet>"#
        );
        let digits = records.to_string().len();
        let mut source = String::with_capacity(records * (13 + digits) + 7);
        let mut expected = String::with_capacity(records * (7 + 5 * digits) + 11);
        source.push_str("<r>");
        expected.push_str("<out>");
        for id in 0..records {
            write!(source, "<item id='{id}'/>").unwrap();
            row(&mut expected, id);
        }
        source.push_str("</r>");
        expected.push_str("</out>");
        Self {
            sheet: Stylesheet::compile(
                Document::parse(StringEventReader::from_str(&sheet)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap(),
            source: Document::parse(StringEventReader::from_str(&source)).unwrap(),
            expected: expected.into_boxed_str(),
            memory: GlobalPool::new(),
        }
    }

    pub(super) fn run(&self) -> exemel::Result<usize> {
        // This fixed stress fixture isolates the unchanged materialization limit.
        let options = TransformationOptions::new().without_work_limit();
        let mut received = 0;
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            let TransformationItem::Output(mut chunk) = item? else {
                panic!("unexpected scope fixture effect");
            };
            chunk.consume_all_slices(|bytes| {
                let end = received + bytes.len();
                assert_eq!(bytes, &self.expected.as_bytes()[received..end]);
                received = end;
            });
        }
        assert_eq!(received, self.expected.len());
        Ok(received)
    }
}
use bytesbuf::mem::GlobalPool;
