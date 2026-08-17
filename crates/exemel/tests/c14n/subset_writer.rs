//! Canonical byte-sink output of document subsets (`write_subset`).
#![expect(clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use std::collections::BTreeSet;

use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
#[cfg(feature = "xpath")]
use exemel::dom::NavigatorExt;
#[cfg(feature = "xpath")]
use exemel::dom::NodeHandle;
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xpath")]
use exemel::xpath::XPath;
use std::io::{self, Write};
use std::num::NonZeroUsize;

#[cfg(feature = "xpath")]
fn selected(doc: &Document, expression: &str) -> BTreeSet<NodeHandle> {
    XPath::compile(expression)
        .unwrap()
        .select_nodes(
            NavigatorExt::node(doc, doc.root_handle().as_node()).expect("retained source node"),
        )
        .unwrap()
        .into_iter()
        .collect()
}

#[derive(Default)]
struct RecordingSink {
    bytes: Vec<u8>,
    calls: usize,
    fail_on_call: Option<usize>,
    max_write_len: usize,
}

impl Write for RecordingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.calls += 1;
        self.max_write_len = self.max_write_len.max(buf.len());
        if self.fail_on_call == Some(self.calls) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "sink stopped"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(feature = "xpath")]
#[test]
fn streams_large_multibyte_text_in_bounded_writes() {
    let text = "é&lt;&amp;".repeat(10_000);
    let doc = Document::parse(StringEventReader::from_str(&(format!("<r>{text}</r>")))).unwrap();
    let set = selected(&doc, "//.");
    let options = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(8192).unwrap())
        .build();
    let expected = options.collect_subset(&doc, &set);
    let mut sink = RecordingSink::default();
    options.write_subset(&doc, &set, &mut sink).unwrap();
    assert_eq!(sink.bytes, expected.as_bytes());
    assert!(sink.calls > 3);
    assert!(sink.max_write_len < expected.len() / 2);
}

#[cfg(feature = "xpath")]
#[test]
fn matches_modes_comments_and_document_newlines() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<!--before--><?pre go?><r xmlns:p="urn:p" xml:lang="en"><p:child a="1">A&amp;B</p:child><!--inside--></r><?post done?><!--after-->"#))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let set = selected(&doc, "(//. | //@* | //namespace::*)");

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
            let expected = options.collect_subset(&doc, &set);
            let mut sink = RecordingSink::default();
            options.write_subset(&doc, &set, &mut sink).unwrap();
            assert_eq!(
                sink.bytes,
                expected.as_bytes(),
                "{mode:?}, comments={comments}"
            );
            assert!(sink.calls > 3, "output should be emitted incrementally");
            assert!(
                expected.contains("A&amp;B</p:child>"),
                "selected text and end tag must be emitted"
            );
            assert!(
                expected.starts_with("<?pre go?>\n") || expected.starts_with("<!--before-->\n")
            );
            assert!(expected.ends_with("\n<!--after-->") || expected.ends_with("\n<?post done?>"));
            assert_eq!(expected.contains("<!--inside-->"), comments);
        }
    }
}

#[test]
fn handles_orphan_namespaces_and_empty_output() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><skip><e/></skip></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let skip = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let e = doc
        .child_elements(skip)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let ns = doc
        .cursor_namespaces_in_scope(e)
        .into_iter()
        .find(|&n| doc.namespace_node_name(n) == Some("p"))
        .unwrap();
    let set = BTreeSet::from([ns]);
    let options = CanonicalizationEngine::builder().build();
    let mut sink = RecordingSink::default();
    options.write_subset(&doc, &set, &mut sink).unwrap();
    assert_eq!(sink.bytes, options.collect_subset(&doc, &set).as_bytes());
    assert_eq!(sink.bytes, br#" xmlns:p="urn:p""#);

    let options = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build();
    let mut sink = RecordingSink::default();
    options.write_subset(&doc, &set, &mut sink).unwrap();
    assert_eq!(sink.bytes, options.collect_subset(&doc, &set).as_bytes());
    assert_eq!(sink.bytes, [] as [u8; 0]);
    assert_eq!(sink.calls, 0);

    let mut sink = RecordingSink::default();
    options
        .write_subset(&doc, &BTreeSet::new(), &mut sink)
        .unwrap();
    assert_eq!(sink.calls, 0);
}

