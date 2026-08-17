#![expect(
    dead_code,
    clippy::unwrap_used,
    clippy::panic,
    reason = "benchmark fixtures, allocator variants, and independent exact-result oracles"
)]

use bytesbuf::mem::GlobalPool;
use std::env;
use std::iter;

use exemel::dom::{
    Document, Navigator, NodeHandle, NodeProvider, NodeRef, ReadOnlyDocument, SourceDocument,
};
use exemel::schematron::{Schematron, ValidationItem};
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Arity, Value, XPath};
use exemel::xslt::{
    ExtensionFunction, ExtensionFunctions, Stylesheet, TransformationItem, TransformationOptions,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[path = "../../support/alloc.rs"]
pub(crate) mod allocation;
#[path = "../../../tests/dom/support/node_provider.rs"]
mod node_provider;
use exemel::Error;
use exemel::compile::CompilationStep;
use exemel::compile::DocumentRequest;
use node_provider::{provider_links, provider_metadata, provider_reads, provider_values};

struct Provider(Arc<Document>);

impl NodeProvider for Provider {
    fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
        node_provider::visit(&*self.0, visitor);
    }
    provider_metadata!(self => &*self.0);
    provider_reads!(self => &*self.0);
}

enum Source {
    Mutable(Box<Document>),
    Compact(Box<ReadOnlyDocument>),
    Provider(Box<SourceDocument<Provider>>),
}

impl Source {
    fn new(xml: &str, store: &str) -> Self {
        let doc = document(xml);
        match store {
            "mutable" => Self::Mutable(Box::new(doc)),
            "compact" => Self::Compact(Box::new(ReadOnlyDocument::from_document(&doc).unwrap())),
            "provider" => Self::Provider(Box::new(
                SourceDocument::new(Provider(Arc::new(doc))).unwrap(),
            )),
            _ => panic!("unknown store: {store}"),
        }
    }

    fn navigator(&self) -> &dyn Navigator {
        match self {
            Self::Mutable(doc) => &**doc,
            Self::Compact(doc) => &**doc,
            Self::Provider(doc) => &**doc,
        }
    }

    fn evaluate(&self, expression: &XPath) -> exemel::Result<Value> {
        match self {
            Self::Mutable(doc) => expression.evaluate(doc.root().as_node()),
            Self::Compact(doc) => expression.evaluate(doc.root().as_node()),
            Self::Provider(doc) => expression.evaluate(doc.root()),
        }
    }

    fn answer<'a, Step, E, C>(self, request: DocumentRequest<'a, Step, E, C>) -> Result<Step, E>
    where
        C: FnOnce(Result<Option<Arc<dyn Navigator + Send + Sync>>, Error>) -> Result<Step, E> + 'a,
    {
        match self {
            Self::Mutable(doc) => request.provide(*doc),
            Self::Compact(doc) => request.provide(*doc),
            Self::Provider(doc) => request.provide(*doc),
        }
    }
}

fn document(xml: &str) -> Document {
    Document::parse(StringEventReader::from_str(xml)).unwrap()
}

struct Configuration {
    case: String,
    values: BTreeMap<String, String>,
    memory: bool,
}

impl Configuration {
    fn text<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.values.get(key).map_or(default, String::as_str)
    }

    fn number(&self, key: &str, default: usize) -> usize {
        self.values
            .get(key)
            .map_or(default, |value| value.parse().unwrap())
    }

    fn measure(&self, operation: impl FnMut()) {
        let start = Instant::now();
        let calls = self.number("calls", 1);
        let stats = if self.memory {
            allocation::measure(|| runtime_evaluation(calls, operation)).1
        } else {
            runtime_evaluation(calls, operation);
            allocation::Stats::default()
        };
        println!(
            "oracle=pass elapsed_ns={} allocations={} allocated_bytes={} peak_bytes={} retained_bytes={}",
            start.elapsed().as_nanos(),
            stats.allocations,
            stats.total,
            stats.peak,
            stats.live
        );
    }
}

