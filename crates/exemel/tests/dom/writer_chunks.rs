//! Direct byte output of both document stores as writer chunks.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use bytesbuf::BytesView;
use bytesbuf::mem::{GlobalPool, Memory};
#[cfg(feature = "readonly-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    AttributeRef, Document, DocumentLoadOptions, LoadRequest, NamespaceRef, WriterChunks,
};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{OutputEncoding, WriterOptions};
use std::iter::FusedIterator;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};

fn unavailable_subset(request: LoadRequest<'_>) {
    let LoadRequest::Resource(request) = request else {
        panic!("unexpected inclusion");
    };
    assert_eq!(request.system_id(), "urn:test");
    request.unavailable();
}

#[derive(Debug)]
struct OutputMemory {
    pool: GlobalPool,
    largest_request: AtomicUsize,
}

impl OutputMemory {
    fn new() -> Self {
        Self {
            pool: GlobalPool::new(),
            largest_request: AtomicUsize::new(0),
        }
    }
}

impl Memory for OutputMemory {
    fn reserve(&self, min_bytes: usize) -> bytesbuf::BytesBuf {
        self.largest_request.fetch_max(min_bytes, Ordering::Relaxed);
        self.pool.reserve(min_bytes)
    }
}

fn options(limit: usize) -> WriterOptions {
    WriterOptions::new().with_output_chunk_size(NonZeroUsize::new(limit).unwrap())
}

fn collect(chunks: impl IntoIterator<Item = exemel::Result<BytesView>>, limit: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for chunk in chunks {
        let mut chunk = chunk.unwrap();
        assert!(!chunk.is_empty());
        assert!(chunk.len() <= limit);
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    bytes
}

#[test]
fn document_stores_return_dom_writer_chunks() {
    let memory = GlobalPool::new();
    let doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut chunks: WriterChunks<'_> = doc.to_chunks(&memory);
    assert!(format!("{chunks:?}").contains("done: false"));
    assert!(format!("{chunks:?}").contains("failure: None"));
    assert_eq!(collect(chunks.by_ref(), 65_536), b"<r></r>");
    assert!(format!("{chunks:?}").contains("done: true"));
    assert!(chunks.next().is_none());

    #[cfg(feature = "readonly-dom")]
    {
        let doc = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
        let chunks: WriterChunks<'_> = doc.to_chunks(&memory);
        assert_eq!(collect(chunks, 65_536), b"<r></r>");
    }
}

#[test]
fn encodings_namespaces_and_tiny_chunks_match_serialized_bytes() {
    let doc = Document::parse(StringEventReader::from_str("<?xml version='1.0'?><r xmlns='urn:r' xmlns:p='urn:p' a='é&#x9;&amp;'><p:x>😀&lt;&amp;</p:x><![CDATA[é😀]]><!--ok--><?p data?></r>"))
    .unwrap();
    let memory = GlobalPool::new();
    assert_eq!(WriterOptions::new().output_chunk_size().get(), 65_536);
    for encoding in [
        OutputEncoding::Utf8,
        OutputEncoding::Utf16Le,
        OutputEncoding::Utf16Be,
    ] {
        for limit in [1, 2, 3, 7, 65_536, 131_072] {
            let options = options(limit)
                .with_encoding(encoding)
                .with_write_bom(true)
                .with_indent(Some("  ".into()));
            let expected = doc.to_bytes_with_options(&options).unwrap();
            assert_eq!(
                collect(doc.to_chunks_with_options(options, &memory), limit),
                expected
            );
        }
    }
}

#[test]
fn empty_fragments_have_no_bom_or_chunks() {
    let memory = GlobalPool::new();
    let empty = Document::new().unwrap();
    let nonempty = Document::parse_str("<r/>").unwrap();
    for (encoding, expected) in [
        (OutputEncoding::Utf8, b"\xEF\xBB\xBF<r></r>".as_slice()),
        (OutputEncoding::Utf16Le, b"\xFF\xFE<\0r\0>\0<\0/\0r\0>\0"),
        (OutputEncoding::Utf16Be, b"\xFE\xFF\0<\0r\0>\0<\0/\0r\0>"),
    ] {
        let options = options(1)
            .with_fragments(true)
            .with_encoding(encoding)
            .with_write_bom(true);
        assert_eq!(empty.to_bytes_with_options(&options).unwrap(), b"");
        assert!(
            empty
                .to_chunks_with_options(options.clone(), &memory)
                .next()
                .is_none()
        );
        assert_eq!(nonempty.to_bytes_with_options(&options).unwrap(), expected);
        assert_eq!(
            collect(nonempty.to_chunks_with_options(options, &memory), 1),
            expected
        );
    }
}

#[test]
fn declarations_and_forests_follow_explicit_document_or_fragment_structure() {
    let memory = GlobalPool::new();
    let mut doc = Document::new().unwrap();
    let first = doc.create_element("a").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(first)
        .unwrap();
    let text = doc.create_text("tail & ").unwrap().into_handle();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(text)
        .unwrap();
    let second = doc.create_element("b").unwrap().into_handle().as_node();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(second)
        .unwrap();
    doc.to_chunks(&memory).next().unwrap().unwrap_err();
    assert_eq!(
        collect(
            doc.to_chunks_with_options(options(3).with_fragments(true), &memory),
            3
        ),
        b"<a></a>tail &amp; <b></b>"
    );

    let declared = Document::parse(StringEventReader::from_str(
        "<?xml version='1.0' standalone='yes'?><r/>",
    ))
    .unwrap();
    assert_eq!(
        collect(declared.to_chunks(&memory), 65_536),
        b"<?xml version=\"1.0\" standalone=\"yes\"?><r></r>"
    );
    assert_eq!(
        collect(
            declared
                .resolve(declared.root_handle())
                .unwrap()
                .to_chunks(&memory),
            65_536
        ),
        b"<r></r>"
    );
    assert_eq!(
        collect(
            declared
                .resolve(declared.root_handle())
                .unwrap()
                .to_chunks_with_options(options(1), &memory),
            1,
        ),
        b"<?xml version=\"1.0\" standalone=\"yes\"?><r></r>"
    );
}

#[test]
fn subtree_namespace_synthesis_is_independent_of_ancestors_and_siblings() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r xmlns:p='urn:p'><p:item p:a='é'><child xmlns='urn:c'/></p:item><unrelated/></r>",
    ))
    .unwrap();
    let root = doc.document_element().unwrap();
    let item = root.as_node().first_child().unwrap();
    let memory = GlobalPool::new();
    let expected = item.to_xml_string().unwrap();
    assert!(expected.contains("xmlns:p=\"urn:p\""));
    assert!(!expected.contains("unrelated"));
    assert_eq!(
        collect(item.to_chunks_with_options(options(1), &memory), 1),
        expected.as_bytes()
    );

    let generated = doc
        .create_element_ns(Some("urn:generated"), None::<&str>, "generated")
        .unwrap()
        .into_handle()
        .as_node();
    doc.edit(generated)
        .unwrap()
        .into_element()
        .unwrap()
        .set_attribute_ns(Some("urn:attr"), None, "a", "é & 😀")
        .unwrap();
    let expected = doc.resolve(generated).unwrap().to_xml_string().unwrap();
    assert!(expected.contains("xmlns=\"urn:generated\""));
    assert!(expected.contains("urn:attr"));
    assert_eq!(
        collect(doc.resolve(generated).unwrap().to_chunks(&memory), 65_536),
        expected.as_bytes()
    );
}

