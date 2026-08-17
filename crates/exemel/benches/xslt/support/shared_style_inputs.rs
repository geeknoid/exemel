use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};
use std::fmt::Write as _;

mod studies {
    use std::hint;

    #[inline(never)]
    pub(super) fn runtime_evaluation(operation: impl FnOnce()) {
        operation();
        hint::black_box(());
    }
}

pub(crate) struct SharedStyleInputs {
    sheet: Stylesheet,
    source: Box<str>,
    expected: Box<str>,
}

impl SharedStyleInputs {
    pub(crate) fn new(records: usize, detail: &str) -> Self {
        assert_eq!(detail, "sequential");
        let sheet = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
          <xsl:output method='xml' omit-xml-declaration='yes'/>\
          <xsl:template match='/'>\
          <out><xsl:for-each select='r/item'><xsl:sort select='@id' data-type='number' order='descending'/>\
          <n fixed='x' a=\"{concat('v', @id)}\"><xsl:value-of select='@id | @id'/><xsl:text>:</xsl:text></n>\
          </xsl:for-each></out></xsl:template></xsl:stylesheet>";
        let mut source = String::with_capacity(records * 20 + 7);
        source.push_str("<r>");
        for id in 0..records {
            write!(source, "<item id='{id}'/>").unwrap();
        }
        source.push_str("</r>");
        let mut expected = String::with_capacity(records * 40 + 11);
        expected.push_str("<out>");
        for id in (0..records).rev() {
            write!(expected, "<n fixed=\"x\" a=\"v{id}\">{id}:</n>").unwrap();
        }
        expected.push_str("</out>");
        Self {
            sheet: Stylesheet::compile(
                Document::parse(StringEventReader::from_str(sheet)).unwrap(),
            )
            .unwrap()
            .into_result()
            .unwrap(),
            source: source.into_boxed_str(),
            expected: expected.into_boxed_str(),
        }
    }

    fn transform(&self, source: &Document, memory: &GlobalPool) {
        let mut received = 0;
        for item in self.sheet.transform(source, memory) {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected shared stylesheet effect");
            };
            chunk.consume_all_slices(|bytes| {
                let end = received + bytes.len();
                assert_eq!(bytes, &self.expected.as_bytes()[received..end]);
                received = end;
            });
        }
        assert_eq!(received, self.expected.len());
    }

    pub(crate) fn run(&self, calls: usize) {
        let source = Document::parse(StringEventReader::from_str(&self.source)).unwrap();
        let memory = GlobalPool::new();
        self.transform(&source, &memory);
        studies::runtime_evaluation(|| {
            for _ in 0..calls {
                self.transform(&source, &memory);
            }
        });
    }
}
