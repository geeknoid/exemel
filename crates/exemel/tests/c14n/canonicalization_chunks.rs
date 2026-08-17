#![expect(clippy::unwrap_used, reason = "test code")]
//! Fallible chunked canonical output: large and split byte pushes, fused error reporting, and
//! suspension between owned output chunks.

#[cfg(feature = "std")]
use crate::support::collect;
use bytesbuf::BytesView;
use exemel::ErrorCategory;
use exemel::c14n::{
    CanonicalizationEngine, CanonicalizationMode, CanonicalizerError, CanonicalizerErrorKind,
};
use exemel::dom::Document;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
#[cfg(feature = "std")]
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use std::future::poll_fn;
use std::iter::FusedIterator;
use std::num::NonZeroUsize;
use std::pin::pin;
#[cfg(feature = "std")]
use std::ptr;
use std::task::{Context, Poll, Waker};

fn collect_across_suspensions(
    chunks: impl Iterator<Item = Result<BytesView, CanonicalizerError>>,
) -> (Vec<u8>, usize) {
    let future = async move {
        let mut output = Vec::new();
        for chunk in chunks {
            let mut chunk = chunk?;
            let mut suspended = false;
            poll_fn(|context| {
                if suspended {
                    Poll::Ready(())
                } else {
                    suspended = true;
                    context.waker().wake_by_ref();
                    Poll::Pending
                }
            })
            .await;
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        Ok::<_, CanonicalizerError>(output)
    };
    let mut future = pin!(future);
    let mut context = Context::from_waker(Waker::noop());
    let mut suspensions = 0;
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Pending => suspensions += 1,
            Poll::Ready(result) => return (result.unwrap(), suspensions),
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn byte_canonicalization_accepts_large_single_pushes() {
    let engine = CanonicalizationEngine::builder().build();
    let xml = format!("<root>{}</root>", "<item>é😀</item>".repeat(20_000));
    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    for input in [xml.as_bytes(), utf16.as_slice()] {
        assert!(input.len() > 128 * 1024);
        for chunk_size in [input.len(), 8191] {
            let mut session = engine.canonicalize_bytes(crate::support::memory());
            let mut output = Vec::new();
            for chunk in input.chunks(chunk_size) {
                output.extend(collect(session.push(chunk).unwrap()));
            }
            output.extend(collect(session.finish().unwrap()));
            assert_eq!(output, xml.as_bytes());
        }
    }
}

#[cfg(feature = "std")]
#[test]
fn encoded_bytes_work_at_every_two_feed_split() {
    let xml = "<r a='é &amp; &#x9;'>π😀\r\n</r>";
    let engine = CanonicalizationEngine::builder().build();
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let expected = collect(engine.canonicalize(&doc, crate::support::memory()));
    let mut utf8 = vec![0xef, 0xbb, 0xbf];
    utf8.extend_from_slice(xml.as_bytes());
    let mut little_endian = vec![0xff, 0xfe];
    let mut big_endian = vec![0xfe, 0xff];
    for unit in xml.encode_utf16() {
        little_endian.extend_from_slice(&unit.to_le_bytes());
        big_endian.extend_from_slice(&unit.to_be_bytes());
    }
    for encoded in [&utf8, &little_endian, &big_endian] {
        for split in 0..=encoded.len() {
            let mut session = engine.canonicalize_bytes(crate::support::memory());
            let mut output = collect(session.push(&encoded[..split]).unwrap());
            output.extend(collect(session.push(&encoded[split..]).unwrap()));
            output.extend(collect(session.finish().unwrap()));
            assert_eq!(output, expected, "split {split}");
        }
    }
}

#[test]
fn event_errors_appear_once_and_sessions_retain_the_original_diagnostic() {
    fn fused(_: &impl FusedIterator) {}

    let engine = CanonicalizationEngine::builder().build();
    let mut session = engine.canonicalize_events(crate::support::memory());
    let event = XmlEvent::new(EventKind::EndDocument);
    let error = {
        let mut chunks = session.push(&event).unwrap();
        fused(&chunks);
        let error = chunks.next().unwrap().unwrap_err();
        assert!(chunks.next().is_none());
        assert!(chunks.next().is_none());
        error
    };
    assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
    for later in [
        session
            .push(&XmlEvent::new(EventKind::StartDocument {
                declaration: None,
            }))
            .unwrap_err(),
        session.finish().unwrap_err(),
    ] {
        assert_eq!(later.to_string(), error.to_string());
        assert_eq!(later.invalid_event_message(), error.invalid_event_message());
    }

    let mut incomplete = engine.canonicalize_events(crate::support::memory());
    let start = XmlEvent::new(EventKind::StartDocument { declaration: None });
    assert!(incomplete.push(&start).unwrap().next().is_none());
    let original = incomplete.finish().unwrap_err();
    assert_eq!(original.category(), ErrorCategory::InvalidInput);
}

#[cfg(feature = "std")]
#[test]
fn byte_errors_retain_the_same_reader_cause_after_iterator_exhaustion() {
    let engine = CanonicalizationEngine::builder().build();
    for (input, options) in [
        (
            b"<root/>".as_slice(),
            ReaderOptions::default().with_max_document_size(3),
        ),
        (b"<r>\xff", ReaderOptions::default()),
        (b"<r>\xc3", ReaderOptions::default()),
        (b"<r>", ReaderOptions::default()),
    ] {
        let mut session = engine
            .canonicalize_bytes_with_options(&options, crate::support::memory())
            .expect("compatible reader options");
        let pushed_error = {
            let mut chunks = session.push(input).unwrap();
            let error = chunks.find_map(Result::err);
            assert!(chunks.next().is_none());
            assert!(chunks.next().is_none());
            error
        };
        let original = if let Some(original) = pushed_error {
            for later in [
                session.push(b"").unwrap_err(),
                session.push(b"</root>").unwrap_err(),
                session.finish().unwrap_err(),
            ] {
                assert_eq!(later.to_string(), original.to_string());
                assert!(ptr::eq(
                    original.read_error().unwrap(),
                    later.read_error().unwrap()
                ));
            }
            original
        } else {
            let mut chunks = session.finish().unwrap();
            let error = chunks.find_map(Result::err).unwrap();
            assert!(chunks.next().is_none());
            assert!(chunks.next().is_none());
            error
        };
        assert_eq!(original.kind(), CanonicalizerErrorKind::Read);
    }
}

#[test]
fn callers_can_actually_suspend_between_owned_output_chunks() {
    let input = format!("<r>{}</r>", "é&amp;".repeat(2000));
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    let engine = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(1024).unwrap())
        .build();
    let (expected, suspensions) =
        collect_across_suspensions(engine.canonicalize(&document, crate::support::memory()));
    assert!(suspensions > 2);

    let mut reader = StringEventReader::from_str(&input);
    let mut session = engine.canonicalize_events(crate::support::memory());
    let mut output = Vec::new();
    let mut total_suspensions = 0;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let (bytes, suspensions) = collect_across_suspensions(session.push(&event).unwrap());
        output.extend(bytes);
        total_suspensions += suspensions;
    }
    session.finish().unwrap();
    assert!(total_suspensions > 2);
    assert_eq!(output, expected);

    #[cfg(feature = "std")]
    {
        let mut session = engine.canonicalize_bytes(crate::support::memory());
        let (mut output, suspensions) =
            collect_across_suspensions(session.push(input.as_bytes()).unwrap());
        assert!(suspensions > 2);
        let (tail, _) = collect_across_suspensions(session.finish().unwrap());
        output.extend(tail);
        assert_eq!(output, expected);
    }
}

