#![expect(clippy::unwrap_used, reason = "test assertions")]

use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;

#[test]
fn document_subset_event_and_byte_outputs_respect_tiny_limits() {
    use exemel::c14n::CanonicalizationEngine;
    use exemel::dom::NodeRef;

    let xml = "<r a='é&#x9;&amp;'>😀&lt;&amp;</r>";
    event_fixture!(events, xml);
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let compact = ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap();
    let memory = GlobalPool::new();
    let expected = collect(
        CanonicalizationEngine::builder()
            .build()
            .canonicalize(&doc, &memory),
        65_536,
    );
    for limit in [1, 2, 3, 7, 65_536] {
        let engine = CanonicalizationEngine::builder()
            .output_chunk_size(size(limit))
            .build();
        assert_eq!(
            collect(engine.canonicalize(&compact, &memory), limit),
            expected
        );
        // A node-set omits attribute-axis nodes unless they are explicitly selected.
        let subset = collect(
            engine.canonicalize_subset(
                &doc,
                doc.root()
                    .as_node()
                    .descendants_and_self()
                    .map(NodeRef::handle),
                &memory,
            ),
            limit,
        );
        assert_eq!(subset, "<r>😀&lt;&amp;</r>".as_bytes());
        let mut session = engine.canonicalize_events(&memory);
        assert_eq!(
            collect(session.push_many(&events).unwrap(), limit),
            expected
        );
        session.finish().unwrap();
        let mut session = engine.canonicalize_bytes(&memory);
        let mut actual = collect(session.push(xml.as_bytes()).unwrap(), limit);
        actual.extend(collect(session.finish().unwrap(), limit));
        assert_eq!(actual, expected);
    }
}

#[test]
fn completed_event_batches_reject_more_input_without_consuming_the_next_batch() {
    use exemel::c14n::CanonicalizationEngine;
    use exemel::model::XmlEvent;
    use std::sync::atomic::{AtomicUsize, Ordering};

    event_fixture!(events, "<r/>");
    let memory = GlobalPool::new();
    let mut session = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(&memory);
    assert_eq!(
        collect(session.push_many(&events).unwrap(), 65_536),
        b"<r></r>"
    );
    let reads = AtomicUsize::new(0);
    let later = [XmlEvent::text("later")];
    let error = session
        .push_many(later.iter().inspect(|_| {
            reads.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap_err();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(error.category(), ErrorCategory::InvalidState);
    assert!(
        error
            .to_string()
            .contains("input after end of XML document")
    );
    assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
}

use crate::batch_output::{collect, size};
use crate::owned_events::event_fixture;
use bytesbuf::mem::GlobalPool;
