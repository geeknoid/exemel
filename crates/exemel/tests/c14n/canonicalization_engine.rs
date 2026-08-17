#![expect(clippy::unwrap_used, reason = "test code")]
//! The `CanonicalizationEngine` facade and its builder: configuration capture, and the document,
//! subtree, subset, event, and writer entry points.

use crate::c14n_collected::CollectCanonicalization as _;
use core::cell::Cell;
use core::num::NonZeroUsize;

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::{collect, complete};
use core::fmt;
use core::hash::Hash;
use core::iter;
use core::ptr;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::c14n::CanonicalizationEngineBuilder;
use exemel::c14n::CanonicalizerError;
use exemel::c14n::EventCanonicalizer;
use exemel::c14n::{
    CanonicalizationChunks, CanonicalizationEngine, CanonicalizationMode, CanonicalizerErrorKind,
    DocCanonicalizer,
};
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::stream::adapters::{EventReader, StringEventReader};

#[test]
fn builder_accepts_borrowed_owned_and_iterator_prefixes() {
    fn value_traits<T: Clone + fmt::Debug + Eq + Hash>() {}
    fn output_traits<T: Clone + fmt::Debug + Eq>() {}
    fn debug_trait<T: fmt::Debug>() {}

    value_traits::<CanonicalizationMode>();
    value_traits::<CanonicalizationEngine>();
    value_traits::<CanonicalizationEngineBuilder>();
    value_traits::<CanonicalizerErrorKind>();
    output_traits::<bytesbuf::BytesView>();
    debug_trait::<DocCanonicalizer<'static>>();
    debug_trait::<EventCanonicalizer<'static>>();
    debug_trait::<CanonicalizationChunks<'static>>();

    let owned = vec!["p".to_string(), "#default".to_string(), "p".to_string()];
    let options = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .comments(true)
        .inclusive_prefixes(&owned)
        .build();
    assert_eq!(
        options,
        CanonicalizationEngine::builder()
            .mode(CanonicalizationMode::Exclusive)
            .comments(true)
            .inclusive_prefixes(owned.clone())
            .build()
    );
    assert_eq!(options.inclusive_prefixes(), owned.as_slice());
    assert_eq!(
        options,
        CanonicalizationEngine::builder()
            .mode(options.mode())
            .comments(options.comments())
            .inclusive_prefixes("p #default p".split_whitespace())
            .build()
    );
    assert_ne!(
        options,
        CanonicalizationEngine::builder()
            .mode(options.mode())
            .comments(options.comments())
            .inclusive_prefixes(["#default", "p"])
            .build()
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .inclusive_prefixes(&owned)
            .inclusive_prefixes(iter::empty::<&str>())
            .build()
            .inclusive_prefixes(),
        [] as [String; 0]
    );
}

#[test]
fn builders_configure_reusable_engines_and_operations_do_not_borrow_them() {
    let prefixes = ["#default", "p", "p"];
    let builder = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .comments(true)
        .inclusive_prefixes(prefixes);
    let engine = builder.clone().build();
    assert_eq!(engine.mode(), CanonicalizationMode::Exclusive);
    assert!(engine.comments());
    assert_eq!(engine.inclusive_prefixes(), prefixes);
    let debug = format!("{engine:?}");
    assert!(debug.starts_with("CanonicalizationEngine { configuration:"));
    assert!(debug.contains("inclusive_default: true"));
    assert!(debug.contains("sorted_prefixes: None"));
    let copied_engine = engine.clone();
    assert_eq!(builder.build(), copied_engine);

    let document = Document::parse(StringEventReader::from_str(
        "<r xmlns='urn:d' xmlns:p='urn:p'><!--keep--><child/></r>",
    ))
    .unwrap();
    let memory = crate::support::memory();
    let operation: DocCanonicalizer<'_> = engine.canonicalize(&document, memory);
    let mut events = engine.canonicalize_events(memory);
    #[cfg(feature = "std")]
    let mut bytes = engine.canonicalize_bytes(memory);
    drop(engine);
    let expected = b"<r xmlns=\"urn:d\" xmlns:p=\"urn:p\"><!--keep--><child></child></r>";
    assert_eq!(collect(operation), expected);
    let mut reader =
        StringEventReader::from_str("<r xmlns='urn:d' xmlns:p='urn:p'><!--keep--><child/></r>");
    let mut output = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let chunks = events.push(&event).unwrap();
        output.extend(collect(chunks));
    }
    events.finish().unwrap();
    assert_eq!(output, expected);
    #[cfg(feature = "std")]
    {
        let mut output = collect(
            bytes
                .push(b"<r xmlns='urn:d' xmlns:p='urn:p'><!--keep--><child/></r>")
                .unwrap(),
        );
        output.extend(collect(bytes.finish().unwrap()));
        assert_eq!(output, expected);
    }
}