// Only this operation boundary is collected. Documents, programs, and expected
// outcomes are prepared before entry, including documents supplied after suspension.
#[inline(never)]
fn runtime_evaluation(calls: usize, mut operation: impl FnMut()) {
    for _ in 0..calls {
        operation();
    }
}

pub(super) fn run(memory: bool) {
    let mut args = env::args().skip(1);
    let case = args
        .next()
        .expect("case: equality, effects, xslt, schematron");
    let values = args
        .map(|argument| {
            let (key, value) = argument.split_once('=').expect("key=value argument");
            assert!(
                [
                    "left",
                    "right",
                    "shape",
                    "store",
                    "calls",
                    "unique",
                    "terms",
                    "records",
                    "host",
                    "route",
                    "phase",
                    "rules",
                    "eligible",
                    "scope",
                    "namespaces",
                ]
                .contains(&key),
                "unknown argument: {key}"
            );
            (key.to_owned(), value.to_owned())
        })
        .collect();
    let config = Configuration {
        case,
        values,
        memory,
    };
    match config.case.as_str() {
        "equality" => equality(&config),
        "effects" => effects(&config),
        "xslt" | "schematron" => matcher(&config),
        _ => panic!("unknown case"),
    }
}

fn equality(config: &Configuration) {
    let shape = config.text("shape", "none");
    let mut xml = String::from("<r>");
    for (tag, count) in [
        ('a', config.number("left", 100)),
        ('b', config.number("right", 100)),
    ] {
        for index in 0..count {
            let value = match shape {
                "early" if index == 0 => "match".to_owned(),
                "late" if index + 1 == count => "match".to_owned(),
                "duplicates" => tag.to_string(),
                _ => format!("{tag}{index}"),
            };
            if config.number("terms", 1) == 2 {
                write!(xml, "<{tag}>{value}<part>tail</part></{tag}>").unwrap();
            } else {
                write!(xml, "<{tag}>{value}</{tag}>").unwrap();
            }
        }
    }
    xml.push_str("</r>");
    let source = Source::new(&xml, config.text("store", "mutable"));
    let expression = XPath::compile("/r/a = /r/b").unwrap();
    let expected = Value::Bool(
        config.number("left", 100) != 0
            && config.number("right", 100) != 0
            && matches!(shape, "early" | "late"),
    );
    let operation = || {
        assert_eq!(black_box(source.evaluate(&expression)).unwrap(), expected);
    };
    operation();
    config.measure(operation);
}

struct Functions(AtomicUsize);

impl ExtensionFunctions for Functions {
    fn declarations(&self) -> &[ExtensionFunction<'_>] {
        static FUNCTIONS: [ExtensionFunction<'static>; 1] = [ExtensionFunction {
            namespace: "urn:host",
            local: "value",
            arity: Arity::Exactly(1),
            id: 0,
        }];
        &FUNCTIONS
    }

    fn call(
        &self,
        id: usize,
        args: &[Value],
        _: NodeRef<'_, dyn Navigator + '_>,
    ) -> exemel::Result<Option<Value>> {
        assert_eq!(id, 0);
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(Some(args[0].clone()))
    }
}

