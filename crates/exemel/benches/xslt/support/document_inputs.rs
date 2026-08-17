use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem, TransformationOptions};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct DocumentInputs {
    sheet: Stylesheet,
    source: Document,
    documents: Vec<Document>,
    locations: Vec<String>,
    expected: Box<[u8]>,
    memory: GlobalPool,
}

pub(crate) struct DocumentResult {
    output: Vec<u8>,
    requests: usize,
    pub(crate) work: u64,
}

impl DocumentInputs {
    fn document(kind: &str, index: usize) -> Document {
        let rows = if kind == "wide" { 128 } else { 8 };
        let mut xml = if kind == "entity" {
            format!(
                "<!DOCTYPE d [<!NOTATION image SYSTEM 'urn:image'><!ENTITY logo SYSTEM 'urn:logo:{index}' NDATA image>]>"
            )
        } else {
            String::new()
        };
        write!(
            xml,
            "<d xmlns='urn:external' xml:space='{}'>\n  ",
            if kind == "preserve" {
                "preserve"
            } else {
                "default"
            }
        )
        .unwrap();
        for row in 0..rows {
            let id = if row == 0 { " xml:id='target'" } else { "" };
            write!(xml, "<v{id}>{index}</v>\n  ").unwrap();
        }
        xml.push_str("</d>");
        Document::parse(StringEventReader::from_str(&xml)).unwrap()
    }

    pub(crate) fn new(records: usize, kind: &str) -> Self {
        assert!(records > 0);
        let value = match kind {
            "plain" | "reuse" | "wide" => "p:v[1]",
            "id" => "id('target')",
            "strip" | "preserve" => "count(text())",
            "entity" => "unparsed-entity-uri('logo')",
            _ => panic!("unknown external XSLT document fixture"),
        };
        let strip = if matches!(kind, "strip" | "preserve") {
            "<xsl:strip-space elements='p:*'/>"
        } else {
            ""
        };
        let stylesheet = format!(
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:external'>\
             <xsl:output method='text'/>{strip}<xsl:template match='/'>\
             <xsl:for-each select='r/item'><xsl:for-each select='document(@href)/p:d'>\
             <xsl:value-of select=\"{value}\"/></xsl:for-each><xsl:text>;</xsl:text>\
             </xsl:for-each></xsl:template></xsl:stylesheet>"
        );
        let count = if kind == "reuse" { 1 } else { records };
        let mut documents = Vec::with_capacity(count);
        let mut locations = Vec::with_capacity(count);
        for index in 0..count {
            documents.push(Self::document(kind, index));
            locations.push(format!("doc{index}.xml"));
        }
        let mut source = String::with_capacity(records.checked_mul(32).unwrap() + 7);
        let mut expected = String::with_capacity(records.checked_mul(20).unwrap());
        source.push_str("<r>");
        for index in 0..records {
            let document = if kind == "reuse" { 0 } else { index };
            write!(source, "<item href='{}'/>", locations[document]).unwrap();
            match kind {
                "strip" => expected.push('0'),
                "preserve" => expected.push('9'),
                "entity" => write!(expected, "urn:logo:{document}").unwrap(),
                _ => write!(expected, "{document}").unwrap(),
            }
            expected.push(';');
        }
        source.push_str("</r>");
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        Self {
            sheet: Stylesheet::compile(parse(&stylesheet))
                .unwrap()
                .into_result()
                .unwrap(),
            source: parse(&source),
            documents,
            locations,
            expected: expected.into_bytes().into_boxed_slice(),
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn documents(&self) -> Vec<Document> {
        self.documents
            .iter()
            .map(|document| document.clone_deep().unwrap())
            .collect()
    }

    pub(crate) fn run(&self, documents: Vec<Document>) -> DocumentResult {
        let mut remaining = documents.into_iter().enumerate();
        let work = AtomicU64::new(0);
        let meter = |units| {
            let total = work.load(Ordering::Relaxed).checked_add(units).unwrap();
            assert!(
                total <= 1_000_000_000,
                "external XSLT document work budget exceeded"
            );
            work.store(total, Ordering::Relaxed);
            Ok(())
        };
        let options = TransformationOptions::new()
            .with_max_secondary_documents(self.documents.len())
            .with_work_meter(&meter);
        let mut result = DocumentResult {
            output: Vec::new(),
            requests: 0,
            work: 0,
        };
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            match item.unwrap() {
                TransformationItem::Document(request) => {
                    let (index, document) = remaining.next().unwrap();
                    assert_eq!(request.location(), self.locations[index]);
                    request.provide(document).unwrap();
                    result.requests += 1;
                }
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| result.output.extend_from_slice(bytes));
                }
                TransformationItem::Message(_) => panic!("unexpected external-document message"),
            }
        }
        assert_eq!(remaining.len(), 0);
        result.work = work.load(Ordering::Relaxed);
        result
    }

    pub(crate) fn verify(&self, result: &DocumentResult) {
        assert_eq!(result.output.as_slice(), &*self.expected);
        assert_eq!(result.requests, self.documents.len());
        assert!(result.work > 0);
    }
}