#[test]
fn canonicalizer_captures_configuration_without_borrowing_the_engine() {
    let mut options = CanonicalizationEngine::builder()
        .inclusive_prefixes(["p"])
        .build();
    let document = Document::parse(StringEventReader::from_str("<r><!--visible--></r>")).unwrap();
    let operation = options.canonicalize(&document, crate::support::memory());
    let events = options.canonicalize_events(crate::support::memory());
    let captured = options.clone();
    options = CanonicalizationEngine::builder()
        .comments(true)
        .inclusive_prefixes(["q"])
        .build();
    assert_ne!(options, captured);
    assert_eq!(events.options(), &captured);
    assert_ne!(format!("{operation:?}"), "");
    assert_eq!(complete(operation), b"<r></r>");
    assert_eq!(options.collect_document(&document), "<r><!--visible--></r>");
}

#[test]
fn subset_iterators_are_consumed_without_borrowing_and_preserve_set_semantics() {
    let document = Document::parse(StringEventReader::from_str(
        r#"<r><a n="1">first</a><b>second</b></r>"#,
    ))
    .unwrap();
    let root = document.document_element().unwrap().as_node();
    let mut children = root.child_elements();
    let a = children.next().unwrap();
    let b = children.next().unwrap();
    let attribute = a.attributes().next().unwrap().as_node().handle();
    let first = a.as_node().first_child().unwrap().handle();
    let second = b.as_node().first_child().unwrap().handle();
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        let consumed = Cell::new(0);
        let operation = {
            let engine = CanonicalizationEngine::builder().mode(mode).build();
            let selected = [
                second,
                b.as_node().handle(),
                attribute,
                first,
                a.as_node().handle(),
                second,
                a.as_node().handle(),
                attribute,
            ];
            let operation = engine.canonicalize_subset(
                &document,
                selected.iter().copied().inspect(|_| {
                    consumed.set(consumed.get() + 1);
                }),
                crate::support::memory(),
            );
            assert_eq!(consumed.get(), selected.len());
            operation
        };
        assert_eq!(complete(operation), br#"<a n="1">first</a><b>second</b>"#);
        let engine = CanonicalizationEngine::builder().mode(mode).build();
        assert_eq!(
            complete(engine.canonicalize_subset(
                &document,
                vec![second, b.as_node().handle(), second],
                crate::support::memory(),
            )),
            b"<b>second</b>"
        );
        assert_eq!(
            complete(engine.canonicalize_subset(
                &document,
                iter::empty(),
                crate::support::memory(),
            )),
            b""
        );
    }
}

#[test]
fn subset_iterators_reject_foreign_handles_before_emitting_any_bytes() {
    let document = Document::parse(StringEventReader::from_str("<r>valid</r>")).unwrap();
    let other = Document::parse(StringEventReader::from_str("<foreign/>")).unwrap();
    let root = document.document_element().unwrap().as_node();
    let foreign = other.document_element().unwrap().as_node().handle();
    let expected = Error::from(document.resolve(foreign).unwrap_err());
    let engine = CanonicalizationEngine::builder()
        .output_chunk_size(NonZeroUsize::new(1).unwrap())
        .build();
    let mut operation = engine.canonicalize_subset(
        &document,
        [
            root.handle(),
            root.first_child().unwrap().handle(),
            foreign,
            foreign,
        ],
        crate::support::memory(),
    );
    let error = operation.next().unwrap().unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::Read);
    assert_eq!(
        error.read_error().unwrap().to_string(),
        expected.to_string()
    );
    assert!(operation.next().is_none());
}

