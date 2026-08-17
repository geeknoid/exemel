#![expect(clippy::unwrap_used, reason = "test assertions")]

use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn preserve_messages_and_svrl_chunk_limits() {
    use exemel::schematron::{SchematronForStreaming, SvrlSerializer, ValidationReport};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let schema = SchematronForStreaming::compile(ReadOnlyDocument::parse(StringEventReader::from_str("<schema><pattern><rule context='item'><assert test='@id'>é😀 &amp; missing</assert></rule></pattern></schema>")).unwrap()).unwrap().into_result().unwrap();
    event_fixture!(events, "<r><item/><item id='ok'/><item/></r>");
    let mut single = schema.validate_events();
    let mut expected = Vec::new();
    for event in &events {
        expected.extend(single.push(event).unwrap().map(Result::unwrap));
    }
    single.finish().unwrap();
    let mut batched = schema.validate_events();
    let consumed = AtomicUsize::new(0);
    let messages = batched
        .push_many(events.into_iter().inspect(|_| {
            consumed.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
    assert_eq!(consumed.load(Ordering::Relaxed), 0);
    assert_eq!(messages.map(Result::unwrap).collect::<Vec<_>>(), expected);
    batched.finish().unwrap();
    let report: ValidationReport = expected.into_iter().collect();
    assert_eq!(report.messages().len(), 2);
    let memory = GlobalPool::new();
    for limit in [1, 2, 3, 7, 65_536] {
        let mut serializer = SvrlSerializer::new(&memory).with_output_chunk_size(size(limit));
        assert_eq!(serializer.output_chunk_size(), size(limit));
        let mut actual = Vec::new();
        for message in &report {
            actual.extend(collect(serializer.push(message).unwrap(), limit));
        }
        actual.extend(collect(serializer.finish().unwrap(), limit));
        assert_eq!(actual, report.to_svrl().unwrap().as_bytes());
    }
}

use crate::batch_output::{collect, size};
use crate::owned_events::event_fixture;
use bytesbuf::mem::GlobalPool;
