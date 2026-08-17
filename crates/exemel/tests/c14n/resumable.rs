#![expect(clippy::panic, reason = "test code")]
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode, CanonicalizerErrorKind};
use exemel::dom::{Document, Navigator};
use exemel::model::XmlEvent;
use exemel::{
    stream::ReaderOptions,
    stream::adapters::{EventReader, StringEventReader},
};
use std::collections::BTreeSet;

use crate::support::{complete, drain_operation};
use core::iter;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeRef;
use exemel::dom::ReadOnlyDocument;
use exemel::model::EventKind;

#[test]
fn adjacent_escapes_then_multibyte_and_sparse_tails_preserve_chunked_output() {
    use std::num::NonZeroUsize;

    let unicode = "\u{754c}".repeat(9);
    let tail = "x".repeat(64);
    let input =
        format!("<r a='&amp;&lt;{unicode}&quot;&#x9;'>&amp;&lt;{unicode}{tail}&gt;&#xD;</r>");
    let expected =
        format!("<r a=\"&amp;&lt;{unicode}&quot;&#x9;\">&amp;&lt;{unicode}{tail}&gt;&#xD;</r>");
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        for limit in [1, 7, 64] {
            let engine = CanonicalizationEngine::builder()
                .mode(mode)
                .output_chunk_size(NonZeroUsize::new(limit).unwrap())
                .build();
            let mut output = Vec::new();
            for chunk in engine.canonicalize(&document, crate::support::memory()) {
                chunk
                    .unwrap()
                    .consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            assert_eq!(output, expected.as_bytes(), "{mode:?}, limit={limit}");
        }
    }
}

#[test]
fn wide_then_narrow_tags_preserve_borrowed_and_owned_values_across_chunks() {
    use std::fmt::Write as _;
    use std::num::NonZeroUsize;

    let mut input = String::from(
        "<r xml:base='http://example.test/root/'><skip xml:base='inner/'><p:n xmlns:p='urn:first'",
    );
    let mut attributes = String::new();
    for i in (0..64).rev() {
        write!(input, " a{i:03}='&amp;&quot;&#x9;&#xD;'").unwrap();
    }
    for i in 0..64 {
        write!(attributes, " a{i:03}=\"&amp;&quot;&#x9;&#xD;\"").unwrap();
    }
    input.push_str("></p:n><p:n xmlns:p='urn:second' a='next'/></skip></r>");
    let document = Document::parse(StringEventReader::from_str(&input)).unwrap();
    let mut selected = BTreeSet::new();
    for element in document
        .root()
        .as_node()
        .descendants()
        .filter_map(NodeRef::as_element)
        .filter(|element| element.local_name() == "n")
    {
        selected.insert(element.as_node().handle());
        selected.extend(
            element
                .attributes()
                .map(|attribute| attribute.as_node().handle()),
        );
        selected.extend(
            element
                .namespaces_in_scope()
                .map(|namespace| namespace.as_node().handle()),
        );
    }
    let whole = format!(
        "<r xml:base=\"http://example.test/root/\"><skip xml:base=\"inner/\"><p:n xmlns:p=\"urn:first\"{attributes}></p:n><p:n xmlns:p=\"urn:second\" a=\"next\"></p:n></skip></r>"
    );
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let inherited = match mode {
            CanonicalizationMode::InclusiveXml10 => " xml:base=\"inner/\"",
            CanonicalizationMode::InclusiveXml11 => " xml:base=\"http://example.test/root/inner/\"",
            CanonicalizationMode::Exclusive => "",
            _ => panic!("unexpected canonicalization mode"),
        };
        let subset = format!(
            "<p:n xmlns:p=\"urn:first\"{attributes}{inherited}></p:n><p:n xmlns:p=\"urn:second\" a=\"next\"{inherited}></p:n>"
        );
        for limit in [1, 7, 17] {
            let engine = CanonicalizationEngine::builder()
                .mode(mode)
                .output_chunk_size(NonZeroUsize::new(limit).unwrap())
                .build();
            for sparse in [false, true] {
                let expected = if sparse { &subset } else { &whole };
                let operation = || {
                    if sparse {
                        engine.canonicalize_subset(
                            &document,
                            selected.iter().copied(),
                            crate::support::memory(),
                        )
                    } else {
                        engine.canonicalize(&document, crate::support::memory())
                    }
                };
                let mut cancelled = operation();
                let first = cancelled.next().transpose().unwrap().unwrap();
                let saved = first.to_vec();
                drop(cancelled);
                let retained: Vec<_> = operation().map(Result::unwrap).collect();
                assert_eq!(first.to_vec(), saved);
                let mut actual = Vec::new();
                for mut view in retained {
                    assert!(view.len() <= limit);
                    view.consume_all_slices(|bytes| actual.extend_from_slice(bytes));
                }
                assert_eq!(actual, expected.as_bytes());
            }
        }
    }
}

