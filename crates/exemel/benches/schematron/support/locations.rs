use exemel::dom::{Document, Navigator};
use std::env;

use exemel::schematron::{
    Schematron, SchematronForStreaming, SchematronForStreamingOptions, ValidationItem,
    ValidationOptions,
};

use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use std::hint::black_box;
use std::sync::atomic;

fn source(assertions: usize, findings: &str) -> String {
    let test = match findings {
        "zero" => "true()",
        "sparse" => "not(@fail)",
        _ => "false()",
    };
    format!(
        "<schema><ns prefix='p' uri='urn:p'/><pattern><rule context='item | p:item'>{}</rule></pattern></schema>",
        format!("<assert test=\"{test}\">finding</assert>").repeat(assertions)
    )
}

fn instance(width: usize, mixed: bool) -> String {
    let mut xml = String::from("<r xmlns:p='urn:p'>");
    for index in 0..width {
        let name = if mixed && index % 2 == 1 {
            "p:item"
        } else {
            "item"
        };
        let attr = if index % 128 == 127 {
            " fail='yes'"
        } else {
            ""
        };
        xml.push_str(&format!("<{name}{attr}/>"));
    }
    xml.push_str("</r>");
    xml
}

/// The widest cases report a finding with a location for every item, which exceeds the default
/// work limit.
const MAX_WORK: u64 = 1_000_000_000;

fn options() -> ValidationOptions {
    ValidationOptions::new().with_max_work(MAX_WORK)
}

pub(super) fn validate(schema: &Schematron, doc: &dyn Navigator) -> usize {
    let mut count = 0;
    for result in schema.validate_with_options(doc, options()) {
        let ValidationItem::Message(message) = result.unwrap() else {
            panic!("standalone benchmark has no document requests");
        };
        black_box(message.location());
        count += 1;
    }
    count
}

pub(super) fn validate_checked(schema: &SchematronForStreaming, xml: &str) -> usize {
    let mut reader = StringEventReader::from_str(xml);
    let mut session = schema.validate_events();
    let mut count = 0;
    while let Some(event) = reader.next_event() {
        for message in session.push(&event.unwrap()).unwrap() {
            black_box(message.unwrap().location());
            count += 1;
        }
    }
    session.finish().unwrap();
    count
}

fn verify_locations(
    schema: &Schematron,
    doc: &Document,
    width: usize,
    assertions: usize,
    findings: &str,
    mixed: bool,
) {
    let mut actual = schema.validate_with_options(doc, options());
    for index in 0..width {
        if findings == "zero" || (findings == "sparse" && index % 128 != 127) {
            continue;
        }
        let namespace = if mixed && index % 2 == 1 { "urn:p" } else { "" };
        let ordinal = if mixed { index / 2 + 1 } else { index + 1 };
        let expected = format!(
            "/*[local-name()='r'][namespace-uri()=''][1]/*[local-name()='item'][namespace-uri()='{namespace}'][{ordinal}]"
        );
        for _ in 0..assertions {
            let ValidationItem::Message(message) = actual.next().unwrap().unwrap() else {
                panic!("standalone location oracle");
            };
            assert_eq!(message.location(), expected);
            assert_eq!(message.text(), "finding");
        }
    }
    assert!(actual.next().is_none());
}

pub(super) struct Fixture {
    pub(super) schema: Schematron,
    pub(super) document: Document,
    pub(super) read_only: ReadOnlyDocument,
    pub(super) checked: SchematronForStreaming,
    pub(super) xml: String,
}

pub(super) fn enabled(case: &str) -> bool {
    let maximum = env::var("EXEMEL_SCHEMATRON_LOCATION_MAX_WIDTH")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(16384);
    let width: usize = case
        .strip_prefix('w')
        .unwrap()
        .split('_')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    width <= maximum
}

pub(super) fn fixture(width: usize, assertions: usize, findings: &str, mixed: bool) -> Fixture {
    let source = source(assertions, findings);
    let schema =
        super::compile_schematron(Document::parse(StringEventReader::from_str(&source)).unwrap())
            .unwrap();
    let xml = instance(width, mixed);
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let expected = match findings {
        "zero" => 0,
        "sparse" => width / 128 * assertions,
        _ => width * assertions,
    };
    assert_eq!(validate(&schema, &document), expected);
    verify_locations(&schema, &document, width, assertions, findings, mixed);
    let counted = super::counted_navigator::CountedNavigator::adapt(&document);
    assert_eq!(validate(&schema, &counted), expected);
    eprintln!(
        "LOCATION_VISITS w{width}_a{assertions}_{findings}_mixed{mixed} predecessor={} successor={}",
        counted
            .provider()
            .predecessor_calls
            .load(atomic::Ordering::Relaxed),
        counted
            .provider()
            .successor_calls
            .load(atomic::Ordering::Relaxed),
    );
    let CompilationStep::Complete(checked) = SchematronForStreaming::compile_with_options(
        Document::parse(StringEventReader::from_str(&source)).unwrap(),
        SchematronForStreamingOptions::default().with_max_work(MAX_WORK),
    )
    .unwrap() else {
        panic!("standalone checked benchmark")
    };
    assert_eq!(validate_checked(&checked, &xml), expected);
    let read_only = ReadOnlyDocument::parse(StringEventReader::from_str(&xml)).unwrap();
    assert_eq!(validate(&schema, &read_only), expected);
    Fixture {
        schema,
        document,
        read_only,
        checked,
        xml,
    }
}

pub(super) fn text(depth: usize, assertions: usize) -> (Schematron, Document) {
    let source = format!(
        "<schema><pattern><rule context='text()'>{}</rule></pattern></schema>",
        "<assert test='false()'>finding</assert>".repeat(assertions),
    );
    let schema =
        super::compile_schematron(Document::parse(StringEventReader::from_str(&source)).unwrap())
            .unwrap();
    let xml = format!(
        "{}{}{}",
        "<r>".repeat(depth),
        "text<other/><![CDATA[cdata]]><other/>".repeat(128),
        "</r>".repeat(depth),
    );
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut output = schema.validate(&document);
    let prefix = "/*[local-name()='r'][namespace-uri()=''][1]".repeat(depth);
    for ordinal in 1..=256 {
        for _ in 0..assertions {
            let ValidationItem::Message(message) = output.next().unwrap().unwrap() else {
                panic!("standalone text control");
            };
            assert_eq!(message.location(), format!("{prefix}/text()[{ordinal}]"));
        }
    }
    assert!(output.next().is_none());
    drop(output);
    (schema, document)
}
