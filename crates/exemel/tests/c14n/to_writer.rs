//! Canonical byte-sink output of documents and subtrees.
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::LegacyNavigatorExt;
use core::str;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::stream::adapters::StringEventReader;
use std::io::{self, Write};
use std::num::NonZeroUsize;

#[derive(Default)]
struct RecordingSink {
    chunks: Vec<Vec<u8>>,
    fail_after: Option<usize>,
}

impl Write for RecordingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.fail_after == Some(self.chunks.len()) {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "destination failed",
            ));
        }
        self.chunks.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn document_writer_matches_string_across_modes_and_emits_incrementally() {
    let doc = Document::parse(StringEventReader::from_str("<?before x?><r xmlns='urn:x' xmlns:p='urn:p' p:attr='a&amp;b'><p:child>text &amp; more</p:child><!--after--></r><?after y?>"))
    .unwrap();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        for comments in [false, true] {
            let options = CanonicalizationEngine::builder()
                .mode(mode)
                .comments(comments)
                .output_chunk_size(NonZeroUsize::new(16).unwrap())
                .build();
            let mut sink = RecordingSink::default();
            options.write_document(&doc, &mut sink).unwrap();
            assert!(
                sink.chunks.len() > 1,
                "writer must not assemble the whole output before writing"
            );
            let output: Vec<u8> = sink.chunks.into_iter().flatten().collect();
            assert_eq!(output, options.collect_document(&doc).as_bytes());
        }
    }
}

#[test]
fn subtree_writer_matches_string_with_standard_io_writer() {
    let doc = Document::parse(StringEventReader::from_str(
        "<outer xmlns:p='urn:p' xml:lang='en'><p:child a='1'><leaf/></p:child></outer>",
    ))
    .unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let child = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let options = CanonicalizationEngine::builder().build();
    let mut bytes = Vec::new();
    options
        .write_subtree(
            NavigatorExt::node(&doc, child).expect("retained source node"),
            &mut bytes,
        )
        .unwrap();
    assert_eq!(
        bytes,
        options
            .collect_subtree(NavigatorExt::node(&doc, child).expect("retained source node"))
            .as_bytes()
    );
}

#[test]
fn writer_propagates_failure_without_writing_more_bytes() {
    let doc = Document::parse(StringEventReader::from_str("<r><a/><b/></r>")).unwrap();
    let mut sink = RecordingSink {
        fail_after: Some(1),
        ..RecordingSink::default()
    };
    let error = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(3).unwrap())
        .build()
        .write_document(&doc, &mut sink)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(error.to_string(), "destination failed");
    assert_eq!(sink.chunks.len(), 1);
    assert_eq!(sink.chunks[0], b"<r>");
}

#[test]
fn writer_retries_short_writes() {
    struct ShortWriter(Vec<u8>);

    impl Write for ShortWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let len = buf.len().min(3);
            self.0.extend_from_slice(&buf[..len]);
            Ok(len)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let doc = Document::parse(StringEventReader::from_str(
        "<r><child>text &amp; more</child></r>",
    ))
    .unwrap();
    let mut writer = ShortWriter(Vec::new());
    CanonicalizationEngine::builder()
        .build()
        .write_document(&doc, &mut writer)
        .unwrap();
    assert_eq!(
        writer.0,
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc)
            .as_bytes()
    );
}

#[test]
fn enormous_chunk_limit_is_not_an_eager_allocation_request() {
    for text in [String::new(), "x".repeat(65_537)] {
        let expected = format!("<r>{text}</r>");
        let doc = Document::parse(StringEventReader::from_str(&expected)).unwrap();
        let options = CanonicalizationEngine::builder()
            .output_chunk_size(NonZeroUsize::MAX)
            .build();
        let memory = bytesbuf::mem::GlobalPool::new();
        let mut actual = Vec::new();
        for chunk in options.canonicalize(&doc, &memory) {
            chunk
                .unwrap()
                .consume_all_slices(|slice| actual.extend_from_slice(slice));
        }
        assert_eq!(actual, expected.as_bytes());
    }
}

#[test]
fn long_text_is_escaped_in_utf8_safe_chunks() {
    let xml = format!(
        "<r>{}</r>",
        "é<&"
            .repeat(12_000)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
    );
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let mut sink = RecordingSink::default();
    CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(8192).unwrap())
        .build()
        .write_document(&doc, &mut sink)
        .unwrap();
    assert!(sink.chunks.len() > 3);
    assert!(sink.chunks.iter().all(|chunk| chunk.len() <= 8192));
    let output: Vec<u8> = sink.chunks.into_iter().flatten().collect();
    assert_eq!(
        output,
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc)
            .as_bytes()
    );
}

#[test]
fn writer_preserves_code_point_split_at_chunk_boundary() {
    let text = format!(
        "{}é{}",
        "x".repeat(8192 - "<r>".len() - 1),
        "y".repeat(8192)
    );
    let doc = Document::parse(StringEventReader::from_str(&(format!("<r>{text}</r>")))).unwrap();
    let mut sink = RecordingSink::default();
    CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(8192).unwrap())
        .build()
        .write_document(&doc, &mut sink)
        .unwrap();
    assert!(sink.chunks.len() >= 3);
    let output: Vec<u8> = sink.chunks.into_iter().flatten().collect();
    assert_eq!(
        output,
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc)
            .as_bytes()
    );
    assert!(
        output
            .windows("é".len())
            .any(|bytes| bytes == "é".as_bytes())
    );
    let mut subtree_sink = RecordingSink::default();
    CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(8192).unwrap())
        .build()
        .write_subtree(
            NavigatorExt::node(
                &doc,
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap(),
            )
            .expect("retained source node"),
            &mut subtree_sink,
        )
        .unwrap();
    assert!(
        subtree_sink
            .chunks
            .iter()
            .all(|chunk| str::from_utf8(chunk).is_ok())
    );
    let subtree_output: Vec<u8> = subtree_sink.chunks.into_iter().flatten().collect();
    assert_eq!(subtree_output, output);
    assert_eq!(subtree_output, format!("<r>{text}</r>").as_bytes());
}

use crate::c14n_collected::CollectCanonicalization as _;
