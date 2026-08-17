use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct NamespaceInputs {
    sheet: Stylesheet,
    source: Document,
    output: Vec<u8>,
    memory: GlobalPool,
}

pub(crate) struct NamespaceResult {
    output: Vec<u8>,
    pub(crate) work: u64,
}

fn declarations(width: usize) -> String {
    let mut prefixes: Vec<_> = (0..width).map(|index| format!("p{index}")).collect();
    prefixes.sort();
    let mut output = String::new();
    for prefix in prefixes {
        write!(
            output,
            " xmlns:{prefix}=\"https://example.test/long/namespace/{prefix}\""
        )
        .unwrap();
    }
    output
}

impl NamespaceInputs {
    pub(crate) fn new(size: usize, kind: &str) -> Self {
        let (stylesheet, input, output) = if let Some(width) = kind.strip_prefix("literal") {
            let namespaces = declarations(width.parse().unwrap());
            let stylesheet = format!(
                "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'{namespaces}>\
                 <xsl:output method='xml' omit-xml-declaration='yes'/>\
                 <xsl:template match='/'><out><xsl:for-each select='r/item'>\
                 <p0:n><p1:v><xsl:value-of select='@id'/></p1:v></p0:n>\
                 </xsl:for-each></out></xsl:template></xsl:stylesheet>"
            );
            let mut input = String::from("<r>");
            let mut output = format!("<out{namespaces}>");
            for index in 0..size {
                write!(input, "<item id=\"{index}\"></item>").unwrap();
                write!(output, "<p0:n><p1:v>{index}</p1:v></p0:n>").unwrap();
            }
            input.push_str("</r>");
            output.push_str("</out>");
            (stylesheet, input, output)
        } else if kind == "shadow" {
            let stylesheet = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:outer'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:for-each select='r/item'><xsl:element name='p:n' namespace='{@uri}'><xsl:attribute name='p:a' namespace='urn:attrs'><xsl:value-of select='@id'/></xsl:attribute></xsl:element></xsl:for-each></out></xsl:template></xsl:stylesheet>";
            let mut input = String::from("<r>");
            let mut output = String::from("<out xmlns:p=\"urn:outer\">");
            for index in 0..size {
                let uri = if index % 2 == 0 { "urn:one" } else { "urn:two" };
                write!(input, "<item uri=\"{uri}\" id=\"{index}\"></item>").unwrap();
                write!(
                    output,
                    "<p:n xmlns:p=\"{uri}\" xmlns:ns0=\"urn:attrs\" ns0:a=\"{index}\"></p:n>"
                )
                .unwrap();
            }
            input.push_str("</r>");
            output.push_str("</out>");
            (stylesheet.into(), input, output)
        } else {
            let mut input = if kind == "undeclare" {
                String::from("<r xmlns=\"urn:default\" xmlns:p=\"urn:outer\">")
            } else {
                let width = kind
                    .strip_prefix("deep")
                    .or_else(|| kind.strip_prefix("wide"))
                    .expect("known namespace shape")
                    .parse()
                    .unwrap();
                format!("<r{}>", declarations(width))
            };
            if kind.starts_with("deep") {
                input.push_str(&"<n>".repeat(size));
                input.push('v');
                input.push_str(&"</n>".repeat(size));
            } else {
                for index in 0..size {
                    if kind == "undeclare" {
                        write!(
                            input,
                            "<p:item xmlns:p=\"urn:inner\"><n xmlns=\"\">{index}</n></p:item>"
                        )
                        .unwrap();
                    } else {
                        write!(input, "<p0:n a=\"{index}\">{index}</p0:n>").unwrap();
                    }
                }
            }
            input.push_str("</r>");
            let stylesheet = "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:copy-of select='/'/></out></xsl:template></xsl:stylesheet>";
            let output = format!("<out>{input}</out>");
            (stylesheet.into(), input, output)
        };
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&input),
            output: output.into_bytes(),
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn run(&self) -> NamespaceResult {
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(total <= 1_000_000_000);
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut output = Vec::new();
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
                }
                _ => panic!("unexpected namespace fixture effect"),
            }
        }
        NamespaceResult {
            output,
            work: work.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn verify(&self, result: &NamespaceResult) {
        assert_eq!(result.output, self.output);
        assert!(result.work > 0);
    }
}
