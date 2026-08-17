use bytesbuf::mem::GlobalPool;
use exemel::dom::{Navigator, NodeRef, ReadOnlyDocument};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Value};
use exemel::xslt::{
    ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct CountingHost {
    declarations: [ExtensionFunction<'static>; 2],
    extra_function: bool,
    calls: AtomicUsize,
}

impl CountingHost {
    pub(crate) fn new(id: usize, extra_function: bool) -> Self {
        Self {
            declarations: [
                ExtensionFunction {
                    namespace: "urn:benchmark:host",
                    local: "double",
                    arity: Arity::Exactly(1),
                    id,
                },
                ExtensionFunction {
                    namespace: "urn:benchmark:host",
                    local: "unused",
                    arity: Arity::Exactly(0),
                    id: usize::MAX,
                },
            ],
            extra_function,
            calls: AtomicUsize::new(0),
        }
    }

    pub(crate) fn calls(&self) -> usize {
        self.calls.load(Ordering::Relaxed)
    }

    pub(crate) fn reset(&self) {
        self.calls.store(0, Ordering::Relaxed);
    }
}

impl ExtensionFunctions for CountingHost {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        if self.extra_function {
            &self.declarations
        } else {
            &self.declarations[..1]
        }
    }

    fn call(
        &self,
        id: usize,
        args: &[Value],
        _context: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        assert_eq!(id, self.declarations[0].id);
        assert_eq!(args.len(), 1);
        let Value::Num(value) = &args[0] else {
            panic!("host fixture requires a numeric argument");
        };
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Some(Value::Num(value * 2.0)))
    }
}

pub(crate) struct CallInputs {
    sheet: Stylesheet,
    source: ReadOnlyDocument,
    memory: GlobalPool,
    host: CountingHost,
    expected: Vec<u8>,
    records: usize,
}

impl CallInputs {
    pub(crate) fn new(records: usize) -> Self {
        let (source, expected) = records_and_expected(records, true);
        let input = Self {
            sheet: stylesheet("concat('v', string(h:double(number(@id))), ';')"),
            source: parse(&source),
            memory: GlobalPool::new(),
            host: CountingHost::new(0, false),
            expected,
            records,
        };
        input.verify(&input.run());
        input
    }

    pub(crate) fn run(&self) -> Vec<u8> {
        self.host.reset();
        let options = TransformationOptions::new().with_functions(&self.host);
        let mut output = Vec::new();
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            let TransformationItem::Output(mut chunk) = item.unwrap() else {
                panic!("unexpected host-call fixture effect");
            };
            chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
        output
    }

    pub(crate) fn verify(&self, output: &[u8]) {
        assert_eq!(output, self.expected);
        assert_eq!(self.host.calls(), self.records);
    }
}

pub(crate) struct DocumentCallInputs {
    sheet: Stylesheet,
    source: ReadOnlyDocument,
    memory: GlobalPool,
    responses: VecDeque<(String, ReadOnlyDocument)>,
    expected: Vec<u8>,
    records: usize,
}

pub(crate) struct DocumentCallOutput {
    bytes: Vec<u8>,
    requests: usize,
}

impl DocumentCallInputs {
    pub(crate) fn new(records: usize) -> Self {
        let mut control = Self::prepared(records);
        let output = control.run();
        control.verify(&output);
        Self::prepared(records)
    }

    fn prepared(records: usize) -> Self {
        let (source, expected) = records_and_expected(records, false);
        let responses = (0..records)
            .map(|index| {
                (
                    format!("aux-{index}"),
                    parse(&format!("<aux><item n='{index}'/></aux>")),
                )
            })
            .collect();
        Self {
            sheet: stylesheet(
                "concat('v', string(document(concat('aux-', @id))/aux/item/@n), ';')",
            ),
            source: parse(&source),
            memory: GlobalPool::new(),
            responses,
            expected,
            records,
        }
    }

    pub(crate) fn run(&mut self) -> DocumentCallOutput {
        let mut output = DocumentCallOutput {
            bytes: Vec::new(),
            requests: 0,
        };
        let options = TransformationOptions::new().with_max_secondary_documents(self.records);
        for item in self
            .sheet
            .transform_with_options(&self.source, options, &self.memory)
        {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|bytes| output.bytes.extend_from_slice(bytes));
                }
                TransformationItem::Document(request) => {
                    let (uri, document) = self.responses.pop_front().unwrap();
                    assert_eq!(request.location(), uri);
                    request.provide(document).unwrap();
                    output.requests += 1;
                }
                TransformationItem::Message(_) => panic!("unexpected document-call message"),
            }
        }
        output
    }

    pub(crate) fn verify(&self, output: &DocumentCallOutput) {
        assert_eq!(output.bytes, self.expected);
        assert_eq!(output.requests, self.records);
        assert!(self.responses.is_empty());
    }
}

fn parse(xml: &str) -> ReadOnlyDocument {
    ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap()
}

pub(crate) fn stylesheet(expression: &str) -> Stylesheet {
    Stylesheet::compile(parse(&format!(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
         xmlns:h='urn:benchmark:host'><xsl:output method='text'/>\
         <xsl:template match='/'><xsl:for-each select='r/item'>\
         <xsl:value-of select=\"{expression}\"/>\
         </xsl:for-each></xsl:template></xsl:stylesheet>"
    )))
    .unwrap()
    .into_result()
    .unwrap()
}

pub(crate) fn records_and_expected(records: usize, double: bool) -> (String, Vec<u8>) {
    let mut source = String::from("<r>");
    let mut expected = String::new();
    for index in 0..records {
        write!(source, "<item id='{index}'/>").unwrap();
        write!(expected, "v{};", if double { index * 2 } else { index }).unwrap();
    }
    source.push_str("</r>");
    (source, expected.into_bytes())
}
