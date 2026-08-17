//! Batched `EventWriter` output.
#![expect(clippy::unwrap_used, reason = "test assertions")]
use crate::batch_output::{collect, size};
use std::mem;

use crate::owned_events::{event_fixture, reborrow};
use bytesbuf::mem::GlobalPool;
use exemel::Error;
use exemel::stream::adapters::IoEventWriter;
use exemel::stream::{EventWriter, OutputEncoding, WriterOptions};
use exemel::{ErrorCategory, model::XmlEvent};
use std::iter;
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn push_many_matches_shared_serialization_for_all_encodings_and_chunk_limits() {
    event_fixture!(
        events,
        "<?xml version='1.0'?><r xmlns:p='urn:p' a='é&#x9;&amp;'><p:x>😀&lt;&amp;</p:x><![CDATA[é😀]]><!--ok--><?p data?></r>",
    );
    for encoding in [
        OutputEncoding::Utf8,
        OutputEncoding::Utf16Le,
        OutputEncoding::Utf16Be,
    ] {
        for limit in [1, 2, 3, 7, 4096, 65_536, 131_072] {
            let options = WriterOptions::new()
                .with_encoding(encoding)
                .with_write_bom(true)
                .with_output_chunk_size(size(limit));
            let memory = bytesbuf::mem::GlobalPool::new();
            let mut expected = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
            for event in &events {
                expected.push(event).unwrap();
            }
            let expected = {
                expected.finish().unwrap();
                expected.into_inner().unwrap()
            };
            let retained = {
                let memory = GlobalPool::new();
                let mut writer = EventWriter::with_options(options, &memory);
                let mut retained = writer
                    .push_many(events.iter().map(reborrow))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                assert!(retained.iter().all(|chunk| chunk.len() == limit));
                retained.extend(writer.finish().unwrap());
                retained
            };
            assert_eq!(
                collect(retained.into_iter().map(Ok::<_, Error>), limit),
                expected
            );
        }
    }
}

#[test]
fn push_many_is_lazy_coalesced_and_stops_at_the_first_invalid_event() {
    event_fixture!(events, "<r>text</r>");
    let memory = GlobalPool::new();
    let consumed = AtomicUsize::new(0);
    let mut writer = EventWriter::new(&memory);
    let chunks = writer
        .push_many(events.iter().inspect(|_| {
            consumed.fetch_add(1, Ordering::Relaxed);
        }))
        .unwrap();
    assert_eq!(consumed.load(Ordering::Relaxed), 0);
    let output: Vec<_> = chunks.map(Result::unwrap).collect();
    assert_eq!(output, [] as [bytesbuf::BytesView; 0]);
    assert_eq!(consumed.load(Ordering::Relaxed), events.len());
    assert!(writer.finish().unwrap().is_some());

    for advance in [false, true] {
        for abandon in [false, true] {
            let expected = b"<?xml version=\"1.0\"?><r>text</r>";
            let options = WriterOptions::new().with_output_chunk_size(size(expected.len()));
            let mut writer = EventWriter::with_options(options, &memory);
            let mut batch = writer.push_many(events.iter().map(reborrow)).unwrap();
            if advance {
                let mut chunk = batch.next().unwrap().unwrap();
                let mut bytes = Vec::new();
                chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
                assert_eq!(bytes, expected);
            }
            if abandon {
                mem::forget(batch);
                assert!(writer.failure().is_none());
            } else {
                drop(batch);
                assert_eq!(
                    writer.failure().unwrap().category(),
                    ErrorCategory::Cancelled
                );
            }
            let error = writer.push_many(events.iter()).unwrap_err();
            assert_eq!(error.category(), ErrorCategory::Cancelled);
            assert_eq!(writer.failure(), Some(&error));
            assert_eq!(writer.finish().unwrap_err(), error);
        }
    }

    let mut writer = EventWriter::new(&memory);
    consumed.store(0, Ordering::Relaxed);
    let input = events
        .iter()
        .chain([events.last().unwrap(), events.last().unwrap()])
        .inspect(|_| {
            consumed.fetch_add(1, Ordering::Relaxed);
        });
    let error = {
        let mut chunks = writer.push_many(input).unwrap();
        let error = chunks.next().unwrap().unwrap_err();
        assert!(chunks.next().is_none());
        error
    };
    assert_eq!(consumed.load(Ordering::Relaxed), events.len() + 1);
    assert_eq!(
        writer
            .push_many(iter::empty::<XmlEvent<'static, 'static>>())
            .unwrap_err(),
        error
    );
    assert_eq!(writer.finish().unwrap_err(), error);
}

#[test]
fn push_many_emits_full_size_chunks_for_a_large_text_event() {
    let xml = format!("<r>{}</r>", "x".repeat(1_048_576));
    event_fixture!(events, &xml);
    assert_eq!(WriterOptions::new().output_chunk_size().get(), 65_536);
    for options in [
        WriterOptions::new(),
        WriterOptions::new().with_output_chunk_size(size(131_072)),
    ] {
        let options = options.with_write_declaration(false);
        let memory = GlobalPool::new();
        let mut writer = EventWriter::with_options(options.clone(), &memory);
        let mut chunks = writer.push_many(&events).unwrap();
        let mut total = 0;
        let mut maximum = 0;
        for chunk in &mut chunks {
            let chunk = chunk.unwrap();
            assert_eq!(chunk.len(), options.output_chunk_size().get());
            maximum = maximum.max(chunk.len());
            total += chunk.len();
        }
        drop(chunks);
        if let Some(chunk) = writer.finish().unwrap() {
            assert!(chunk.len() < options.output_chunk_size().get());
            total += chunk.len();
        }
        assert_eq!(maximum, options.output_chunk_size().get());
        assert_eq!(total, xml.len());
    }
}