fn exclusive_event_output(input: &str, chunk_size: usize) -> String {
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .output_chunk_size(NonZeroUsize::new(chunk_size).unwrap())
        .build();
    let mut reader = StringEventReader::from_str(input);
    let mut session = engine.canonicalize_events(crate::support::memory());
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        for chunk in session.push(&event.unwrap()).unwrap() {
            let mut chunk = chunk.unwrap();
            assert!(chunk.len() <= chunk_size);
            chunk.consume_all_slices(|bytes| output.extend_from_slice(bytes));
        }
    }
    session.finish().unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn exclusive_events_render_an_ancestor_binding_across_small_chunks() {
    let uri = format!("urn:{}", "u".repeat(596));
    assert_eq!(uri.len(), 600);
    assert_eq!(
        exclusive_event_output(&format!("<a xmlns:p='{uri}'><p:b/></a>"), 16),
        format!(r#"<a><p:b xmlns:p="{uri}"></p:b></a>"#)
    );
}

#[test]
fn an_event_whose_bound_equals_the_chunk_space_fills_one_chunk() {
    let name = "n".repeat(1022);
    assert_eq!(
        exclusive_event_output(&format!("<{name}/>"), 1024),
        format!("<{name}></{name}>")
    );
}

#[cfg(feature = "std")]
#[test]
fn finishing_a_byte_session_without_input_reports_an_incomplete_document() {
    let engine = CanonicalizationEngine::builder().build();
    let session = engine.canonicalize_bytes(crate::support::memory());
    let mut chunks = session.finish().unwrap();
    let error = chunks.next().unwrap().unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
    assert!(chunks.next().is_none());
}
