use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};

pub(crate) struct TextInputs {
    sheet: Stylesheet,
    source: Document,
    expected: Box<str>,
    memory: GlobalPool,
}

impl TextInputs {
    pub(crate) fn new(records: usize, kind: &str) -> Self {
        let value = match kind {
            "long" => "x".repeat(511) + "λ&>",
            "cdata" => "λ]]>&<".into(),
            _ => "λ<&>".into(),
        };
        let escaped = value
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let body = match kind {
            "literal" => escaped.clone(),
            "xsl-text" => format!("<xsl:text>{escaped}</xsl:text>"),
            "value" | "long" => "<xsl:value-of select='.'/>".into(),
            "copy" => "<xsl:copy-of select='text()'/>".into(),
            "cdata" => "<n><xsl:value-of select='.'/></n>".into(),
            _ => panic!("unknown XSLT text fixture"),
        };
        let output = if kind == "cdata" {
            "<xsl:output method='xml' omit-xml-declaration='yes' cdata-section-elements='n'/>"
        } else {
            "<xsl:output method='text'/>"
        };
        let content = format!("<xsl:for-each select='r/item'>{body}</xsl:for-each>");
        let content = if kind == "cdata" {
            format!("<out>{content}</out>")
        } else {
            content
        };
        let stylesheet = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
             {output}<xsl:template match='/'>{content}</xsl:template></xsl:stylesheet>"
        );
        let source = format!(
            "<r>{}</r>",
            format!("<item>{escaped}</item>").repeat(records)
        );
        let expected = if kind == "cdata" {
            format!(
                "<out>{}</out>",
                format!(
                    "<n><![CDATA[{}]]></n>",
                    value.replace("]]>", "]]]]><![CDATA[>")
                )
                .repeat(records)
            )
        } else {
            value.repeat(records)
        };
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&source),
            expected: expected.into_boxed_str(),
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn run(&self) {
        let mut received = 0;
        for item in self.sheet.transform(&self.source, &self.memory) {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected XSLT text fixture effect");
            };
            chunk.consume_all_slices(|bytes| {
                let end = received + bytes.len();
                assert_eq!(bytes, &self.expected.as_bytes()[received..end]);
                received = end;
            });
        }
        assert_eq!(received, self.expected.len());
    }
}
