use std::hint;
use std::sync::OnceLock;

use exemel::bench_reader::Corpus;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, SchemaForStreaming};

#[path = "schemas.rs"]
mod schemas;

pub(super) fn source(types: usize) -> &'static Document {
    static DOCUMENTS: [OnceLock<Document>; 3] = [const { OnceLock::new() }; 3];
    let index = [10, 100, 1000]
        .iter()
        .position(|candidate| *candidate == types)
        .expect("known preparation population");
    DOCUMENTS[index].get_or_init(|| {
        Document::parse(StringEventReader::from_str(&schemas::prepared_schema(
            types,
        )))
        .unwrap()
    })
}

pub(super) fn compile(document: Document) -> Schema {
    super::complete_without_references(Schema::compile(document).unwrap())
}

pub(super) fn first_document() -> &'static Document {
    static DOCUMENT: OnceLock<Document> = OnceLock::new();
    DOCUMENT
        .get_or_init(|| Document::parse(StringEventReader::from_str("<r0><v>7</v></r0>")).unwrap())
}

pub(super) struct FirstInput {
    pub(super) schema: Schema,
    pub(super) document: &'static Document,
}

pub(super) fn first(types: usize) -> FirstInput {
    FirstInput {
        schema: compile(source(types).clone_deep().unwrap()),
        document: first_document(),
    }
}

pub(super) struct WarmInput {
    pub(super) schema: Schema,
    pub(super) documents: Vec<Document>,
}

pub(super) struct StreamingInput {
    pub(super) schema: SchemaForStreaming,
    pub(super) documents: Vec<String>,
}

pub(super) fn streaming(types: usize, count: usize) -> StreamingInput {
    let schema = SchemaForStreaming::compile(source(types).clone_deep().unwrap())
        .unwrap()
        .into_result()
        .expect("preparation schema supports streaming");
    schema
        .validate_str("<r0><v>7</v></r0>")
        .unwrap()
        .into_result()
        .unwrap();
    let documents = (0..count)
        .map(|index| format!("<r{0}><v>7</v></r{0}>", index % types))
        .collect();
    StreamingInput { schema, documents }
}

pub(super) fn warm(types: usize, count: usize) -> WarmInput {
    let schema = compile(source(types).clone_deep().unwrap());
    schema
        .validate(first_document())
        .expect("assessment completed")
        .into_result()
        .unwrap();
    let documents = (0..count)
        .map(|index| {
            Document::parse(StringEventReader::from_str(&format!(
                "<r{0}><v>7</v></r{0}>",
                index % types
            )))
            .unwrap()
        })
        .collect();
    WarmInput { schema, documents }
}

pub(super) fn general_attributes(width: usize, records: usize, case: &str) -> (Schema, Document) {
    let (source, xml, valid) = schemas::width_fixture(width, records, case);
    let schema = compile(Document::parse(StringEventReader::from_str(&source)).unwrap());
    let document = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    assert_eq!(
        schema
            .validate(&document)
            .expect("assessment completed")
            .is_valid(),
        valid
    );
    (schema, document)
}

pub(super) struct CheckedAttributeInput {
    pub(super) schema: SchemaForStreaming,
    pub(super) events: Corpus<'static>,
    pub(super) xml: &'static str,
}

pub(super) fn checked_attributes(
    width: usize,
    records: usize,
    case: &str,
) -> CheckedAttributeInput {
    general_attributes(width, records, case);
    let (source, xml, valid) = schemas::width_fixture(width, records, case);
    let schema =
        SchemaForStreaming::compile(Document::parse(StringEventReader::from_str(&source)).unwrap())
            .unwrap()
            .into_result()
            .expect("selected width case supports streaming");
    let xml = Box::leak(xml.into_boxed_str());
    let events = Corpus::parse(xml).unwrap();
    let input = CheckedAttributeInput {
        schema,
        events,
        xml,
    };
    assert_eq!(events_valid(&input), valid);
    assert_eq!(bytes_valid(&input), valid);
    input
}

pub(super) fn events_valid(input: &CheckedAttributeInput) -> bool {
    let mut session = input.schema.validate_events();
    for event in input.events.iter() {
        session.push(&event).unwrap();
    }
    session.finish().expect("assessment completed").is_valid()
}

pub(super) fn bytes_valid(input: &CheckedAttributeInput) -> bool {
    let mut session = input.schema.byte_validator();
    session
        .push(hint::black_box(input.xml.as_bytes()))
        .and_then(|()| session.finish())
        .expect("assessment completed")
        .is_valid()
}