#[test]
fn fragmented_output_outlives_the_operation_source_and_provider() {
    use bytesbuf::mem::testing::FixedBlockMemory;
    use std::num::NonZero;

    let input = format!("<r a='&quot;&#x9;&amp;'>{}</r>", "é&lt;&amp;".repeat(1200));
    let expected = CanonicalizationEngine::builder()
        .build()
        .collect_document(&Document::parse(StringEventReader::from_str(&input)).unwrap());
    for size in [1, 3, 17] {
        let views = {
            let memory = FixedBlockMemory::new(NonZero::new(u32::try_from(size).unwrap()).unwrap());
            let doc = Document::parse(StringEventReader::from_str(&input)).unwrap();
            let mut operation = CanonicalizationEngine::builder()
                .output_chunk_size(NonZero::new(4096).unwrap())
                .build()
                .canonicalize(&doc, &memory);
            let mut views = Vec::new();
            while let Some(bytes) = operation.next().transpose().unwrap() {
                assert!(bytes.len() <= 65_536);
                assert!(bytes.first_slice().len() <= size);
                views.push(bytes);
            }
            assert!(views.len() > 1);
            assert!(views[0].len() > views[0].first_slice().len());
            views
        };
        let mut actual = Vec::new();
        for mut view in views {
            let clone = view.clone();
            assert_eq!(clone.first_slice().as_ptr(), view.first_slice().as_ptr());
            view.consume_all_slices(|slice| actual.extend_from_slice(slice));
        }
        assert_eq!(actual, expected.as_bytes());
    }
}

#[test]
fn canonical_bytes_are_written_into_the_supplied_memory_without_staging() {
    use bytesbuf::BytesBuf;
    use bytesbuf::mem::{Memory, testing::FixedBlockMemory};
    use std::num::NonZero;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct TrackedMemory {
        inner: FixedBlockMemory,
        ranges: Mutex<Vec<(usize, usize)>>,
    }
    impl Memory for TrackedMemory {
        fn reserve(&self, min_bytes: usize) -> BytesBuf {
            let mut buffer = self.inner.reserve(min_bytes);
            let slice = buffer.first_unfilled_slice();
            let start = slice.as_ptr() as usize;
            self.ranges.lock().unwrap().push((start, slice.len()));
            buffer
        }
    }

    let memory = TrackedMemory {
        inner: FixedBlockMemory::new(NonZero::new(8192).unwrap()),
        ranges: Mutex::new(Vec::new()),
    };
    let doc = Document::parse(StringEventReader::from_str(
        &(format!("<r>{}</r>", "a&amp;".repeat(5000))),
    ))
    .unwrap();
    let mut operation = CanonicalizationEngine::builder()
        .build()
        .canonicalize(&doc, &memory);
    let mut views = Vec::new();
    while let Some(bytes) = operation.next().transpose().unwrap() {
        let address = bytes.first_slice().as_ptr() as usize;
        assert!(memory.ranges.lock().unwrap().iter().any(|&(start, len)| {
            start <= address && address + bytes.first_slice().len() <= start + len
        }));
        views.push(bytes);
    }
    drop(operation);
    let mut actual = Vec::new();
    for mut view in views {
        view.consume_all_slices(|slice| actual.extend_from_slice(slice));
    }
    assert_eq!(
        actual,
        CanonicalizationEngine::builder()
            .build()
            .collect_document(&doc)
            .as_bytes()
    );
}

