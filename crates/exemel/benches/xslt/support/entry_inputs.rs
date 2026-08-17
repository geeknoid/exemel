use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};
use std::fmt::Write as _;

pub(crate) struct EntryInputs {
    sheet: Stylesheet,
    source: Document,
    auxiliary: Document,
    expected: Box<str>,
    memory: GlobalPool,
    effectful: bool,
}

impl EntryInputs {
    pub(crate) fn new(records: usize, kind: &str) -> Self {
        let mut body = String::new();
        let mut source = String::from("<r>");
        let mut expected = String::new();
        match kind {
            "count" => {
                for index in 0..8 {
                    write!(
                        body,
                        "<xsl:value-of xmlns:p{index}='urn:{index}' select='count(p{index}:child)'/>"
                    )
                    .unwrap();
                }
                expected = "0".repeat(records * 8);
            }
            "focus" => {
                body.push_str("<xsl:if test='position() mod 2 = 1'><xsl:value-of select='position() + 0'/>:<xsl:value-of select='last() + 0'/>;</xsl:if>");
                for position in (1..=records).step_by(2) {
                    write!(expected, "{position}:{records};").unwrap();
                }
            }
            "locals" => {
                body.push_str(
                    "<xsl:variable name='v' select='@id | @id'/><xsl:value-of select='$v | $v'/>;",
                );
                for id in 0..records {
                    write!(expected, "{id};").unwrap();
                }
            }
            "effect" => {
                body.push_str("<xsl:value-of select=\"count(document('aux.xml')/aux/v)\"/>");
                expected = "1".repeat(records);
            }
            _ => panic!("unknown XSLT entry fixture"),
        }
        for id in 0..records {
            if kind == "locals" {
                write!(source, "<item id='{id}'/>").unwrap();
            } else {
                source.push_str("<item/>");
            }
        }
        source.push_str("</r>");
        let stylesheet = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
             <xsl:output method='text'/><xsl:template match='/'>\
             <xsl:for-each select='r/item'>{body}</xsl:for-each>\
             </xsl:template></xsl:stylesheet>"
        );
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&source),
            auxiliary: parse("<aux><v/></aux>"),
            expected: expected.into_boxed_str(),
            memory: GlobalPool::new(),
            effectful: kind == "effect",
        }
    }

    pub(crate) fn run(&self) {
        let mut received = 0;
        let mut requests = 0;
        for item in self.sheet.transform(&self.source, &self.memory) {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| {
                        let end = received + bytes.len();
                        assert_eq!(bytes, &self.expected.as_bytes()[received..end]);
                        received = end;
                    });
                }
                TransformationItem::Document(request) => {
                    assert!(self.effectful);
                    assert_eq!(request.location(), "aux.xml");
                    requests += 1;
                    request
                        .provide(self.auxiliary.clone_deep().unwrap())
                        .unwrap();
                }
                TransformationItem::Message(_) => panic!("unexpected XSLT entry fixture message"),
            }
        }
        assert_eq!(received, self.expected.len());
        assert_eq!(requests, usize::from(self.effectful));
    }
}