#[test]
fn facade_preserves_rootless_navigator_documents_and_markup_framing() {
    let mut document = Document::new().unwrap();
    let options = CanonicalizationEngine::builder().comments(true).build();
    assert_eq!(options.collect_document(&document), "");
    assert_eq!(
        complete(options.canonicalize(&document, crate::support::memory())),
        b""
    );
    let comment = document.create_comment("only").unwrap().into_handle();
    document
        .edit(document.root_handle())
        .unwrap()
        .append_child(comment)
        .unwrap();
    assert_eq!(options.collect_document(&document), "\n<!--only-->");
    assert_eq!(
        complete(options.canonicalize(&document, crate::support::memory())),
        b"\n<!--only-->"
    );
    assert_eq!(
        options.collect_subtree(document.root().as_node()),
        "\n<!--only-->"
    );
    #[cfg(feature = "std")]
    {
        let mut bytes = Vec::new();
        options.write_document(&document, &mut bytes).unwrap();
        assert_eq!(bytes, b"\n<!--only-->");
    }
}

#[test]
fn facade_document_and_events_match_exact_canonical_bytes_in_every_mode() {
    let input = r#"<?before?><r xmlns="urn:r" xmlns:p="urn:p" xmlns:xml="http://www.w3.org/XML/1998/namespace" z="2" a="1" xml:space="preserve" xml:lang="en" xml:id="root-id" xml:base="http://example.test/a/../root/"><p:e xmlns="" p:x="&amp;"><![CDATA[<>&]]></p:e></r><!--after-->"#;
    let document = Document::parse(StringEventReader::from_str(input)).unwrap();
    let root_only = Document::parse(StringEventReader::from_str(
        input
            .strip_prefix("<?before?>")
            .unwrap()
            .strip_suffix("<!--after-->")
            .unwrap(),
    ))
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
            let expected_root = match mode {
                CanonicalizationMode::Exclusive => {
                    r#"<r xmlns="urn:r" a="1" z="2" xml:base="http://example.test/a/../root/" xml:id="root-id" xml:lang="en" xml:space="preserve"><p:e xmlns:p="urn:p" p:x="&amp;">&lt;&gt;&amp;</p:e></r>"#
                }
                _ => {
                    r#"<r xmlns="urn:r" xmlns:p="urn:p" a="1" z="2" xml:base="http://example.test/a/../root/" xml:id="root-id" xml:lang="en" xml:space="preserve"><p:e xmlns="" p:x="&amp;">&lt;&gt;&amp;</p:e></r>"#
                }
            };
            let expected = format!(
                "<?before?>\n{expected_root}{}",
                if comments { "\n<!--after-->" } else { "" }
            );
            assert_eq!(options.collect_document(&document), expected);
            assert_eq!(
                complete(options.canonicalize(&document, crate::support::memory())),
                expected.as_bytes()
            );
            assert_eq!(
                complete(
                    options.canonicalize_subtree(
                        document
                            .document_element()
                            .expect("document element")
                            .as_node(),
                        crate::support::memory()
                    )
                ),
                expected_root.as_bytes()
            );
            assert_eq!(
                options
                    .collect_reader(&mut StringEventReader::from_str(input))
                    .unwrap(),
                expected
            );
            assert_eq!(
                options.collect_subtree(
                    document
                        .document_element()
                        .expect("document element")
                        .as_node()
                ),
                expected_root
            );
            let canonical_root = options.collect_subtree(
                root_only
                    .document_element()
                    .expect("document element")
                    .as_node(),
            );
            assert_eq!(canonical_root, expected_root);
            assert_eq!(options.collect_document(&root_only), canonical_root);
            #[cfg(feature = "std")]
            {
                let mut bytes = Vec::new();
                options.write_document(&document, &mut bytes).unwrap();
                assert_eq!(bytes, expected.as_bytes());
                bytes.clear();
                options
                    .write_subtree(
                        document
                            .document_element()
                            .expect("document element")
                            .as_node(),
                        &mut bytes,
                    )
                    .unwrap();
                assert_eq!(bytes, expected_root.as_bytes());
            }
        }
    }
}

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one contextual adapter scenario verifies omitted ancestor metadata"
)]
fn facade_contextual_adapters_preserve_omitted_ancestor_namespace_and_xml_attributes() {
    use std::collections::BTreeSet;

    let mut document = Document::parse(StringEventReader::from_str(r#"<r xmlns:p="urn:p" xml:lang="en" xml:id="not-inherited" xml:base="http://example.test/root/"><skip xml:base="inner/"><p:e a="1"/></skip></r>"#)).unwrap();
    document.materialize_namespace_nodes().unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let skipped = document
        .child_elements(root)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let element = document
        .child_elements(skipped)
        .map(|element| element.as_node().handle())
        .next()
        .unwrap();
    let attribute = document.cursor_attributes(element).next().unwrap();
    let namespace = document
        .cursor_namespaces_in_scope(element)
        .into_iter()
        .find(|&node| document.namespace_node_name(node) == Some("p"))
        .unwrap();
    let selected = BTreeSet::from([element, attribute, namespace]);

    for (mode, expected) in [
        (
            CanonicalizationMode::InclusiveXml10,
            r#"<p:e xmlns:p="urn:p" a="1" xml:base="inner/" xml:id="not-inherited" xml:lang="en"></p:e>"#,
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
            options.collect_subtree(
                NavigatorExt::node(&document, element).expect("retained source node")
            ),
            expected
        );
        assert_eq!(options.collect_subset(&document, &selected), expected);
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
        #[cfg(feature = "std")]
        {
            let mut bytes = Vec::new();
            options
                .write_subtree(
                    NavigatorExt::node(&document, element).expect("retained source node"),
                    &mut bytes,
                )
                .unwrap();
            assert_eq!(bytes, expected.as_bytes());
            bytes.clear();
            options
                .write_subset(&document, &selected, &mut bytes)
                .unwrap();
            assert_eq!(bytes, expected.as_bytes());
        }
    }
    let exclusive = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .build();
    assert_eq!(
        exclusive.collect_subset(&document, &BTreeSet::from([element])),
        "<p:e></p:e>"
    );
    assert_eq!(
        exclusive.collect_subset(&document, &BTreeSet::from([element, attribute])),
        r#"<p:e a="1"></p:e>"#
    );
    assert_eq!(
        CanonicalizationEngine::builder()
            .mode(exclusive.mode())
            .inclusive_prefixes(["p"])
            .build()
            .collect_subset(&document, &BTreeSet::from([namespace])),
        r#" xmlns:p="urn:p""#
    );
    for (selected, expected) in [
        (BTreeSet::from([element]), "<p:e></p:e>"),
        (BTreeSet::from([attribute]), ""),
        (BTreeSet::from([namespace]), ""),
    ] {
        assert_eq!(
            complete(exclusive.canonicalize_subset(
                &document,
                selected.iter().copied(),
                crate::support::memory()
            )),
            expected.as_bytes()
        );
    }
    let namespace_only = BTreeSet::from([namespace]);
    assert_eq!(
        complete(
            CanonicalizationEngine::builder()
                .mode(exclusive.mode())
                .inclusive_prefixes(["p"])
                .build()
                .canonicalize_subset(
                    &document,
                    namespace_only.iter().copied(),
                    crate::support::memory()
                )
        ),
        br#" xmlns:p="urn:p""#
    );
}

#[test]
fn event_convenience_accepts_an_erased_reader() {
    let mut reader = StringEventReader::from_str("<r/>");
    let reader: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(
        CanonicalizationEngine::builder()
            .build()
            .collect_reader(reader)
            .unwrap(),
        "<r></r>"
    );
    let mut reader = StringEventReader::from_str("<r/>");
    let reader: &mut dyn EventReader<'_> = &mut reader;
    assert_eq!(
        complete(
            CanonicalizationEngine::builder()
                .build()
                .collect_reader_chunks(reader, crate::support::memory())
        ),
        b"<r></r>"
    );
}

#[cfg(feature = "std")]
#[test]
fn writer_conveniences_accept_erased_destinations() {
    use std::collections::BTreeSet;
    use std::io::Write;

    let document = Document::parse(StringEventReader::from_str("<r/>")).unwrap();
    let root = document
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let options = CanonicalizationEngine::builder().build();
    let mut output = Vec::new();
    let writer: &mut dyn Write = &mut output;
    options.write_document(&document, writer).unwrap();
    options
        .write_subtree(
            NavigatorExt::node(&document, root).expect("retained source node"),
            writer,
        )
        .unwrap();
    options
        .write_subset(&document, &BTreeSet::from([root]), writer)
        .unwrap();
    let mut reader = StringEventReader::from_str("<r/>");
    let reader: &mut dyn EventReader<'_> = &mut reader;
    options.write_reader(reader, writer).unwrap();
    assert_eq!(output, b"<r></r><r></r><r></r><r></r>");
}

#[test]
fn non_xml_whitespace_outside_root_is_rejected() {
    let mut reader = StringEventReader::from_str("<r/>");
    let start = reader.next_event().unwrap().unwrap();
    let mut canonicalizer = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(crate::support::memory());
    {
        let mut operation = canonicalizer.push(&start).unwrap();
        assert_eq!(operation.next().transpose().unwrap(), None);
    };
    let invalid = XmlEvent::text("\u{a0}");
    let mut operation = canonicalizer.push(&invalid).unwrap();
    let error = operation.next().transpose().unwrap_err();
    assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
    assert!(operation.next().is_none());
    assert!(operation.next().is_none());
    drop(operation);
    canonicalizer.push(&XmlEvent::text(" \t\r\n")).unwrap_err();
    assert!(canonicalizer.finish().is_err());
}

#[test]
fn dropping_a_never_polled_guard_is_terminal() {
    let mut reader = StringEventReader::from_str("<r/>");
    let start = reader.next_event().unwrap().unwrap();
    let mut canonicalizer = CanonicalizationEngine::builder()
        .build()
        .canonicalize_events(crate::support::memory());
    drop(canonicalizer.push(&start).unwrap());
    canonicalizer.push(&start).unwrap_err();
    assert!(canonicalizer.finish().is_err());
}

#[test]
fn canonicalization_errors_preserve_their_typed_cause() {
    use core::error::Error as _;
    let engine = CanonicalizationEngine::builder().build();
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut session = engine.canonicalize_events(&memory);
    let original = session
        .push(&XmlEvent::new(EventKind::EndDocument))
        .unwrap()
        .next()
        .unwrap()
        .unwrap_err();
    let wrapped = Error::from(original);
    assert_eq!(wrapped.category(), ErrorCategory::InvalidInput);
    assert!(
        wrapped
            .source()
            .unwrap()
            .downcast_ref::<CanonicalizerError>()
            .is_some()
    );
    assert!(ptr::eq(
        wrapped.source().unwrap(),
        wrapped.clone().source().unwrap()
    ));
    let position = Position::new(23, 3, 4);
    let reader_error = Error::invalid_encoding(position);
    let wrapped = Error::from(CanonicalizerError::from(reader_error));
    assert!(wrapped.is_invalid_encoding());
    assert_eq!(wrapped.position(), position);
    assert!(
        wrapped
            .source()
            .unwrap()
            .downcast_ref::<CanonicalizerError>()
            .unwrap()
            .read_error()
            .unwrap()
            .is_invalid_encoding()
    );
}

#[cfg(feature = "std")]
#[test]
fn captured_backtrace_is_available_but_excluded_from_canonicalizer_error_display() {
    use std::backtrace::BacktraceStatus;
    use std::env;
    use std::process::Command;

    const CHILD_MARKER: &str = "EXEMEL_C14N_CAPTURED_BACKTRACE_CHILD";
    const PASSED: &str = "captured canonicalizer backtrace display assertions passed";
    if env::var_os(CHILD_MARKER).is_some() {
        let memory = bytesbuf::mem::GlobalPool::new();
        let engine = CanonicalizationEngine::builder().build();
        let mut session = engine.canonicalize_events(&memory);
        let error = session
            .push(&XmlEvent::new(EventKind::EndDocument))
            .unwrap()
            .next()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), CanonicalizerErrorKind::InvalidEvent);
        assert_eq!(error.backtrace().status(), BacktraceStatus::Captured);
        assert_eq!(
            format!("{error}"),
            "invalid XML event stream: unexpected XML event"
        );
        println!("{PASSED}");
        return;
    }

    let output = Command::new(env::current_exe().unwrap())
        .args([
            "--exact",
            "canonicalization_engine::captured_backtrace_is_available_but_excluded_from_canonicalizer_error_display",
            "--nocapture",
        ])
        .env(CHILD_MARKER, "1")
        .env("RUST_BACKTRACE", "1")
        .env("RUST_LIB_BACKTRACE", "1")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child test failed:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains(PASSED));
}