fn effects(config: &Configuration) {
    let unique = config.number("unique", 1);
    let terms = config.number("terms", 1);
    let records = config.number("records", 1);
    let host = config.number("host", 0) != 0;
    let boolean = config.text("route", "value") == "boolean";
    let mut stylesheet = String::from(
        "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' \
         xmlns:h='urn:host'><xsl:output method='text'/><xsl:template match='/'>\
         <xsl:for-each select='r/item'>",
    );
    let mut expected = String::new();
    for index in 0..unique {
        let term = if host {
            "h:value(number(@n))"
        } else {
            "number(@n)"
        };
        let expression = iter::repeat_n(term, terms).collect::<Vec<_>>().join(" + ");
        let expression = format!("{expression} + {index}");
        if boolean {
            write!(
                stylesheet,
                "<xsl:if test='{expression} = {}'><xsl:text>{index};</xsl:text></xsl:if>",
                terms + index
            )
            .unwrap();
            write!(expected, "{index};").unwrap();
        } else {
            write!(
                stylesheet,
                "<xsl:value-of select='{expression}'/><xsl:text>;</xsl:text>"
            )
            .unwrap();
            write!(expected, "{};", terms + index).unwrap();
        }
    }
    stylesheet.push_str("</xsl:for-each></xsl:template></xsl:stylesheet>");
    let expected = expected.repeat(records);
    if config.text("phase", "runtime") == "setup" {
        let mut inputs = (0..config.number("calls", 1))
            .map(|_| document(&stylesheet))
            .collect::<Vec<_>>();
        config.measure(|| {
            black_box(
                Stylesheet::compile(inputs.pop().unwrap())
                    .unwrap()
                    .into_result()
                    .unwrap(),
            );
        });
        return;
    }
    let sheet = Stylesheet::compile(document(&stylesheet))
        .unwrap()
        .into_result()
        .unwrap();
    let input = format!("<r>{}</r>", "<item n='1'/>".repeat(records));
    let source = Source::new(&input, config.text("store", "mutable"));
    let functions = Functions(AtomicUsize::new(0));
    let options = TransformationOptions::new().with_functions(&functions);
    let memory = GlobalPool::new();
    let operation = || {
        functions.0.store(0, Ordering::Relaxed);
        let mut output = Vec::new();
        for item in sheet.transform_with_options(source.navigator(), options.clone(), &memory) {
            let TransformationItem::Output(chunk) = item.unwrap() else {
                panic!("unexpected document request");
            };
            output.extend(chunk.to_vec());
        }
        assert_eq!(output, expected.as_bytes());
        assert_eq!(
            functions.0.load(Ordering::Relaxed),
            usize::from(host) * unique * terms * records
        );
    };
    operation();
    config.measure(operation);
}

