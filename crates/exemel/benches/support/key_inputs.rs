use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};
use std::fmt::Write as _;
use std::hint::black_box;

pub(crate) struct KeyInputs {
    sheet: Stylesheet,
    input: Document,
    memory: GlobalPool,
    expected: String,
}

impl KeyInputs {
    pub(crate) fn new(size: usize, detail: &str) -> Self {
        let mut parts = detail.split('-');
        let distinct: usize = parts.next().unwrap().parse().unwrap();
        let repetitions: usize = parts.next().unwrap().parse().unwrap();
        let name = parts.next().unwrap();
        assert!(parts.next().is_none());
        assert!(distinct > 0 && repetitions > 0 && matches!(name, "plain" | "prefixed"));
        let key_name = if name == "prefixed" { "p:by-k" } else { "by-k" };
        let mut source = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:instruction-key-study'><xsl:output method='text'/><xsl:key name='{key_name}' match='item' use='@k'/><xsl:template match='/'><xsl:for-each select='root/item'>",
        );
        for _ in 0..repetitions {
            write!(
                source,
                "<xsl:value-of select=\"count(key('{key_name}', @k))\"/><xsl:text>,</xsl:text>"
            )
            .unwrap();
        }
        source.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
        let mut input = String::from("<root>");
        let mut expected = String::new();
        for id in 0..size {
            let key = id % distinct;
            write!(input, "<item k='{key}'/>").unwrap();
            let count = size / distinct + usize::from(key < size % distinct);
            for _ in 0..repetitions {
                write!(expected, "{count},").unwrap();
            }
        }
        input.push_str("</root>");
        let sheet =
            Stylesheet::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
                .unwrap()
                .into_result()
                .unwrap();
        Self {
            sheet,
            input: Document::parse(StringEventReader::from_str(&input)).unwrap(),
            memory: GlobalPool::new(),
            expected,
        }
    }

    pub(crate) fn run(&self) {
        let mut output = Vec::new();
        for item in self.sheet.transform(&self.input, &self.memory) {
            let TransformationItem::Output(mut bytes) = item.unwrap() else {
                panic!("unexpected transformation effect")
            };
            bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        assert_eq!(black_box(output), self.expected.as_bytes());
    }
}