#[cfg(all(feature = "c14n", feature = "std"))]
#[test]
fn canonicalization_preserves_custom_namespaces_and_markup() {
    use crate::tiny_document::TinyDocument;

    use exemel::dom::Navigator;

    let xml = "<p:r xmlns:p='urn:p' a='1'><!--keep--><?pi data?><p:c>value</p:c></p:r>";
    let tiny = TinyDocument::parse(xml);
    let engine = CanonicalizationEngine::builder().comments(true).build();
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut bytes = Vec::new();
    for chunk in engine.canonicalize(&tiny as &dyn Navigator, &memory) {
        chunk
            .unwrap()
            .consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    assert_eq!(
        String::from_utf8(bytes).unwrap(),
        "<p:r xmlns:p=\"urn:p\" a=\"1\"><!--keep--><?pi data?><p:c>value</p:c></p:r>"
    );
}

#[cfg(feature = "std")]
#[test]
fn prefix_lookup_reuse_keeps_namespace_bindings_local_to_each_interner() {
    let engine = CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::Exclusive)
        .inclusive_prefixes(["#default", "p"])
        .build();
    let memory = &bytesbuf::mem::GlobalPool::new();
    for (input, expected) in [
        (
            "<a:r xmlns:a='urn:a' xmlns='urn:first' xmlns:p='urn:p1' xmlns:q='urn:q'/>",
            "<a:r xmlns=\"urn:first\" xmlns:a=\"urn:a\" xmlns:p=\"urn:p1\"></a:r>",
        ),
        (
            "<a:r xmlns:q='urn:q' xmlns:p='urn:p2' xmlns='urn:second' xmlns:a='urn:a'/>",
            "<a:r xmlns=\"urn:second\" xmlns:a=\"urn:a\" xmlns:p=\"urn:p2\"></a:r>",
        ),
    ] {
        let doc = Document::parse(StringEventReader::from_str(input)).unwrap();
        let operation_engine = engine.clone();
        let mut operation = operation_engine.canonicalize(&doc, memory);
        drop(operation_engine);
        let mut actual = Vec::new();
        for chunk in &mut operation {
            chunk
                .unwrap()
                .consume_all_slices(|bytes| actual.extend_from_slice(bytes));
        }
        assert_eq!(actual, expected.as_bytes());
        let mut reader = StringEventReader::from_str(input);
        let actual = engine
            .canonicalize_reader(&mut reader, memory)
            .unwrap()
            .to_vec();
        assert_eq!(actual, expected.as_bytes());
    }
}

#[test]
fn engine_builder_new_matches_default_and_canonicalizes() {
    let builder = CanonicalizationEngineBuilder::new();
    assert_eq!(builder, CanonicalizationEngineBuilder::default());
    assert_eq!(builder, CanonicalizationEngine::builder());
    let engine = builder.build();
    let doc = Document::parse_str("<r/>").expect("valid XML");
    assert_eq!(
        collect(engine.canonicalize(&doc, crate::support::memory())),
        b"<r></r>"
    );
}