#[test]
fn every_leaf_subtree_matches_existing_string_output() {
    let doc = Document::parse_with_options(StringEventReader::from_str("<?xml version='1.0'?><!DOCTYPE r SYSTEM 'urn:test'><r xmlns:p='urn:p' p:a='v'>é &amp; 😀<![CDATA[é😀]]><!--ok--><?pi data?></r>"),
        &DocumentLoadOptions::new(), Some(&mut |request| {
            unavailable_subset(request);
            Ok(())
        }))
    .unwrap();
    let root = doc.document_element().unwrap();
    let nodes: Vec<_> = doc
        .root()
        .as_node()
        .children()
        .chain(root.as_node().children())
        .chain(root.attributes().map(AttributeRef::as_node))
        .chain(root.namespaces().map(NamespaceRef::as_node))
        .collect();
    let memory = GlobalPool::new();
    for node in nodes {
        let expected = node.to_xml_string().unwrap();
        assert_eq!(
            collect(node.to_chunks(&memory), 65_536),
            expected.as_bytes(),
            "{:?}",
            node.kind(),
        );
        for encoding in [OutputEncoding::Utf16Le, OutputEncoding::Utf16Be] {
            let options = options(1).with_encoding(encoding);
            let expected: Vec<_> = expected
                .encode_utf16()
                .flat_map(|unit| match encoding {
                    OutputEncoding::Utf16Le => unit.to_le_bytes(),
                    _ => unit.to_be_bytes(),
                })
                .collect();
            assert_eq!(
                collect(node.to_chunks_with_options(options, &memory), 1),
                expected,
            );
        }
    }
}

#[test]
fn chunks_outlive_every_borrow_and_early_drop_does_not_change_the_document() {
    fn require_fused(_: &impl FusedIterator) {}

    let retained = {
        let doc = Document::parse(StringEventReader::from_str("<r>é😀 &amp; text</r>")).unwrap();
        let memory = GlobalPool::new();
        let expected = doc.to_bytes().unwrap();
        let mut early = doc.to_chunks(&memory);
        require_fused(&early);
        early.next().unwrap().unwrap();
        drop(early);
        assert_eq!(doc.to_bytes().unwrap(), expected);
        let mut chunks = {
            let options = options(2).with_write_declaration(false);
            doc.to_chunks_with_options(options, &memory)
        };
        let retained = chunks.by_ref().collect::<exemel::Result<Vec<_>>>().unwrap();
        assert!(chunks.next().is_none());
        assert!(chunks.next().is_none());
        assert!(chunks.failure().is_none());
        retained
    };
    assert_eq!(
        collect(retained.into_iter().map(Ok), 2),
        "<r>é😀 &amp; text</r>".as_bytes()
    );
}

