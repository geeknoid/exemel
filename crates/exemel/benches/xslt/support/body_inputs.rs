use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct BodyInputs {
    sheet: Stylesheet,
    source: Document,
    memory: GlobalPool,
    output: Box<[u8]>,
    messages: Box<[String]>,
}

pub(crate) struct BodyResult {
    output: Vec<u8>,
    messages: Vec<String>,
    pub(crate) work: u64,
}

impl BodyInputs {
    pub(crate) fn new(records: usize, kind: &str) -> Self {
        assert!(records > 0);
        let body = match kind {
            "attributes" => {
                "<n><xsl:attribute name='a'><xsl:value-of select='@a'/></xsl:attribute><xsl:attribute name='b'><xsl:value-of select='$v'/></xsl:attribute><xsl:attribute name='c'><xsl:value-of select='@c'/></xsl:attribute></n>"
            }
            "comment" => {
                "<xsl:comment><xsl:value-of select='@a'/>:<xsl:value-of select='$v'/>:<xsl:value-of select='@c'/></xsl:comment>"
            }
            "message" => {
                "<xsl:message><xsl:value-of select='@a'/>:<xsl:value-of select='$v'/>:<xsl:value-of select='@c'/></xsl:message><n/>"
            }
            _ => panic!("unknown XSLT body fixture"),
        };
        let stylesheet = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'>\
             <xsl:output method='xml' omit-xml-declaration='yes'/>\
             <xsl:template match='/'><out><xsl:for-each select='r/item'>\
             <xsl:variable name='v' select='@b'/>{body}\
             </xsl:for-each></out></xsl:template></xsl:stylesheet>"
        );
        let mut source = String::from("<r>");
        let mut output = String::from("<out>");
        let mut messages = Vec::new();
        for index in 0..records {
            write!(source, "<item a='a&amp;&lt;&quot;' b='{index}' c='gamma'/>").unwrap();
            match kind {
                "attributes" => write!(
                    output,
                    "<n a=\"a&amp;&lt;&quot;\" b=\"{index}\" c=\"gamma\"></n>"
                )
                .unwrap(),
                "comment" => write!(output, "<!--a&<\":{index}:gamma-->").unwrap(),
                "message" => {
                    output.push_str("<n></n>");
                    messages.push(format!("a&<\":{index}:gamma"));
                }
                _ => unreachable!(),
            }
        }
        source.push_str("</r>");
        output.push_str("</out>");
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&source),
            memory: GlobalPool::new(),
            output: output.into_bytes().into_boxed_slice(),
            messages: messages.into_boxed_slice(),
        }
    }

    pub(crate) fn run(&self) -> BodyResult {
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(
                total <= 1_000_000_000,
                "XSLT body study exceeded its work budget"
            );
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut result = BodyResult {
            output: Vec::new(),
            messages: Vec::new(),
            work: 0,
        };
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| result.output.extend_from_slice(bytes));
                }
                TransformationItem::Message(message) => result.messages.push(message),
                TransformationItem::Document(_) => panic!("unexpected XSLT body document request"),
            }
        }
        result.work = work.load(Ordering::Relaxed);
        result
    }

    pub(crate) fn verify(&self, result: &BodyResult) {
        assert_eq!(result.output.as_slice(), &*self.output);
        assert_eq!(result.messages.as_slice(), &*self.messages);
        assert!(result.work > 0);
    }
}