#[test]
fn huge_serialized_tokens_are_bounded_in_tree_reader_and_event_operations() {
    let escaped = "&amp;&lt;&#xD;é🦀".repeat(4096);
    let attribute = "&amp;&quot;&#x9;&#xA;&#xD;é🦀".repeat(2048);
    let uri = format!("urn:{}", "é🦀x".repeat(8192));
    let name = format!("é{}", "名".repeat(21846));
    let markup = "é🦀x".repeat(8192);
    let input = format!(
        r#"<?{name} {markup}?><{name} xmlns:p="{uri}" p:{name}="{attribute}">{escaped}<!--{markup}--></{name}>"#
    );
    let canonical_attribute = "&amp;&quot;&#x9;&#xA;&#xD;é🦀".repeat(2048);
    let canonical_text = "&amp;&lt;&#xD;é🦀".repeat(4096);
    let document = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(DocumentOptions::from(
            ReaderOptions::default().with_max_name_len(128 * 1024),
        ));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                &input,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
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
                .build();
            let expected = format!(
                "<?{name} {markup}?>\n<{name} xmlns:p=\"{uri}\" p:{name}=\"{canonical_attribute}\">{canonical_text}{}</{name}>",
                if comments {
                    format!("<!--{markup}-->")
                } else {
                    String::new()
                }
            );
            assert_eq!(options.collect_document(&document), expected);
            assert_eq!(
                complete(options.canonicalize(&document, crate::support::memory())),
                expected.as_bytes()
            );
            let mut reader = StringEventReader::from_str_with_options(
                &input,
                &ReaderOptions::default().with_max_name_len(128 * 1024),
            );
            assert_eq!(
                complete(options.collect_reader_chunks(&mut reader, crate::support::memory())),
                expected.as_bytes()
            );
            let mut session = options.canonicalize_events(crate::support::memory());
            let mut reader = StringEventReader::from_str_with_options(
                &input,
                &ReaderOptions::default().with_max_name_len(128 * 1024),
            );
            let mut actual = Vec::new();
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let mut operation = session.push(&event).unwrap();
                let end = drain_operation(&mut operation, &mut actual);
                assert_eq!(end, None);
                assert_eq!(operation.next().transpose().unwrap(), end);
            }
            session.finish().unwrap();
            assert_eq!(actual, expected.as_bytes());
            #[cfg(feature = "std")]
            {
                let mut session = options
                    .canonicalize_bytes_with_options(
                        &ReaderOptions::default().with_max_name_len(128 * 1024),
                        crate::support::memory(),
                    )
                    .expect("compatible reader options");
                let mut actual = Vec::new();
                {
                    let mut operation = session.push(input.as_bytes()).unwrap();
                    assert_eq!(drain_operation(&mut operation, &mut actual), None);
                };
                {
                    let mut operation = session.finish().unwrap();
                    assert_eq!(drain_operation(&mut operation, &mut actual), None);
                };
                assert_eq!(actual, expected.as_bytes());
            }
        }
    }
}

#[test]
fn completed_event_sessions_reject_repeated_finish_and_more_input() {
    let mut session = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(crate::support::memory());
    let mut reader = StringEventReader::from_str("<r/>");
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut operation = session.push(&event).unwrap();
        let expected = None;
        assert_ne!(format!("{operation:?}"), "");
        assert_eq!(drain_operation(&mut operation, &mut output), expected);
        assert_eq!(operation.next().transpose().unwrap(), expected);
    }
    assert_eq!(output, b"<r></r>");
    session.finish().unwrap();
}

#[test]
fn rootless_navigators_are_valid_but_empty_readers_are_not() {
    let document = Document::new().unwrap();
    let options = CanonicalizationEngine::builder().build();
    assert_eq!(
        complete(options.canonicalize(&document, crate::support::memory())),
        b""
    );
    assert_eq!(
        complete(options.canonicalize_subset(&document, iter::empty(), crate::support::memory())),
        b""
    );
    let mut reader = StringEventReader::from_str("");
    let mut operation = options.collect_reader_chunks(&mut reader, crate::support::memory());
    operation.next().unwrap().unwrap_err();
    assert!(operation.next().is_none());
}