#[test]
fn invalid_dom_content_returns_one_inspectable_failure() {
    let memory = GlobalPool::new();
    for case in 0..6 {
        let mut doc = Document::new().unwrap();
        let root = doc.create_element("r").unwrap().into_handle().as_node();
        doc.edit(doc.root_handle())
            .unwrap()
            .append_child(root)
            .unwrap();
        let bad = match case {
            0 => doc
                .create_text("invalid\u{0}")
                .unwrap()
                .into_handle()
                .as_node(),
            1 => doc
                .create_cdata("invalid\u{1}")
                .unwrap()
                .into_handle()
                .as_node(),
            2 => doc
                .create_comment("invalid--comment")
                .unwrap()
                .into_handle()
                .as_node(),
            3 => doc
                .create_pi("xml", "data")
                .unwrap()
                .into_handle()
                .as_node(),
            4 => doc
                .create_element("invalid name")
                .unwrap()
                .into_handle()
                .as_node(),
            _ => {
                let child = doc.create_element("child").unwrap().into_handle().as_node();
                doc.edit(child)
                    .unwrap()
                    .into_element()
                    .unwrap()
                    .set_attribute("a", "invalid\u{0}")
                    .unwrap();
                child
            }
        };
        doc.edit(root).unwrap().append_child(bad).unwrap();
        let expected = doc.to_bytes().unwrap_err();
        let mut chunks = doc.to_chunks_with_options(options(1), &memory);
        assert!(chunks.failure().is_none());
        let error = loop {
            match chunks.next().expect("invalid node must be reached") {
                Ok(_) => {}
                Err(error) => break error,
            }
        };
        assert_eq!(error, expected);
        assert_eq!(chunks.failure(), Some(&error));
        assert!(format!("{chunks:?}").contains("failure: Some"));
        assert!(chunks.next().is_none());
        assert!(chunks.next().is_none());
        assert_eq!(chunks.failure(), Some(&error));
        if case < 4 {
            let mut chunks = doc.resolve(bad).unwrap().to_chunks(&memory);
            assert_eq!(chunks.next().unwrap().unwrap_err(), error);
            assert_eq!(chunks.failure(), Some(&error));
            assert!(chunks.next().is_none());
        }
    }
}

#[test]
fn large_events_are_encoded_directly_into_caller_memory() {
    for repetitions in [65_536, 262_144] {
        let xml = format!("<r>{}</r>", "é😀 &amp; &lt; ".repeat(repetitions));
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        for encoding in [
            OutputEncoding::Utf8,
            OutputEncoding::Utf16Le,
            OutputEncoding::Utf16Be,
        ] {
            for limit in [65_536, 131_072] {
                let options = options(limit)
                    .with_encoding(encoding)
                    .with_write_declaration(false);
                let expected = doc.to_bytes_with_options(&options).unwrap();
                let memory = OutputMemory::new();
                let mut chunks = doc.to_chunks_with_options(options, &memory);
                let mut offset = 0;
                let mut maximum = 0;
                for chunk in &mut chunks {
                    let mut chunk = chunk.unwrap();
                    maximum = maximum.max(chunk.len());
                    chunk.consume_all_slices(|slice| {
                        assert_eq!(slice, &expected[offset..offset + slice.len()]);
                        offset += slice.len();
                    });
                }
                assert_eq!(offset, expected.len());
                assert_eq!(maximum, limit);
                assert!(memory.largest_request.load(Ordering::Relaxed) > 0);
            }
        }
    }
}

#[test]
fn many_small_events_do_not_buffer_the_document() {
    let xml = format!("<r>{}</r>", "<item>small</item>".repeat(20_000));
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let memory = OutputMemory::new();
    let mut chunks = doc.to_chunks(&memory);
    let mut count = 0;
    for chunk in &mut chunks {
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= 65_536);
        count += chunk.len();
    }
    assert_eq!(count, xml.len());
    assert_eq!(memory.largest_request.load(Ordering::Relaxed), 65_536);
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_output_uses_the_same_root_and_leaf_contracts() {
    let doc = ReadOnlyDocument::parse_with_options(StringEventReader::from_str("<?xml version='1.0'?><!DOCTYPE r SYSTEM 'urn:test'><r xmlns:p='urn:p' p:a='v'>é😀<![CDATA[text]]><!--ok--><?pi data?><p:child/></r>"),
        &DocumentLoadOptions::new(), Some(&mut |request| {
            unavailable_subset(request);
            Ok(())
        }))
    .unwrap();
    let memory = GlobalPool::new();
    assert_eq!(
        collect(doc.to_chunks(&memory), 65_536),
        doc.to_bytes().unwrap()
    );
    let root = doc.document_element().unwrap();
    for node in doc
        .root()
        .as_node()
        .children()
        .chain(root.as_node().children())
        .chain(root.attributes().map(AttributeRef::as_node))
        .chain(root.namespaces().map(NamespaceRef::as_node))
    {
        assert_eq!(
            collect(node.to_chunks_with_options(options(1), &memory), 1),
            node.to_xml_string().unwrap().as_bytes(),
        );
    }
}