fn matcher(config: &Configuration) {
    let rules = config.number("rules", 8);
    let records = config.number("records", 128);
    let eligible = config.number("eligible", 100);
    assert!(rules > 0 && records > 0 && eligible <= 100);
    let scope = config.text("scope", "plain");
    let secondary = scope == "secondary";
    let imported = scope == "import";
    let namespaces = config.number("namespaces", 0);
    assert!(namespaces <= 2);
    let qualified = namespaces != 0;
    let first = config.text("phase", "full") == "first";
    let store = config.text("store", "mutable");
    let (element, attribute) = if qualified {
        ("p:item", "p:bucket")
    } else {
        ("item", "bucket")
    };
    let mut input = String::from("<r xmlns:q='urn:items' xmlns:s='urn:other'>");
    let mut expected = String::new();
    let expected_ids = (0..rules)
        .map(|rule| format!("r{rule}"))
        .collect::<Vec<_>>();
    for index in 0..records {
        let other_namespace = namespaces == 2 && (index % rules) % 2 == 1;
        let (source_element, source_attribute) = if other_namespace {
            ("s:item", "s:bucket")
        } else if qualified {
            ("q:item", "q:bucket")
        } else {
            ("item", "bucket")
        };
        write!(
            input,
            "<{source_element} {source_attribute}='{}'/>",
            index % rules
        )
        .unwrap();
        write!(expected, "{};", index % rules).unwrap();
    }
    input.push_str("</r>");
    let primary = Source::new(if secondary { "<primary/>" } else { &input }, store);
    let mut auxiliary = (0..=config.number("calls", 1))
        .filter(|_| secondary)
        .map(|_| Source::new(&input, store))
        .collect::<Vec<_>>();
    let memory = GlobalPool::new();
    if config.case == "xslt" {
        let header = if namespaces == 2 {
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:wrong'>"
        } else {
            "<xsl:stylesheet version='1.0' xmlns:xsl='http://www.w3.org/1999/XSL/Transform' xmlns:p='urn:items'>"
        };
        let mut sheet = String::from(header);
        if imported {
            sheet.push_str("<xsl:import href='rules.xsl'/>");
        }
        sheet.push_str("<xsl:output method='text'/><xsl:template match='/'>");
        if secondary {
            sheet.push_str("<xsl:apply-templates select=\"document('aux.xml')/r/*\"/>");
        } else {
            sheet.push_str("<xsl:apply-templates select='r/*'/>");
        }
        sheet.push_str("</xsl:template>");
        let mut templates = String::new();
        for rule in 0..rules {
            let fallback = if rule < rules * eligible / 100 {
                ""
            } else {
                " and true()"
            };
            let uri = if namespaces == 2 && rule % 2 == 1 {
                "urn:other"
            } else {
                "urn:items"
            };
            write!(templates, "<xsl:template xmlns:p='{uri}' match=\"{element}[@{attribute}='{rule}'{fallback}]\">{rule};</xsl:template>").unwrap();
        }
        if !imported {
            sheet.push_str(&templates);
        }
        sheet.push_str("</xsl:stylesheet>");
        let sheet = if imported {
            let CompilationStep::Document(request) = Stylesheet::compile(document(&sheet)).unwrap()
            else {
                panic!("expected stylesheet import")
            };
            assert_eq!(request.location(), "rules.xsl");
            request
                .provide(document(&format!("{header}{templates}</xsl:stylesheet>")))
                .unwrap()
                .into_result()
                .unwrap()
        } else {
            Stylesheet::compile(document(&sheet))
                .unwrap()
                .into_result()
                .unwrap()
        };
        let mut operation = |first: bool| {
            let mut requests = 0;
            let mut output = Vec::new();
            for item in sheet.transform(primary.navigator(), &memory) {
                match item.unwrap() {
                    TransformationItem::Output(chunk) => {
                        output.extend(chunk.to_vec());
                        if first {
                            break;
                        }
                    }
                    TransformationItem::Document(request) => {
                        assert_eq!(request.location(), "aux.xml");
                        auxiliary.pop().unwrap().answer(request).unwrap();
                        requests += 1;
                    }
                    TransformationItem::Message(message) => {
                        panic!("unexpected stylesheet message: {message}");
                    }
                }
            }
            assert_eq!(requests, usize::from(secondary));
            if first {
                assert!(!output.is_empty() && expected.as_bytes().starts_with(&output));
            } else {
                assert_eq!(output, expected.as_bytes());
            }
        };
        operation(false);
        config.measure(|| operation(first));
    } else {
        assert!(!imported, "imports apply only to XSLT");
        let mut schema = String::from(
            "<schema xmlns='http://purl.oclc.org/dsdl/schematron'>\
            <ns prefix='p' uri='urn:wrong'/><ns prefix='v' uri='urn:other'/><pattern",
        );
        if secondary {
            schema.push_str(" documents=\"'aux.xml'\"");
        }
        schema.push('>');
        for rule in 0..rules {
            let fallback = if rule < rules * eligible / 100 {
                ""
            } else {
                " and true()"
            };
            let (element, attribute) = if namespaces == 2 && rule % 2 == 1 {
                ("v:item", "v:bucket")
            } else {
                (element, attribute)
            };
            write!(schema, "<rule context=\"{element}[@{attribute}='{rule}'{fallback}]\"><report id='r{rule}' test='true()'>hit</report></rule>").unwrap();
        }
        schema.push_str("</pattern><ns prefix='p' uri='urn:items'/></schema>");
        let schema = Schematron::compile(document(&schema))
            .unwrap()
            .into_result()
            .unwrap();
        let mut operation = |first: bool| {
            let mut count = 0;
            let mut requests = 0;
            for item in schema.validate(primary.navigator()) {
                match item.unwrap() {
                    ValidationItem::Message(message) => {
                        assert_eq!(message.id(), Some(expected_ids[count % rules].as_str()));
                        assert_eq!(message.text(), "hit");
                        assert_eq!(message.test(), "true()");
                        count += 1;
                        if first {
                            break;
                        }
                    }
                    ValidationItem::Document(request) => {
                        assert_eq!(request.location(), "aux.xml");
                        auxiliary.pop().unwrap().answer(request).unwrap();
                        requests += 1;
                    }
                }
            }
            assert_eq!(requests, usize::from(secondary));
            assert_eq!(count, if first { 1 } else { records });
        };
        operation(false);
        config.measure(|| operation(first));
    }
}