#[test]
fn navigator_apis_accept_trait_objects_without_mutating_sources() {
    fn check(source: &dyn Navigator) {
        let options = CanonicalizationEngine::builder().build();
        let root = source.document_element_handle().unwrap();
        let child = source.cursor_first_child(root).unwrap();
        let text = source.cursor_first_child(child).unwrap();
        let selected = BTreeSet::from([child, text]);
        assert_eq!(
            complete(options.canonicalize(source, crate::support::memory())),
            b"<r><child>text</child></r>"
        );
        assert_eq!(
            complete(options.canonicalize_subtree(
                NavigatorExt::node(source, child).expect("retained canonical subtree"),
                crate::support::memory()
            )),
            b"<child>text</child>"
        );
        assert_eq!(
            complete(options.canonicalize_subset(
                source,
                selected.iter().copied(),
                crate::support::memory()
            )),
            b"<child>text</child>"
        );
        assert_eq!(source.cursor_first_child(root), Some(child));
        assert_eq!(source.cursor_first_child(child), Some(text));
    }
    let document =
        Document::parse(StringEventReader::from_str("<r><child>text</child></r>")).unwrap();
    let original = document.to_xml_string().unwrap();
    check(&document);
    assert_eq!(document.to_xml_string().unwrap(), original);
    #[cfg(feature = "readonly-dom")]
    check(
        &ReadOnlyDocument::parse(StringEventReader::from_str("<r><child>text</child></r>"))
            .unwrap(),
    );
}

#[test]
fn exclusive_default_prefix_is_retained_only_when_requested_at_subtree_apex() {
    let document = Document::parse(StringEventReader::from_str(
        r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:e/></r>"#,
    ))
    .unwrap();
    let child = document
        .child_elements(
            document
                .document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        for include_default in [false, true] {
            let options = CanonicalizationEngine::builder()
                .mode(mode)
                .inclusive_prefixes(if include_default {
                    vec!["#default"]
                } else {
                    vec![]
                })
                .build();
            let expected = if mode == CanonicalizationMode::Exclusive && !include_default {
                r#"<p:e xmlns:p="urn:p"></p:e>"#
            } else {
                r#"<p:e xmlns="urn:d" xmlns:p="urn:p"></p:e>"#
            };
            assert_eq!(
                complete(options.canonicalize_subtree(
                    NavigatorExt::node(&document, child).expect("retained canonical subtree"),
                    crate::support::memory()
                )),
                expected.as_bytes()
            );
        }
    }
}

#[test]
fn reader_is_pulled_lazily_and_resumes_only_on_the_next_advance() {
    use core::cell::Cell;

    struct CountingReader<'a> {
        reader: StringEventReader<'a>,
        calls: &'a Cell<usize>,
    }
    impl<'a> EventReader<'a> for CountingReader<'a> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
            self.calls.set(self.calls.get() + 1);
            self.reader.next_event()
        }
    }

    let calls = Cell::new(0);
    let mut reader = CountingReader {
        reader: StringEventReader::from_str("<r><child>later</child></r>"),
        calls: &calls,
    };
    let mut operation = CanonicalizationEngine::builder()
        .build()
        .collect_reader_chunks(&mut reader, crate::support::memory());
    assert_eq!(calls.get(), 0);
    let Some(mut first) = operation.next().transpose().unwrap() else {
        panic!("expected root output");
    };
    assert_eq!(calls.get(), 2);
    assert_eq!(first, b"<r>");
    let mut offset = 0;
    while !first.is_empty() {
        assert_eq!(first.first_slice()[0], b"<r>"[offset]);
        first.advance(1);
        offset += 1;
    }
    assert_eq!(calls.get(), 2);
    assert_eq!(
        operation.next().transpose().unwrap(),
        Some(bytesbuf::BytesView::copied_from_slice(
            b"<child>",
            crate::support::memory()
        ))
    );
    assert_eq!(calls.get(), 3);
    drop(operation);
    assert!(matches!(
        reader.next_event().unwrap().unwrap().kind(),
        EventKind::Text(_)
    ));
}