#[test]
fn preserves_skipped_ancestors_and_selected_namespace_nodes() {
    let mut doc = Document::parse(StringEventReader::from_str(
        r#"<r xmlns:p="urn:p"><skip><p:keep id="a">yes</p:keep><drop>no</drop></skip></r>"#,
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let skip = doc
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let keep = doc
        .child_elements(skip)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attribute = doc.cursor_attributes(keep).next().unwrap();
    let text = doc.cursor_children(keep).next().unwrap();
    let namespace = doc
        .cursor_namespaces_in_scope(keep)
        .into_iter()
        .find(|&n| doc.namespace_node_name(n) == Some("p"))
        .unwrap();
    let set = BTreeSet::from([keep, attribute, text, namespace]);
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let options = CanonicalizationEngine::builder()
            .mode(mode)
            .output_chunk_size(NonZeroUsize::new(16).unwrap())
            .build();
        let expected = options.collect_subset(&doc, &set);
        let mut sink = RecordingSink::default();
        options.write_subset(&doc, &set, &mut sink).unwrap();
        assert_eq!(sink.bytes, expected.as_bytes(), "{mode:?}");
        assert!(!expected.contains("drop"));
        assert!(!expected.contains("<skip"));
        assert!(sink.calls > 1);
    }
}

#[cfg(feature = "xpath")]
#[test]
fn stops_on_sink_failure_without_writing_the_remainder() {
    let mut doc = Document::parse(StringEventReader::from_str(
        "<r><a>first</a><b>second</b></r>",
    ))
    .unwrap();
    doc.materialize_namespace_nodes().unwrap();
    let set = selected(&doc, "(//. | //@* | //namespace::*)");
    let options = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(3).unwrap())
        .build();
    let expected = options.collect_subset(&doc, &set);
    let mut sink = RecordingSink {
        fail_on_call: Some(3),
        ..RecordingSink::default()
    };
    let err = options.write_subset(&doc, &set, &mut sink).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
    assert_eq!(err.to_string(), "sink stopped");
    assert_eq!(sink.calls, 3);
    assert!(expected.as_bytes().starts_with(&sink.bytes));
    assert!(sink.bytes.len() < expected.len());
    assert!(!sink.bytes.windows(b"second".len()).any(|w| w == b"second"));
}

#[cfg(feature = "xpath")]
#[test]
fn propagates_sink_failure_on_document_level_markup() {
    let doc = Document::parse(StringEventReader::from_str(
        "<?before data?><r/><?after data?>",
    ))
    .unwrap();
    let set = selected(&doc, "//.");
    let options = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(3).unwrap())
        .build();
    for fail_on_call in [1, 3] {
        let mut sink = RecordingSink {
            fail_on_call: Some(fail_on_call),
            ..RecordingSink::default()
        };
        let error = options.write_subset(&doc, &set, &mut sink).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(sink.calls, fail_on_call);
    }
}

#[test]
fn propagates_failure_for_selected_document_whitespace() {
    let mut doc = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let whitespace = doc.create_text(" ".repeat(10_000)).unwrap().into_handle();
    doc.edit(doc.root_handle())
        .unwrap()
        .append_child(whitespace)
        .unwrap();
    let set = BTreeSet::from([whitespace.as_node()]);
    let mut sink = RecordingSink {
        fail_on_call: Some(1),
        ..RecordingSink::default()
    };
    let error = CanonicalizationEngine::builder()
        .build()
        .write_subset(&doc, &set, &mut sink)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
}

use crate::c14n_collected::CollectCanonicalization as _;
