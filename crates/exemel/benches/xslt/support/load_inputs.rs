use bytesbuf::mem::GlobalPool;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, TransformationItem};

use super::interpreter_inputs::fixtures;
use super::representative_inputs as representative;

enum Oracle {
    Text {
        source: Box<Document>,
        output: Vec<u8>,
    },
    Business(Box<representative::RepresentativeInputs>),
}

pub(crate) struct LoadInputs {
    source: Document,
    oracle: Oracle,
    memory: GlobalPool,
}

impl LoadInputs {
    pub(crate) fn new(width: usize, kind: &str) -> Self {
        let parse = |text: &str| Document::parse(StringEventReader::from_str(text)).unwrap();
        let (stylesheet, oracle) = if kind == "business" {
            (
                representative::RepresentativeInputs::stylesheet(),
                Oracle::Business(Box::new(representative::RepresentativeInputs::new(65_536))),
            )
        } else {
            let mut stylesheet = String::from(fixtures::TEXT_PREFIX);
            let mut input = String::from("<r>");
            let output = match kind {
                "dispatch" => fixtures::append_dispatch(&mut stylesheet, &mut input, width, 16),
                "count" => {
                    stylesheet.push_str("<xsl:for-each select='r/item'>");
                    for index in 0..width {
                        fixtures::append_count(&mut stylesheet, index);
                    }
                    stylesheet.push_str("</xsl:for-each></xsl:template>");
                    input.push_str(&"<item/>".repeat(16));
                    "0".repeat(width * 16)
                }
                _ => panic!("unknown stylesheet loading fixture"),
            };
            stylesheet.push_str("</xsl:stylesheet>");
            input.push_str("</r>");
            (
                stylesheet,
                Oracle::Text {
                    source: Box::new(parse(&input)),
                    output: output.into_bytes(),
                },
            )
        };
        Self {
            source: parse(&stylesheet),
            oracle,
            memory: GlobalPool::new(),
        }
    }

    pub(crate) fn document(&self) -> Document {
        self.source.clone_deep().unwrap()
    }

    pub(crate) fn compile(document: Document) -> Stylesheet {
        Stylesheet::compile(document)
            .unwrap()
            .into_result()
            .unwrap()
    }

    pub(crate) fn verify(&self, sheet: &Stylesheet) {
        match &self.oracle {
            Oracle::Text { source, output } => {
                let mut actual = Vec::new();
                for item in sheet.transform(source.as_ref(), &self.memory) {
                    let TransformationItem::Output(mut chunk) = item.unwrap() else {
                        panic!("unexpected loading-oracle effect");
                    };
                    chunk.consume_all_slices(|bytes| actual.extend_from_slice(bytes));
                }
                assert_eq!(&actual, output);
            }
            Oracle::Business(fixture) => fixture.verify(&fixture.run_with(sheet)),
        }
    }
}
