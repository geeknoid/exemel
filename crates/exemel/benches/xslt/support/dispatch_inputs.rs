use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::str;
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "dispatch_fixtures.rs"]
mod fixtures;

pub(crate) struct DispatchInputs {
    sheet: Stylesheet,
    sources: Vec<Document>,
    expected: Box<[String]>,
    memory: GlobalPool,
}

pub(crate) struct DispatchResult {
    output: Vec<Vec<u8>>,
    pub(crate) work: u64,
}

impl DispatchInputs {
    pub(crate) fn new(size: usize, kind: &str) -> Self {
        if kind == "many" {
            let (sheet, sources) = fixtures::many_inputs(64, size);
            let expected = (0..size)
                .map(|document| {
                    let mut output = String::from("<out>");
                    for field in 0..4 {
                        let name = (document + field) % 64;
                        write!(output, "<t{name}>{document}-{field}</t{name}>").unwrap();
                    }
                    output.push_str("</out>");
                    output
                })
                .collect();
            return Self {
                sheet,
                sources,
                expected,
                memory: GlobalPool::new(),
            };
        }
        assert!(size >= 65_536);
        assert!(matches!(
            kind,
            "sparse" | "dense" | "namespace-sparse" | "namespace-dense" | "mixed-sparse"
        ));
        let namespaced = kind.starts_with("namespace-");
        let sparse = kind.ends_with("sparse");
        let (source_name, pattern) = if namespaced {
            ("p:item", "q:item")
        } else {
            ("item", "item")
        };
        let select = format!("r/{pattern}{}", if sparse { "[@selected='1']" } else { "" });
        let extra = if kind == "mixed-sparse" {
            "<xsl:template match=\"item[@selected='1']\"><xsl:text>H</xsl:text><xsl:value-of select='@id'/>,</xsl:template>"
        } else {
            ""
        };
        let stylesheet = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:q='urn:dispatch'>\
             <xsl:output method='text'/><xsl:template match='/'><xsl:apply-templates select=\"{select}\"/></xsl:template>\
             <xsl:template match='{pattern}'><xsl:value-of select='@id'/>,</xsl:template>{extra}</xsl:stylesheet>"
        );
        let mut source = String::with_capacity(size.checked_add(1024).unwrap());
        source.push_str("<r xmlns:p='urn:dispatch'>");
        let mut expected = String::new();
        let mut index = 0_usize;
        while source.len() < size {
            let selected = index.is_multiple_of(100);
            write!(source, "<{source_name} id='{index}' selected='{}'><padding>abcdefghijklmnopqrstuvwxyz</padding></{source_name}>", usize::from(selected)).unwrap();
            if !sparse || selected {
                if kind == "mixed-sparse" {
                    expected.push('H');
                }
                write!(expected, "{index},").unwrap();
            }
            index += 1;
        }
        source.push_str("</r>");
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            sources: vec![parse(&source)],
            expected: vec![expected].into_boxed_slice(),
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn run(&self) -> DispatchResult {
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(
                total <= 1_000_000_000,
                "template dispatch work budget exceeded"
            );
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new().with_work_meter(&meter);
        let mut output = Vec::with_capacity(self.sources.len());
        for source in &self.sources {
            let mut bytes = Vec::new();
            for item in self
                .sheet
                .transform_with_options(source, options.clone(), &self.memory)
            {
                let TransformationItem::Output(mut chunk) = item.unwrap() else {
                    panic!("unexpected template-dispatch effect");
                };
                chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            }
            output.push(bytes);
        }
        DispatchResult {
            output,
            work: work.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn verify(&self, result: &DispatchResult) {
        assert_eq!(result.output.len(), self.expected.len());
        for (output, expected) in result.output.iter().zip(&self.expected) {
            let output = str::from_utf8(output).unwrap();
            let body = if output.starts_with("<?xml ") {
                output.split_once("?>").unwrap().1.trim_start_matches('\n')
            } else {
                output
            };
            assert_eq!(body, expected);
        }
        assert!(result.work > 0);
    }
}