#[cfg(feature = "readonly-dom")]
#[test]
fn read_only_contextual_sources_preserve_inherited_attributes_and_omitted_ancestors() {
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(r#"<r xml:lang="en" xml:id="omit" xml:base="http://example.test/root/"><skip xml:base="inner/"><p:e xmlns:p="urn:p" a="1"/></skip></r>"#))
    .unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let skipped = document.cursor_first_child(root).unwrap();
    let element = document.cursor_first_child(skipped).unwrap();
    let attribute = document.cursor_first_attribute(element).unwrap();
    let namespace = document
        .cursor_namespaces_in_scope(element)
        .into_iter()
        .find(|&node| document.namespace_node_name(node) == Some("p"))
        .unwrap();
    let selected = BTreeSet::from([element, attribute, namespace]);
    for (mode, expected) in [
        (
            CanonicalizationMode::InclusiveXml10,
            r#"<p:e xmlns:p="urn:p" a="1" xml:base="inner/" xml:id="omit" xml:lang="en"></p:e>"#,
        ),
        (
            CanonicalizationMode::InclusiveXml11,
            r#"<p:e xmlns:p="urn:p" a="1" xml:base="http://example.test/root/inner/" xml:lang="en"></p:e>"#,
        ),
        (
            CanonicalizationMode::Exclusive,
            r#"<p:e xmlns:p="urn:p" a="1"></p:e>"#,
        ),
    ] {
        let options = CanonicalizationEngine::builder().mode(mode).build();
        assert_eq!(
            complete(options.canonicalize_subtree(
                NavigatorExt::node(&document, element).expect("retained canonical subtree"),
                crate::support::memory()
            )),
            expected.as_bytes()
        );
        assert_eq!(
            complete(options.canonicalize_subset(
                &document,
                selected.iter().copied(),
                crate::support::memory()
            )),
            expected.as_bytes()
        );
    }
}

#[test]
fn borrowed_reader_policy_is_preserved_and_original_error_is_reported_once() {
    let mut reader = StringEventReader::from_str_with_options(
        "<r><child/></r>",
        &ReaderOptions::default().with_max_depth(1),
    );
    let mut operation = CanonicalizationEngine::builder()
        .build()
        .collect_reader_chunks(&mut reader, crate::support::memory());
    let error = loop {
        match operation.next().transpose() {
            Ok(Some(_)) => {}
            Err(error) => break error,
            Ok(None) => {
                panic!("restricted reader unexpectedly completed");
            }
        }
    };
    assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
    assert_eq!(error.to_string(), error.read_error().unwrap().to_string());
    assert!(operation.next().is_none());
    assert!(operation.next().is_none());
}

#[cfg(feature = "std")]
mod bytes {
    use super::*;
    use core::slice;

    fn bytewise(input: &[u8], options: &CanonicalizationEngine) -> Vec<u8> {
        let mut session = options
            .canonicalize_bytes_with_options(&ReaderOptions::default(), crate::support::memory())
            .expect("compatible reader options");
        let mut output = Vec::new();
        for byte in input {
            {
                let mut operation = session.push([]).unwrap();
                assert_eq!(drain_operation(&mut operation, &mut output), None);
                assert_eq!(operation.next().transpose().unwrap(), None);
            };
            let mut operation = session.push(slice::from_ref(byte)).unwrap();
            assert_eq!(drain_operation(&mut operation, &mut output), None);
            assert_eq!(operation.next().transpose().unwrap(), None);
        }
        {
            let mut operation = session.finish().unwrap();
            assert_eq!(drain_operation(&mut operation, &mut output), None);
            assert_eq!(operation.next().transpose().unwrap(), None);
        };
        output
    }

    #[test]
    fn byte_at_a_time_utf8_and_bom_utf16_preserve_split_code_points() {
        let input =
            r#"<?p é🦀?><r xmlns="urn:d" a="é&#xD;🦀">é🦀&amp;<![CDATA[<>]]><!--é🦀--></r>"#;
        for mode in [
            CanonicalizationMode::InclusiveXml10,
            CanonicalizationMode::InclusiveXml11,
            CanonicalizationMode::Exclusive,
        ] {
            for comments in [false, true] {
                let options = CanonicalizationEngine::builder()
                    .mode(mode)
                    .comments(comments)
                    .build();
                let expected = format!(
                    "<?p é🦀?>\n<r xmlns=\"urn:d\" a=\"é&#xD;🦀\">é🦀&amp;&lt;&gt;{}</r>",
                    if comments { "<!--é🦀-->" } else { "" }
                );
                assert_eq!(bytewise(input.as_bytes(), &options), expected.as_bytes());
                let mut utf8_bom = vec![0xef, 0xbb, 0xbf];
                utf8_bom.extend_from_slice(input.as_bytes());
                assert_eq!(bytewise(&utf8_bom, &options), expected.as_bytes());
                for little_endian in [false, true] {
                    let mut encoded = if little_endian {
                        vec![0xff, 0xfe]
                    } else {
                        vec![0xfe, 0xff]
                    };
                    for unit in input.encode_utf16() {
                        encoded.extend_from_slice(&if little_endian {
                            unit.to_le_bytes()
                        } else {
                            unit.to_be_bytes()
                        });
                    }
                    assert_eq!(bytewise(&encoded, &options), expected.as_bytes());
                }
            }
        }
    }

    #[test]
    fn incomplete_documents_and_truncated_encodings_fail_at_finish_and_stay_terminal() {
        for input in [
            b"".as_slice(),
            b"<r>",
            b"<r>\xf0\x9f",
            b"\xff\xfe<\0r\0>\0\x00",
            b"\xff\xfe<\0r\0>\0\x00\xd8",
        ] {
            let mut session = CanonicalizationEngine::builder()
                .build()
                .canonicalize_bytes_with_options(
                    &ReaderOptions::default(),
                    crate::support::memory(),
                )
                .expect("compatible reader options");
            {
                let mut operation = session.push(input).unwrap();
                let mut output = Vec::new();
                assert_eq!(drain_operation(&mut operation, &mut output), None);
            };
            {
                let mut operation = session.finish().unwrap();
                let error = loop {
                    match operation.next().transpose() {
                        Ok(Some(_)) => {}
                        Err(error) => break error,
                        Ok(None) => {
                            panic!("incomplete input was accepted");
                        }
                    }
                };
                assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
                assert!(error.read_error().is_some());
                assert!(operation.next().is_none());
                assert!(operation.next().is_none());
            };
        }
    }

    #[test]
    fn dropping_byte_push_and_finish_guards_cancels_the_session() {
        for polled in [false, true] {
            let mut session = CanonicalizationEngine::builder()
                .build()
                .canonicalize_bytes_with_options(
                    &ReaderOptions::default(),
                    crate::support::memory(),
                )
                .expect("compatible reader options");
            {
                let mut operation = session.push(b"<r>text</r>").unwrap();
                if polled {
                    assert!(matches!(
                        operation.next().transpose().unwrap(),
                        Some(bytes) if !bytes.is_empty()
                    ));
                }
            }
            session.push(b"").unwrap_err();
            session.finish().unwrap_err();
        }
        let mut session = CanonicalizationEngine::builder()
            .build()
            .canonicalize_bytes_with_options(&ReaderOptions::default(), crate::support::memory())
            .expect("compatible reader options");
        {
            let mut operation = session.push(b"<r/>").unwrap();
            drain_operation(&mut operation, &mut Vec::new())
        };
        drop(session.finish().unwrap());
    }

    #[test]
    fn dropping_byte_push_after_its_last_output_cancels_the_session() {
        let mut session = CanonicalizationEngine::builder()
            .build()
            .canonicalize_bytes_with_options(&ReaderOptions::default(), crate::support::memory())
            .expect("compatible reader options");
        let mut operation = session.push(b"<r>text</r>").unwrap();
        assert_eq!(
            operation.next().transpose().unwrap(),
            Some(bytesbuf::BytesView::copied_from_slice(
                b"<r>text</r>",
                crate::support::memory()
            ))
        );
        drop(operation);
        session.push(b"").unwrap_err();
        session.finish().unwrap_err();
    }
}

use crate::c14n_collected::CollectCanonicalization as _;

#[cfg(feature = "std")]
#[test]
fn byte_factories_accept_default_and_configured_reader_options() {
    use exemel::stream::ReaderOptions;
    let memory = bytesbuf::mem::GlobalPool::new();
    let options = CanonicalizationEngine::builder().build();
    for mut session in [
        options.canonicalize_bytes(&memory),
        options
            .canonicalize_bytes_with_options(&ReaderOptions::default(), &memory)
            .expect("compatible reader options"),
        options
            .canonicalize_bytes_with_options(
                &ReaderOptions::default().with_max_document_size(4),
                &memory,
            )
            .expect("compatible reader options"),
    ] {
        let mut output = Vec::new();
        {
            let mut operation = session.push(b"<r/>").unwrap();
            for chunk in operation.by_ref() {
                chunk
                    .unwrap()
                    .consume_all_slices(|slice| output.extend_from_slice(slice));
            }
        }
        let mut operation = session.finish().unwrap();
        while let Some(mut chunk) = operation.next().transpose().unwrap() {
            chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        assert_eq!(output, b"<r></r>");
    }

    let mut limited = options
        .canonicalize_bytes_with_options(
            &ReaderOptions::default().with_max_document_size(3),
            &memory,
        )
        .expect("compatible reader options");
    let mut operation = limited.push(b"<r/>").unwrap();
    let error = loop {
        match operation.next().transpose() {
            Err(error) => break error,
            Ok(Some(_)) => {}
            Ok(_) => panic!("document limit was ignored"),
        }
    };
    assert!(error.read_error().is_some());
}
