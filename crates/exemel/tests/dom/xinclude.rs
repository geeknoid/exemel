//! Tests for caller-driven `XInclude` 1.1 processing.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::parse;
use core::fmt::Write as _;
use exemel::Error;
use exemel::Position;
use exemel::dom::ElementHandle;
use exemel::dom::ReadOnlyDocument;
use exemel::dom::{
    ByteParser, Document, DocumentLoadOptions, DocumentOptions, IncludeParseMode, IncludeRequest,
    IncludeSelection, LoadRequest, NodeHandle, NodeRef, ParserItem, XIncludeOptions,
    XIncludeSession,
};
use exemel::dom::{Navigator, NavigatorExt, NodeAccessError};
use exemel::model::{EventKind, EventOrigin, NodeKind, XmlEvent, XmlName};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::{EventReader, StringEventReader};
#[cfg(feature = "xpath")]
use exemel::xpath;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Barrier;
use std::thread;

fn assert_generated_inclusions(seed: &[u8]) {
    let mut input = String::from("<r xmlns:xi='http://www.w3.org/2001/XInclude'>");
    let mut expected = String::from("<r>");
    let mut resources = Vec::new();
    for (index, value) in seed.iter().take(8).enumerate() {
        let href = format!("item{index}.xml");
        let parse_mode = if value % 3 == 1 { "text" } else { "xml" };
        write!(input, "<xi:include href='{href}' parse='{parse_mode}'><xi:fallback><fallback n='{value}'/></xi:fallback></xi:include>").unwrap();
        match value % 3 {
            0 => {
                let xml = format!(
                    "<included n='{value}'><!--note--><value>{index}&amp;x</value></included>"
                );
                expected.push_str(&xml);
                resources.push((href, xml));
            }
            1 => {
                write!(expected, "text{index}&amp;&lt;").unwrap();
                resources.push((href, format!("text{index}&<")));
            }
            _ => {
                write!(expected, "<fallback n='{value}'/>").unwrap();
            }
        }
    }
    input.push_str("</r>");
    expected.push_str("</r>");
    let resources: Vec<_> = resources
        .iter()
        .map(|(href, xml)| (href.as_str(), xml.as_str()))
        .collect();
    let output = expand(
        &input,
        &resources,
        XIncludeOptions::default()
            .with_base_fixup(false)
            .with_lang_fixup(false),
        |_| None,
    )
    .unwrap()
    .to_xml_string()
    .unwrap();
    assert_eq!(
        crate::xml_infoset::infoset(&output),
        crate::xml_infoset::infoset(&expected)
    );
}

#[test]
fn generated_xml_text_and_fallback_inclusions_have_an_independent_result() {
    for seed in [
        include_bytes!("data/xinclude/corpus/mixed.seed").as_slice(),
        include_bytes!("data/xinclude/corpus/escaped.seed").as_slice(),
    ] {
        assert_generated_inclusions(seed);
    }
    bolero::check!()
        .with_type::<Vec<u8>>()
        .for_each(|seed: &Vec<u8>| {
            assert_generated_inclusions(seed);
        });
}

#[test]
fn request_completion_races_session_debug_and_drop() {
    for cancel in [false, true] {
        for _ in 0..64 {
            let mut document = parse(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='child.xml'/></r>",
            );
            let mut session = document.xinclude_session(&XIncludeOptions::default());
            let request = session.next().expect("include request").expect("request");
            let start = Barrier::new(2);
            thread::scope(|scope| {
                let completion = scope.spawn(|| {
                    start.wait();
                    request.provide_xml("<child/>")
                });
                start.wait();
                for _ in 0..if cancel { 1 } else { 8 } {
                    assert!(format!("{session:?}").contains("XIncludeSession"));
                    if !cancel {
                        thread::yield_now();
                    }
                }
                if cancel {
                    drop(session);
                    if let Err(error) = completion.join().expect("request completion") {
                        assert!(error.to_string().contains("cancelled"), "{error}");
                    }
                } else {
                    completion
                        .join()
                        .expect("request completion")
                        .expect("live session");
                    assert!(session.next().is_none());
                    session.finish().expect("completed inclusion");
                }
            });
            if !cancel {
                assert_eq!(
                    document
                        .document_element()
                        .expect("root")
                        .as_node()
                        .child_elements()
                        .next()
                        .expect("included child")
                        .local_name(),
                    "child"
                );
            }
        }
    }
}

#[test]
fn inclusion_debug_tracks_the_request_and_completed_session() {
    let mut document =
        parse("<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='child.xml'/></r>");
    let mut session = document.xinclude_session(&XIncludeOptions::default());
    let initial = format!("{session:?}");
    for field in [
        "XIncludeSession { engine: Some(XIncludeEngine {",
        "failed: false",
        "pending: false",
        "finished: false",
    ] {
        assert!(initial.contains(field), "{initial}");
    }
    let request = session.next().expect("include request").expect("request");
    let pending = format!("{session:?}");
    assert!(pending.contains("pending: true"), "{pending}");
    let request_debug = format!("{request:?}");
    for field in [
        "IncludeRequest {",
        "location: \"child.xml\"",
        "parse_mode: Xml",
    ] {
        assert!(request_debug.contains(field), "{request_debug}");
    }
    request.provide_xml("<child/>").expect("included XML");
    assert!(session.next().is_none());
    let completed = format!("{session:?}");
    assert!(completed.contains("finished: true"), "{completed}");
    assert!(completed.contains("pending: false"), "{completed}");
    session.finish().expect("completed inclusion");
    assert_eq!(
        document
            .document_element()
            .expect("root")
            .as_node()
            .child_elements()
            .next()
            .expect("included child")
            .local_name(),
        "child"
    );
}

#[test]
fn inclusion_identifiers_reject_controls_before_yielding_and_keep_fallbacks() {
    for attributes in [
        "href='bad&#10;child.xml'",
        "href='bad&#13;child.xml'",
        "href='bad&#x202E;lmx.child.xml'",
        "href='bad&#x200B;child.xml'",
        "xml:base='https://example.test/bad&#10;/' href='child.xml'",
        "xml:base='https://example.test/bad&#x2028;/' href='child.xml'",
    ] {
        for fallback in [false, true] {
            let body = if fallback {
                "<xi:fallback><safe/></xi:fallback>"
            } else {
                ""
            };
            let xml = format!(
                "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include {attributes}>{body}</xi:include></r>"
            );
            let result = expand_answering(&xml, None, &[], XIncludeOptions::default(), |_| {
                panic!("an include with control characters must not be requested")
            });
            if fallback {
                assert!(result.unwrap().to_xml_string().unwrap().contains("<safe"));
            } else {
                let error = result.unwrap_err();
                assert!(error.is_xinclude(), "{error:?}");
            }
        }
    }
}

#[test]
fn inclusion_locations_resolve_document_controlled_bases_before_caller_policy() {
    let main =
        "<r xmlns:xi='http://www.w3.org/2001/XInclude' xml:base='https://untrusted.example.test/'>
          <xi:include href='child.xml'/>
        </r>";
    expand_answering(main, None, &[], XIncludeOptions::default(), |request| {
        assert_eq!(request.href(), "child.xml");
        assert_eq!(
            request.location(),
            "https://untrusted.example.test/child.xml"
        );
        request.provide_xml("<child/>")
    })
    .unwrap();
}

#[test]
fn included_xml_uses_the_selected_reader_policy_for_strings_and_chunks() {
    let source = "<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='child'/></r>";
    let resource = "<!DOCTYPE child [<!ENTITY x 'allowed'>]><child>&x;</child>";
    for chunks in [false, true] {
        for hardened in [false, true] {
            let mut document = parse(source);
            let policy = if hardened {
                ReaderOptions::hardened()
            } else {
                ReaderOptions::default()
            };
            let options = XIncludeOptions::default().with_reader_options(policy);
            let mut session = document.xinclude_session(&options);
            let request = session.next().unwrap().unwrap();
            let result = if chunks {
                let (head, tail) = resource.split_at(resource.find("<child>").unwrap());
                request
                    .push_xml(head)
                    .and_then(|()| session.next().unwrap().unwrap().provide_xml(tail))
            } else {
                request.provide_xml(resource)
            };
            assert_eq!(result.is_err(), hardened, "chunk path {chunks}");
            if !hardened {
                assert!(session.next().is_none());
                session.finish().unwrap();
            }
        }
    }
}

/// Build a resolver over a fixed href -> resource map.
fn map_resolver(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

pub(super) fn answer_requests(
    session: XIncludeSession<'_>,
    resolve: impl FnMut(&str) -> Option<String>,
) -> exemel::Result<()> {
    answer_with_selection(session, resolve, |_| None)
}

fn answer_with_selection(
    mut session: XIncludeSession<'_>,
    mut resolve: impl FnMut(&str) -> Option<String>,
    mut select: impl FnMut(IncludeSelection<'_>) -> Option<Vec<NodeHandle>>,
) -> exemel::Result<()> {
    for request in session.by_ref() {
        answer(request?, &mut resolve, &mut select)?;
    }
    session.finish()
}

fn answer(
    request: IncludeRequest<'_>,
    resolve: &mut dyn FnMut(&str) -> Option<String>,
    select: &mut dyn FnMut(IncludeSelection<'_>) -> Option<Vec<NodeHandle>>,
) -> exemel::Result<()> {
    if let Some(selection) = request.selection() {
        return match select(selection) {
            Some(nodes) => request.provide_selection(nodes),
            None => request.unavailable(),
        };
    }
    match resolve(request.href()) {
        Some(content) => match request.parse_mode() {
            IncludeParseMode::Xml => request.provide_xml(content),
            IncludeParseMode::Text => request.provide_text(content),
        },
        None => request.unavailable(),
    }
}

fn answer_selection(
    request: IncludeRequest<'_>,
    select: impl FnOnce(NodeRef<'_, dyn Navigator>, &str) -> Option<Vec<NodeHandle>>,
) -> exemel::Result<()> {
    let selection = request.selection().expect("pending selection");
    match select(selection.holder(), selection.expression()) {
        Some(nodes) => request.provide_selection(nodes),
        None => request.unavailable(),
    }
}

/// The requests one engine made, in order, and the document it produced.
type Expansion = (Vec<String>, exemel::Result<Document>);

/// Answers the include requests of a differential fixture.
type Answer<'a> = dyn FnMut(IncludeRequest<'_>) -> exemel::Result<()> + 'a;

/// Load `main` and expand its inclusions, either during the load or afterwards with a session.
/// Included XML is parsed with the main document's reader policy in both cases, and external
/// entities resolve through `entities`.
fn expand_once(
    during_load: bool,
    main: &str,
    base_uri: Option<&str>,
    entities: &HashMap<String, String>,
    options: XIncludeOptions,
    recover: bool,
    answer: &mut Answer<'_>,
) -> Expansion {
    let mut log = Vec::new();
    let reader_options = ReaderOptions::default().with_recover(recover);
    let options = options.with_reader_options(reader_options);
    let mut document_options = DocumentOptions::default().with_reader_options(reader_options);
    if during_load {
        document_options = document_options.with_xinclude(options);
    }
    let mut load = DocumentLoadOptions::new().with_document_options(document_options);
    if let Some(uri) = base_uri {
        load = load.with_base_uri(uri);
    }
    let reader =
        StringEventReader::from_str_with_options(main, load.document_options().reader_options());
    let loaded = Document::parse_with_options(
        reader,
        &load,
        Some(&mut |request| match request {
            LoadRequest::Include(request) => {
                log.push(describe(&request));
                answer(request)
            }
            LoadRequest::Resource(request) => {
                log.push(format!("entity {}", request.system_id()));
                match entities.get(request.system_id()) {
                    Some(text) => request.provide(text),
                    None => request.unavailable(),
                }
                Ok(())
            }
            _ => panic!("unexpected load request"),
        }),
    );
    let expanded = if during_load {
        loaded
    } else {
        loaded.and_then(|mut doc| {
            let mut session = doc.xinclude_session(&options);
            for request in session.by_ref() {
                let request = request?;
                log.push(describe(&request));
                answer(request)?;
            }
            session.finish()?;
            Ok(doc)
        })
    };
    (log, expanded)
}

fn describe(request: &IncludeRequest<'_>) -> String {
    let continuation = if request.is_continuation() { "+" } else { "" };
    match request.selection() {
        Some(selection) => format!("select {} {}", request.location(), selection.expression()),
        None => format!(
            "{continuation}{:?} {}",
            request.parse_mode(),
            request.location()
        ),
    }
}

/// Each node's kind and character data, so that split or empty text nodes are visible.
fn shape(doc: &Document) -> Vec<(NodeKind, Option<String>)> {
    doc.root()
        .as_node()
        .descendants()
        .map(|node| {
            let text = node.kind().is_character_data();
            (node.kind(), text.then(|| node.string_value().into_owned()))
        })
        .collect()
}

/// Expand `main` with the session engine and with the load-time engine, for strict and recovering
/// readers, and require the same requests and the same tree, or the same error, from both engines.
/// `answer` sees every request of all four runs. Returns the strict session result.
fn expand_answering(
    main: &str,
    base_uri: Option<&str>,
    entities: &[(&str, &str)],
    options: XIncludeOptions,
    mut answer: impl FnMut(IncludeRequest<'_>) -> exemel::Result<()>,
) -> exemel::Result<Document> {
    let entities = map_resolver(entities);
    let mut strict = None;
    for recover in [false, true] {
        let mut run = |during_load| {
            expand_once(
                during_load,
                main,
                base_uri,
                &entities,
                options,
                recover,
                &mut answer,
            )
        };
        let (session_log, session) = run(false);
        let (load_log, loaded) = run(true);
        let context = format!("recover={recover} main={main}");
        match (&session, &loaded) {
            (Ok(session), Ok(loaded)) => {
                assert_eq!(session_log, load_log, "requests differ: {context}");
                assert_eq!(
                    session.to_xml_string(),
                    loaded.to_xml_string(),
                    "serializations differ: {context}"
                );
                assert_eq!(shape(session), shape(loaded), "trees differ: {context}");
                assert_eq!(session.base_uri(), loaded.base_uri(), "{context}");
            }
            (Err(session), Err(loaded)) => {
                assert_eq!(session, loaded, "errors differ: {context}");
            }
            (session, loaded) => panic!(
                "only one engine failed: {context}\nsession: {:?}\nload-time: {:?}",
                session.as_ref().map(Document::to_xml_string),
                loaded.as_ref().map(Document::to_xml_string),
            ),
        }
        if !recover {
            strict = Some(session);
        }
    }
    strict.expect("the strict reader ran")
}

/// [`expand_answering`] with requests answered from `resources`, and selections by `select`.
fn expand(
    main: &str,
    resources: &[(&str, &str)],
    options: XIncludeOptions,
    mut select: impl FnMut(IncludeSelection<'_>) -> Option<Vec<NodeHandle>>,
) -> exemel::Result<Document> {
    let map = map_resolver(resources);
    let mut resolve = |href: &str| map.get(href).cloned();
    expand_answering(main, None, resources, options, |request| {
        answer(request, &mut resolve, &mut select)
    })
}

fn document_element_xml(doc: &Document) -> String {
    doc.resolve(
        doc.document_element_handle()
            .map(ElementHandle::as_node)
            .unwrap(),
    )
    .unwrap()
    .to_xml_string()
    .unwrap()
}

fn process(main: &str, resources: &[(&str, &str)]) -> Result<String, String> {
    expand(main, resources, XIncludeOptions::default(), |_| None)
        .map(|doc| document_element_xml(&doc))
        .map_err(|error| error.to_string())
}

const XI: &str = r#"xmlns:xi="http://www.w3.org/2001/XInclude""#;

#[test]
fn caller_driven_request_survives_a_suspended_await() {
    use std::future::{Future, poll_fn};
    use std::task::{Context, Poll, Waker};

    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut operation = Box::pin(async {
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        let mut suspended = false;
        let xml = poll_fn(move |_cx| {
            if suspended {
                Poll::Ready("<included/>")
            } else {
                suspended = true;
                Poll::Pending
            }
        })
        .await;
        request.provide_xml(xml).unwrap();
        session.finish().unwrap();
    });
    let mut context = Context::from_waker(Waker::noop());
    assert!(operation.as_mut().poll(&mut context).is_pending());
    assert!(operation.as_mut().poll(&mut context).is_ready());
    drop(operation);
    assert_eq!(
        doc.resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .to_xml_string()
        .unwrap(),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><included></included></doc>"
    );
}

#[test]
fn caller_driven_abandoned_or_unanswered_requests_fail_once() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    for abandon in [false, true] {
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let mut request = Some(session.next().unwrap().unwrap());
        if abandon {
            drop(request.take());
        }
        let error = session.next().unwrap().unwrap_err();
        assert!(error.to_string().contains("not answered"));
        assert!(session.next().is_none());
        if let Some(request) = request {
            assert!(
                request
                    .provide_xml("<late/>")
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
        }
        assert_eq!(session.finish().unwrap_err(), error);
    }
}

#[test]
fn caller_driven_answers_after_session_drop_are_cancelled() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    drop(session);
    assert!(
        request
            .provide_xml("<late/>")
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
    assert_eq!(
        doc.local_name(
            doc.cursor_children(
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            )
            .next()
            .unwrap()
        ),
        Some("include")
    );
}

#[test]
fn caller_reported_event_capacity_errors_are_fatal_instead_of_using_fallback() {
    struct FailedReader(Option<Error>);
    impl EventReader<'static> for FailedReader {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            self.0.take().map(Err)
        }
    }
    for fatal in [false, true] {
        let main = format!(
            r#"<doc {XI}><xi:include href="a.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
        );
        let mut doc = parse(&main);
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        let error = if fatal {
            Error::capacity_exceeded(Position::new(17, 3, 5))
        } else {
            Error::well_formedness(Position::new(17, 3, 5))
        }
        .with_context("caller event source failed");
        let mut reader = FailedReader(Some(error.clone()));
        let result = request.provide_events(&mut reader);
        assert!(reader.0.is_none());
        if fatal {
            assert_eq!(result.unwrap_err(), error);
            assert_eq!(session.next().unwrap().unwrap_err(), error);
            assert!(session.next().is_none());
            assert_eq!(session.finish().unwrap_err(), error);
        } else {
            result.unwrap();
            session.finish().unwrap();
            let recovered = doc
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap();
            assert_eq!(recovered.local_name(), "recovered");
        }
    }
    for fatal in [false, true] {
        let main = format!(
            r#"<doc {XI}><xi:include href="a.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
        );
        let error = if fatal {
            Error::capacity_exceeded(Position::new(17, 3, 5))
        } else {
            Error::well_formedness(Position::new(17, 3, 5))
        }
        .with_context("caller event source failed");
        let result = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
            request.provide_events(&mut FailedReader(Some(error.clone())))
        });
        if fatal {
            assert_eq!(result.unwrap_err(), error);
        } else {
            assert!(document_element_xml(&result.unwrap()).contains("<recovered>"));
        }
    }
}

#[test]
fn caller_driven_loading_errors_preserve_the_original_failure() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"><xi:fallback><unused/></xi:fallback></xi:include></doc>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    let error =
        Error::invalid_encoding(Position::new(17, 3, 5)).with_context("caller loading failure");
    assert_eq!(request.fail(error.clone()).unwrap_err(), error);
    assert_eq!(session.next().unwrap().unwrap_err(), error);
    assert!(session.next().is_none());
    assert_eq!(session.finish().unwrap_err(), error);
    let result = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        request.fail(error.clone())
    });
    assert_eq!(result.unwrap_err(), error);
}

#[test]
#[cfg(feature = "readonly-dom")]
fn caller_driven_parsed_documents_preserve_selected_content() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml" xpointer="element(/1/2)" accept="application/xml" accept-language="en"/></doc>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    assert_eq!(request.accept(), Some("application/xml"));
    assert_eq!(request.accept_language(), Some("en"));
    assert_eq!(request.base_uri(), None);
    assert!(format!("{request:?}").contains("a.xml"));
    let resource = ReadOnlyDocument::parse(StringEventReader::from_str(
        r#"<root><skip/><p:wanted xmlns:p="urn:p"><![CDATA[raw]]></p:wanted></root>"#,
    ))
    .unwrap();
    request.provide(&resource).unwrap();
    session.finish().unwrap();
    let xml = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert_eq!(
        xml,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><p:wanted xmlns:p=\"urn:p\"><![CDATA[raw]]></p:wanted></doc>"
    );
}

#[test]
fn caller_driven_event_source_cannot_reenter_the_session() {
    struct Reentrant<'s, 'd> {
        session: &'s mut XIncludeSession<'d>,
        reader: StringEventReader<'static>,
        reentered: bool,
    }

    impl EventReader<'static> for Reentrant<'_, '_> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            if !self.reentered {
                self.reentered = true;
                let error = self.session.next().unwrap().unwrap_err();
                assert!(error.to_string().contains("already running"));
            }
            self.reader.next_event()
        }
    }

    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    let mut reader = Reentrant {
        session: &mut session,
        reader: StringEventReader::from_str("<included/>"),
        reentered: false,
    };
    let error = request.provide_events(&mut reader).unwrap_err();
    assert!(error.to_string().contains("already running"));
    assert!(reader.reentered);
    assert!(session.next().is_none());
    assert_eq!(session.finish().unwrap_err(), error);
}

#[test]
fn caller_driven_event_source_drop_cancels_the_active_answer() {
    struct DropSession<'s, 'd> {
        session: &'s mut Option<XIncludeSession<'d>>,
        reader: StringEventReader<'static>,
    }

    impl EventReader<'static> for DropSession<'_, '_> {
        fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
            drop(self.session.take());
            self.reader.next_event()
        }
    }

    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let mut doc = parse(&main);
    let mut session = Some(doc.xinclude_session(&XIncludeOptions::default()));
    let request = session.as_mut().unwrap().next().unwrap().unwrap();
    let error = request
        .provide_events(&mut DropSession {
            session: &mut session,
            reader: StringEventReader::from_str("<included/>"),
        })
        .unwrap_err();
    assert_eq!(
        error.context(),
        Some("XInclude request was cancelled because its session ended")
    );
    assert!(session.is_none());
}

#[test]
fn caller_driven_finish_and_configuration_obey_session_completion() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let mut doc = parse(&main);
    let original = doc.to_xml_string().unwrap();
    let error = doc
        .xinclude_session(&XIncludeOptions::default())
        .finish()
        .unwrap_err();
    assert_eq!(error.context(), Some("XInclude resources are still needed"));
    assert_eq!(doc.to_xml_string().unwrap(), original);

    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    session
        .next()
        .unwrap()
        .unwrap()
        .provide_xml("<included>complete</included>")
        .unwrap();
    assert!(session.next().is_none());
    assert_eq!(
        session
            .set_base_uri("https://example.test/too-late.xml")
            .unwrap_err()
            .context(),
        Some("XInclude session has ended")
    );
    session.finish().unwrap();
    assert_eq!(doc.root().as_node().string_value(), "complete");
}

#[test]
fn caller_driven_redirect_uri_survives_incremental_input() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let doc = expand_answering(
        &main,
        None,
        &[],
        XIncludeOptions::default(),
        |mut request| {
            if request.is_continuation() {
                return request.provide_xml(r#"<xi:include href="nested.xml"/></outer>"#);
            }
            if request.href() == "nested.xml" {
                assert_eq!(
                    request.location(),
                    "https://example.org/redirect/nested.xml"
                );
                return request.provide_xml("<nested/>");
            }
            request.set_resource_uri("https://example.org/redirect/a.xml")?;
            request.push_xml(format!("<outer {XI}>"))
        },
    )
    .unwrap();
    assert!(document_element_xml(&doc).contains("<nested></nested>"));
}

#[test]
fn caller_driven_base_uri_cannot_change_between_completed_resources() {
    let main = format!(
        r#"<doc {XI}><xi:include href="one" parse="text"/><xi:include href="two" parse="text"/></doc>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    session.set_base_uri("https://example.org/doc.xml").unwrap();
    session
        .next()
        .unwrap()
        .unwrap()
        .provide_text("one")
        .unwrap();
    assert!(
        session
            .set_base_uri("https://other.example/doc.xml")
            .is_err()
    );
    let second = session.next().unwrap().unwrap();
    assert_eq!(second.location(), "https://example.org/two");
    second.provide_text("two").unwrap();
    session.finish().unwrap();
    assert_eq!(doc.base_uri(), Some("https://example.org/doc.xml"));
}

#[test]
fn caller_driven_includes_discover_nested_xml_and_independent_selections() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"/><xi:include href="shared.xml" xpointer="element(/1/2)"/><xi:include href="shared.xml" xpointer="element(/1/1)"/></doc>"#
    );
    let nested = format!(r#"<a {XI}><xi:include href="b.xml"/></a>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let first = session.next().unwrap().unwrap();
    assert_eq!(first.href(), "a.xml");
    assert!(!first.is_continuation());
    first.provide_xml(&nested).unwrap();
    let nested_request = session.next().unwrap().unwrap();
    assert_eq!(nested_request.href(), "b.xml");
    nested_request.push_xml("<b>hel").unwrap();
    let continuation = session.next().unwrap().unwrap();
    assert_eq!(continuation.href(), "b.xml");
    assert!(continuation.is_continuation());
    continuation.provide_xml("lo</b>").unwrap();
    let first_shared = session.next().unwrap().unwrap();
    assert_eq!(first_shared.href(), "shared.xml");
    assert_eq!(first_shared.xpointer(), Some("element(/1/2)"));
    let mut shared = StringEventReader::from_str("<shared><one/><two/></shared>");
    first_shared.provide_events(&mut shared).unwrap();
    let second_shared = session.next().unwrap().unwrap();
    assert_eq!(second_shared.href(), "shared.xml");
    assert_eq!(second_shared.xpointer(), Some("element(/1/1)"));
    second_shared
        .provide_xml("<shared><one/><two/></shared>")
        .unwrap();
    assert!(session.next().is_none());
    session.finish().unwrap();

    let expected = process(
        &main,
        &[
            ("a.xml", &nested),
            ("shared.xml", "<shared><one/><two/></shared>"),
            ("b.xml", "<b>hello</b>"),
        ],
    )
    .unwrap();
    assert_eq!(
        doc.resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .to_xml_string()
        .unwrap(),
        expected
    );
}

#[test]
fn caller_driven_text_chunks_and_fallback_includes() {
    let main = format!(
        r#"<doc {XI}><xi:include href="t.txt" parse="text"/><xi:include href="missing.xml"><xi:fallback><xi:include href="fallback.xml"/></xi:fallback></xi:include></doc>"#
    );
    let doc = expand_answering(
        &main,
        None,
        &[],
        XIncludeOptions::default(),
        |request| match (request.is_continuation(), request.href()) {
            (true, _) => request.provide_text("two"),
            (false, "t.txt") => {
                assert_eq!(request.parse_mode(), IncludeParseMode::Text);
                request.push_text("one & ")
            }
            (false, "fallback.xml") => request.provide_xml("<ok/>"),
            _ => request.unavailable(),
        },
    )
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\">one &amp; two<ok></ok></doc>"
    );
}

#[test]
fn caller_driven_text_rejects_characters_the_document_version_does_not_allow() {
    for (declaration, chunked, text, allowed) in [
        ("", false, "a\u{1}b", false),
        ("", true, "a\u{1}b", false),
        ("<?xml version='1.0'?>", false, "a\u{fffe}b", false),
        ("<?xml version='1.1'?>", false, "a\u{1}b", true),
        ("<?xml version='1.1'?>", true, "a\u{1}b", true),
        ("<?xml version='1.1'?>", true, "a\u{ffff}b", false),
    ] {
        let main = format!(
            r#"{declaration}<doc {XI}><xi:include href="t.txt" parse="text"><xi:fallback>fallback</xi:fallback></xi:include></doc>"#
        );
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        let result = if chunked {
            request.push_text("ok ").unwrap();
            session.next().unwrap().unwrap().provide_text(text)
        } else {
            request.provide_text(text)
        };
        match result {
            Ok(()) => {
                assert!(allowed, "{text:?} must be refused after {declaration:?}");
                session.finish().unwrap();
                let root = doc.document_element_handle().unwrap().as_node();
                let expected = if chunked {
                    format!("ok {text}")
                } else {
                    text.to_string()
                };
                assert_eq!(doc.resolve(root).unwrap().string_value(), expected);
            }
            Err(error) => {
                assert!(
                    !allowed,
                    "{text:?} must load after {declaration:?}: {error}"
                );
                assert_eq!(
                    error.context(),
                    Some("XInclude text resource contains a character that XML does not allow")
                );
                assert_eq!(session.finish().unwrap_err(), error);
            }
        }
    }
}

#[test]
fn caller_driven_include_failure_and_unfinished_session_are_explicit() {
    let main = format!(r#"<doc {XI}><xi:include href="missing.xml"/></doc>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    drop(request);
    assert!(session.finish().is_err());

    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = session.next().unwrap().unwrap();
    assert_eq!(request.href(), "missing.xml");
    let error = request.unavailable().unwrap_err();
    assert_eq!(session.next().unwrap().unwrap_err(), error);
    assert!(session.next().is_none());
    assert_eq!(
        session
            .set_base_uri("https://example.test/too-late.xml")
            .unwrap_err()
            .context(),
        Some("XInclude session has ended")
    );
    assert_eq!(session.finish().unwrap_err(), error);
}

#[test]
fn malformed_xml_continuations_remove_partial_nodes_and_preserve_terminal_errors() {
    for fallback in [false, true] {
        for ending in ["</wrong>", ""] {
            let recovery = if fallback {
                "<xi:fallback><recovered/></xi:fallback>"
            } else {
                ""
            };
            let main = format!(
                r#"<doc {XI}><xi:include href="bad.xml">{recovery}</xi:include><tail/></doc>"#
            );
            let mut doc = parse(&main);
            let mut session = doc.xinclude_session(&XIncludeOptions::default());
            session
                .next()
                .unwrap()
                .unwrap()
                .push_xml("<partial>")
                .unwrap();
            let continuation = session.next().unwrap().unwrap();
            assert!(continuation.is_continuation());
            let result = continuation.provide_xml(ending);
            if fallback {
                result.unwrap();
                assert!(session.next().is_none());
                session.finish().unwrap();
                let names: Vec<_> = doc
                    .document_element()
                    .unwrap()
                    .as_node()
                    .child_elements()
                    .map(|element| element.local_name().to_owned())
                    .collect();
                assert_eq!(names, ["recovered", "tail"]);
                assert!(!doc.to_xml_string().unwrap().contains("partial"));
            } else {
                let error = result.unwrap_err();
                if ending.is_empty() {
                    assert!(error.is_unexpected_eof(), "{error:?}");
                } else {
                    assert!(error.is_mismatched_end_tag(), "{error:?}");
                }
                assert_eq!(session.next().unwrap().unwrap_err(), error);
                assert!(session.next().is_none());
                assert_eq!(session.finish().unwrap_err(), error);
            }
        }
    }
    for fallback in [false, true] {
        for ending in ["</wrong>", ""] {
            let recovery = if fallback {
                "<xi:fallback><recovered/></xi:fallback>"
            } else {
                ""
            };
            let main = format!(
                r#"<doc {XI}><xi:include href="bad.xml">{recovery}</xi:include><tail/></doc>"#
            );
            let result =
                expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
                    if request.is_continuation() {
                        request.provide_xml(ending)
                    } else {
                        request.push_xml("<partial>")
                    }
                });
            if fallback {
                assert_eq!(
                    document_element_xml(&result.unwrap()),
                    format!(r"<doc {XI}><recovered></recovered><tail></tail></doc>")
                );
            } else {
                let error = result.unwrap_err();
                if ending.is_empty() {
                    assert!(error.is_unexpected_eof(), "{error:?}");
                } else {
                    assert!(error.is_mismatched_end_tag(), "{error:?}");
                }
            }
        }
    }
}

#[test]
fn caller_driven_malformed_xml_uses_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="bad.xml"><xi:fallback><ok/></xi:fallback></xi:include></doc>"#
    );
    assert_eq!(
        process(&main, &[("bad.xml", "<unclosed>")]).unwrap(),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><ok></ok></doc>"
    );
}

#[test]
fn caller_driven_nested_failure_uses_enclosing_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="outer.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
    );
    let nested = format!(r#"<outer {XI}><xi:include href="missing.xml"/></outer>"#);
    assert_eq!(
        process(&main, &[("outer.xml", &nested)]).unwrap(),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><recovered></recovered></doc>"
    );
}

#[test]
fn caller_driven_includes_support_xpointer_selection() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
    let xpointer = |holder: NodeRef<'_, dyn Navigator>, _expr: &str| {
        Some(
            holder
                .descendants()
                .filter(|node| node.local_name() == Some("wanted"))
                .map(NodeRef::handle)
                .collect(),
        )
    };
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        if request.selection().is_some() {
            return answer_selection(request, xpointer);
        }
        assert_eq!(request.xpointer(), Some("xpointer(//wanted)"));
        request.provide_xml("<root><skip/><wanted>yes</wanted></root>")
    })
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><wanted>yes</wanted></doc>"
    );
}

#[test]
fn xpointer_selection_reuses_borrowed_configuration_across_sources() {
    let wanted = String::from("wanted");
    let previous = Cell::new(None);
    let xpointer = |holder: NodeRef<'_, dyn Navigator>, expression: &str| {
        assert_eq!(expression, "//wanted");
        if let Some(previous) = previous.replace(Some(holder.handle())) {
            assert_eq!(
                holder.document().resolve(previous).unwrap_err(),
                NodeAccessError::InvalidHandle
            );
        }
        Some(
            holder
                .descendants()
                .filter(|node| node.local_name() == Some(wanted.as_str()))
                .map(NodeRef::handle)
                .collect(),
        )
    };
    for value in ["first", "second"] {
        let main =
            format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        session
            .next()
            .unwrap()
            .unwrap()
            .provide_xml(format!("<root><wanted>{value}</wanted></root>"))
            .unwrap();
        answer_selection(session.next().unwrap().unwrap(), xpointer).unwrap();
        session.finish().unwrap();
        assert_eq!(doc.root().as_node().string_value(), value);
    }
}

#[test]
fn xpointer_selection_checks_every_retained_result_before_fixups_or_splicing() {
    for invalid in [
        "foreign",
        "clone",
        "outside",
        "detached",
        "holder",
        "attribute",
        "namespace",
    ] {
        let main =
            format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let before = doc.to_xml_string().unwrap();
        let foreign = Document::parse(StringEventReader::from_str("<foreign/>")).unwrap();
        let cloned = doc.clone_deep().unwrap();
        let outside = doc.document_element().unwrap().as_node().handle();
        let detached = doc
            .create_element("detached")
            .unwrap()
            .into_handle()
            .as_node();
        let selected = Cell::new(None);
        let xpointer = |holder: NodeRef<'_, dyn Navigator>, _: &str| {
            let root = holder.first_child().unwrap().as_element().unwrap();
            let valid = root.as_node().first_child().unwrap().handle();
            selected.set(Some(valid));
            let invalid = match invalid {
                "foreign" => foreign.root_handle().as_node(),
                "clone" => cloned.root_handle().as_node(),
                "outside" => outside,
                "detached" => detached,
                "holder" => holder.handle(),
                "attribute" => root.attributes().next().unwrap().as_node().handle(),
                "namespace" => root.namespaces().next().unwrap().as_node().handle(),
                _ => unreachable!(),
            };
            Some(vec![valid, invalid])
        };
        let mut session = doc.xinclude_session(&XIncludeOptions::with_fixups());
        session
            .next()
            .unwrap()
            .unwrap()
            .provide_xml("<root xmlns:p='urn:p' a='value'><wanted/></root>")
            .unwrap();
        let error = answer_selection(session.next().unwrap().unwrap(), xpointer).unwrap_err();
        assert_eq!(session.finish().unwrap_err(), error);
        assert!(
            error.to_string().contains("xpointer selection"),
            "{invalid}: {error}"
        );
        assert!(
            doc.resolve(selected.get().unwrap()).is_err(),
            "{invalid}: selection handles must not belong to the host document"
        );
        assert_eq!(doc.to_xml_string().unwrap(), before, "{invalid}");
    }
}

#[cfg(feature = "xpath")]
#[test]
fn xpointer_selection_accepts_the_xpath_resolver_function() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        if request.selection().is_some() {
            xpath::resolve_xinclude_selection(request)
        } else {
            request.provide_xml("<root><skip/><wanted>selected</wanted></root>")
        }
    })
    .unwrap();
    assert_eq!(doc.root().as_node().string_value(), "selected");
}

#[test]
fn xpointer_selection_invalid_selection_can_use_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let outside = doc.document_element().unwrap().as_node().handle();
    answer_with_selection(
        doc.xinclude_session(&XIncludeOptions::default()),
        |_| Some("<resource/>".to_string()),
        |_| Some(vec![outside]),
    )
    .unwrap();
    let root = doc.document_element().unwrap();
    assert_eq!(root.as_node().child_elements().count(), 1);
    assert_eq!(
        root.as_node().child_elements().next().unwrap().local_name(),
        "recovered"
    );
}

#[test]
fn caller_driven_requests_resolve_nested_relative_uris() {
    let main = format!(r#"<doc {XI} xml:base="assets/"><xi:include href="a.xml"/></doc>"#);
    let nested = format!(r#"<outer {XI} xml:base="sub/"><xi:include href="b.xml"/></outer>"#);
    let base = Some("https://example.org/docs/main.xml");
    expand_answering(
        &main,
        base,
        &[],
        XIncludeOptions::default(),
        |mut request| {
            if request.href() == "b.xml" {
                assert_eq!(
                    request.location(),
                    "https://cdn.example.net/redirected/sub/b.xml"
                );
                return request.provide_xml("<b/>");
            }
            assert_eq!(request.location(), "https://example.org/docs/assets/a.xml");
            request.set_resource_uri("https://cdn.example.net/redirected/a.xml")?;
            request.provide_xml(&nested)
        },
    )
    .unwrap();
}

#[test]
fn caller_driven_loop_is_fatal_even_with_nested_fallback() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let resource = format!(
        r#"<a {XI}><xi:include href="a.xml"><xi:fallback>stop</xi:fallback></xi:include></a>"#
    );
    let err = process(&main, &[("a.xml", &resource)]).unwrap_err();
    assert!(err.contains("XInclude inclusion loop detected"), "{err}");
}

#[test]
fn inclusion_loops_compare_resolved_locations() {
    let main = format!(r#"<doc {XI}><xi:include href="dir/inc.xml"/></doc>"#);
    let inc = format!(r#"<inc {XI}><xi:include href="dir/inc.xml"/></inc>"#);
    let base = Some("https://example.test/top.xml");
    expand_answering(
        &main,
        base,
        &[],
        XIncludeOptions::default(),
        |request| match request.location() {
            "https://example.test/dir/inc.xml" => request.provide_xml(&inc),
            "https://example.test/dir/dir/inc.xml" => request.provide_xml("<leaf/>"),
            location => panic!("unexpected request for {location}"),
        },
    )
    .unwrap();

    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let a = format!(
        r#"<a {XI}><xi:include href="../x/a.xml"><xi:fallback>stop</xi:fallback></xi:include></a>"#
    );
    let base = Some("https://example.test/x/main.xml");
    let err = expand_answering(&main, base, &[], XIncludeOptions::default(), |request| {
        request.provide_xml(&a)
    })
    .unwrap_err();
    assert!(
        err.to_string().contains("XInclude inclusion loop detected"),
        "{err}"
    );
}

#[test]
fn caller_driven_size_limit_is_fatal_even_with_fallback() {
    let resource = format!("<a>{}</a>", "a".repeat(17 * 1024 * 1024));
    for mode in ["xml", "text"] {
        for chunked in [false, true] {
            let main = format!(
                r#"<doc {XI}><xi:include href="large" parse="{mode}"><xi:fallback>small</xi:fallback></xi:include></doc>"#
            );
            let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
            let mut session = doc.xinclude_session(&XIncludeOptions::default());
            let request = session.next().unwrap().unwrap();
            let request = if chunked {
                if mode == "xml" {
                    request.push_xml("").unwrap();
                } else {
                    request.push_text("").unwrap();
                }
                let continuation = session.next().unwrap().unwrap();
                assert!(continuation.is_continuation());
                continuation
            } else {
                request
            };
            let err = if mode == "xml" {
                request.provide_xml(&resource)
            } else {
                request.provide_text(&resource)
            }
            .unwrap_err();
            assert!(err.to_string().contains("size budget exceeded"));
            assert_eq!(session.next().unwrap().unwrap_err(), err);
            assert!(session.next().is_none());
            assert_eq!(session.finish().unwrap_err(), err);
        }
    }
}

#[test]
fn caller_driven_requests_validate_modes_and_lifecycle() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"/><xi:include href="t.txt" parse="text"/></doc>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    assert!(format!("{session:?}").contains("outstanding: 0"));
    let mut xml = session.next().unwrap().unwrap();
    assert_eq!(xml.location(), "a.xml");
    assert!(
        session
            .set_base_uri("https://example.org/late.xml")
            .is_err()
    );
    xml.set_resource_uri("https://example.org/redirected.xml")
        .unwrap();
    xml.provide_xml("<a/>").unwrap();
    let mut text = session.next().unwrap().unwrap();
    assert!(text.set_resource_uri("https://example.org/t.txt").is_err());
    text.provide_text("a & b").unwrap();
    assert!(session.next().is_none());
    session.finish().unwrap();
    assert_eq!(
        doc.resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .to_xml_string()
        .unwrap(),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a></a>a &amp; b</doc>"
    );

    for parse in ["xml", "text"] {
        let main = format!(r#"<doc {XI}><xi:include href="resource" parse="{parse}"/></doc>"#);
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        let error = if parse == "xml" {
            request.provide_text("wrong mode").unwrap_err()
        } else {
            request.provide_xml("<wrong/>").unwrap_err()
        };
        assert_eq!(session.next().unwrap().unwrap_err(), error);
        assert!(session.next().is_none());
        assert_eq!(session.finish().unwrap_err(), error);
    }
}

#[test]
fn caller_driven_aborted_chunks_remove_partial_nodes_before_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"><xi:fallback><recovered/></xi:fallback></xi:include><xi:include href="t.txt" parse="text"><xi:fallback>missing</xi:fallback></xi:include></doc>"#
    );
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        if request.is_continuation() {
            request.unavailable()
        } else if request.parse_mode() == IncludeParseMode::Xml {
            request.push_xml("<partial>")
        } else {
            request.push_text("partial")
        }
    })
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><recovered></recovered>missing</doc>"
    );
}

#[test]
fn caller_driven_failed_selection_recovers_with_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml" xpointer="element(/1/9)"><xi:fallback><other/></xi:fallback></xi:include></doc>"#
    );
    assert_eq!(
        process(&main, &[("a.xml", "<root><first/></root>")]).unwrap(),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><other></other></doc>"
    );
}

#[test]
fn caller_driven_empty_text_resource_adds_no_text_node() {
    let main = format!(r#"<doc {XI}><xi:include href="empty.txt" parse="text"/></doc>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    session.next().unwrap().unwrap().push_text("").unwrap();
    session.next().unwrap().unwrap().provide_text("").unwrap();
    session.finish().unwrap();
    let root = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    assert_eq!(doc.cursor_children(root).count(), 0);
}

#[test]
fn a_document_element_include_must_yield_one_element_in_both_engines() {
    let resources = [
        ("t", "text"),
        ("empty", ""),
        ("pair.xml", "<r><a/><b/></r>"),
        ("one.xml", "<!--c--><?p?><a/><!--d-->"),
    ];
    let run = |include: &str| {
        expand(
            include,
            &resources,
            XIncludeOptions::default(),
            |selection| {
                Some(
                    selection
                        .holder()
                        .descendants()
                        .filter(|node| matches!(node.local_name(), Some("a" | "b")))
                        .map(NodeRef::handle)
                        .collect(),
                )
            },
        )
    };
    for (include, expected) in [
        (
            format!(r#"<xi:include {XI} href="one.xml"/>"#),
            "<!--c--><?p?><a></a><!--d-->",
        ),
        (
            format!(
                r#"<xi:include {XI} href="missing"><xi:fallback><!--c--><b/></xi:fallback></xi:include>"#
            ),
            r#"<!--c--><b xmlns:xi="http://www.w3.org/2001/XInclude"></b>"#,
        ),
    ] {
        let xml = run(&include).unwrap().to_xml_string().unwrap();
        assert!(xml.ends_with(expected), "{include}: {xml}");
    }
    for include in [
        format!(r#"<xi:include {XI} href="t" parse="text"/>"#),
        format!(r#"<xi:include {XI} href="empty" parse="text"/>"#),
        format!(r#"<xi:include {XI} href="pair.xml" xpointer="xpointer(//r/*)"/>"#),
        format!(r#"<xi:include {XI} href="missing"><xi:fallback>text</xi:fallback></xi:include>"#),
        format!(
            r#"<xi:include {XI} href="missing"><xi:fallback><a/><b/></xi:fallback></xi:include>"#
        ),
        format!(r#"<xi:include {XI} href="missing"><xi:fallback/></xi:include>"#),
        format!(
            r#"<xi:include {XI} href="t" parse="text"><xi:fallback><a/></xi:fallback></xi:include>"#
        ),
    ] {
        let error = run(&include).unwrap_err();
        assert!(
            error.is_not_single_root() || error.is_well_formedness(),
            "{include}: {error:?}"
        );
    }
}

#[test]
fn fallback_content_keeps_the_namespaces_in_scope_at_the_fallback_in_both_engines() {
    let xi = "http://www.w3.org/2001/XInclude";
    for (main, expected) in [
        (
            format!(
                r#"<r><xi:include {XI} href="missing" xmlns:q="urn:q"><xi:fallback xmlns:z="urn:z"><b/>t<c xmlns:q="urn:c"/></xi:fallback></xi:include></r>"#
            ),
            format!(
                r#"<r><b xmlns:xi="{xi}" xmlns:q="urn:q" xmlns:z="urn:z"></b>t<c xmlns:q="urn:c" xmlns:xi="{xi}" xmlns:z="urn:z"></c></r>"#
            ),
        ),
        (
            format!(
                r#"<r xmlns="urn:d" xmlns:q="urn:q"><xi:include {XI} href="missing" xmlns=""><xi:fallback><b/></xi:fallback></xi:include></r>"#
            ),
            format!(r#"<r xmlns="urn:d" xmlns:q="urn:q"><b xmlns:xi="{xi}" xmlns=""></b></r>"#),
        ),
    ] {
        let doc = expand(&main, &[], XIncludeOptions::default(), |_| None).unwrap();
        assert_eq!(document_element_xml(&doc), expected);
    }
}

#[test]
fn nested_fallbacks_keep_the_namespaces_of_every_enclosing_include_in_both_engines() {
    let fallback = |inner: &str| format!("<xi:fallback>{inner}</xi:fallback>");
    for (main, expected) in [
        (
            format!(
                r#"<r {XI}><xi:include href="outer" xmlns:p="urn:p">{}</xi:include></r>"#,
                fallback(&format!(
                    r#"<xi:include href="inner">{}</xi:include>"#,
                    fallback("<p:b/>")
                ))
            ),
            format!(r#"<r {XI}><p:b xmlns:p="urn:p"></p:b></r>"#),
        ),
        (
            format!(
                r#"<r {XI}><xi:include href="a" xmlns:p="urn:p">{}</xi:include></r>"#,
                fallback(&format!(
                    r#"<xi:include href="b" xmlns:q="urn:q">{}</xi:include>"#,
                    fallback(&format!(
                        r#"<xi:include href="c">{}</xi:include>"#,
                        fallback("<p:b><q:c/></p:b>")
                    ))
                ))
            ),
            format!(r#"<r {XI}><p:b xmlns:q="urn:q" xmlns:p="urn:p"><q:c></q:c></p:b></r>"#),
        ),
        (
            format!(
                r#"<r {XI}><xi:include href="outer" xmlns:p="urn:p">{}</xi:include></r>"#,
                fallback(&format!(
                    r#"<xi:include href="inner" xmlns:p="urn:q">{}</xi:include>"#,
                    fallback("<p:b/>")
                ))
            ),
            format!(r#"<r {XI}><p:b xmlns:p="urn:q"></p:b></r>"#),
        ),
        (
            format!(
                r#"<r xmlns="urn:d" {XI}><xi:include href="outer" xmlns="">{}</xi:include></r>"#,
                fallback(&format!(
                    r#"<xi:include href="inner">{}</xi:include>"#,
                    fallback("<b/>")
                ))
            ),
            format!(r#"<r xmlns="urn:d" {XI}><b xmlns=""></b></r>"#),
        ),
        (
            format!(
                r#"<r xmlns="urn:d" {XI}><xi:include href="outer" xmlns="">{}</xi:include></r>"#,
                fallback(r#"<xi:include href="res"/>"#)
            ),
            format!(r#"<r xmlns="urn:d" {XI}><c xmlns=""></c></r>"#),
        ),
    ] {
        let doc = expand(
            &main,
            &[("res", "<c/>")],
            XIncludeOptions::default(),
            |_| None,
        )
        .unwrap();
        assert_eq!(document_element_xml(&doc), expected, "{main}");
    }
}

#[test]
fn spliced_character_data_merges_with_its_neighbours_in_both_engines() {
    let resources = [("t", "b"), ("empty", ""), ("m.xml", "<m>x<a/>y</m>")];
    let texts = |select: &str| {
        let main = format!("<r {XI}>{select}</r>");
        let doc = expand(&main, &resources, XIncludeOptions::default(), |selection| {
            Some(
                selection
                    .holder()
                    .descendants()
                    .filter(|node| node.kind() == NodeKind::Text)
                    .map(NodeRef::handle)
                    .collect(),
            )
        })
        .unwrap();
        doc.document_element()
            .unwrap()
            .as_node()
            .children()
            .map(|child| (child.kind(), child.string_value().into_owned()))
            .collect::<Vec<_>>()
    };
    let text = |value: &str| vec![(NodeKind::Text, value.to_owned())];
    assert_eq!(
        texts(r#"a<xi:include href="t" parse="text"/>c"#),
        text("abc")
    );
    assert_eq!(
        texts(r#"a<xi:include href="empty" parse="text"/>c"#),
        text("ac")
    );
    assert_eq!(
        texts(r#"<xi:include href="empty" parse="text"/>"#),
        Vec::<(NodeKind, String)>::new()
    );
    assert_eq!(
        texts(
            r#"a<xi:include href="missing"><xi:fallback>b</xi:fallback></xi:include>c<xi:include href="missing"><xi:fallback/></xi:include>d"#
        ),
        text("abcd")
    );
    assert_eq!(
        texts(r#"a<xi:include href="m.xml" xpointer="xpointer(//text())"/>c"#),
        text("axyc")
    );
    assert_eq!(
        texts(r#"<![CDATA[a]]><xi:include href="t" parse="text"/>c<z/>"#),
        [
            (NodeKind::CData, String::from("abc")),
            (NodeKind::Element, String::new())
        ]
    );
}

#[test]
fn includes_inside_external_entities_resolve_against_the_entity_location() {
    let main = format!(
        r#"<!DOCTYPE doc [<!ENTITY part SYSTEM "sub/part.ent">]><doc {XI}>&part;<xi:include href="a.xml"/></doc>"#
    );
    let resources = map_resolver(&[("sub/a.xml", "<b/>"), ("a.xml", "<a/>")]);
    let entities = [("sub/part.ent", r#"<xi:include href="a.xml"/>"#)];
    let doc = expand_answering(
        &main,
        None,
        &entities,
        XIncludeOptions::with_fixups(),
        |request| match resources.get(request.location()) {
            Some(xml) => request.provide_xml(xml.clone()),
            None => request.unavailable(),
        },
    )
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        format!(r#"<doc {XI}><b xml:base="sub/a.xml"></b><a xml:base="a.xml"></a></doc>"#)
    );
}

#[test]
fn includes_inside_elements_from_external_entities_resolve_against_the_entity_location() {
    for (start, location, leaf) in [
        ("<wrap>", "sub/a.xml", "b"),
        (r#"<wrap xml:base="x/">"#, "sub/x/a.xml", "c"),
    ] {
        let main = format!(
            r#"<!DOCTYPE doc [<!ENTITY part SYSTEM "sub/part.ent">]><doc {XI} xml:base="elsewhere/">&part;</doc>"#
        );
        let part = format!(r#"{start}<xi:include href="a.xml"/></wrap>"#);
        let doc = expand_answering(
            &main,
            None,
            &[("sub/part.ent", part.as_str())],
            XIncludeOptions::default(),
            |request| {
                assert_eq!(request.location(), location);
                request.provide_xml(format!("<{leaf}/>"))
            },
        )
        .unwrap();
        let xml = document_element_xml(&doc);
        assert!(
            xml.contains(&format!("{start}<{leaf}></{leaf}></wrap>")),
            "{xml}"
        );
    }
}

#[test]
fn recovered_main_documents_expand_alike_in_both_engines() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/><open></doc>"#);
    process(&main, &[("a.xml", "<a/>")]).unwrap_err();
    let mut answer = |request: IncludeRequest<'_>| request.provide_xml("<a/>");
    for during_load in [false, true] {
        let (log, expanded) = expand_once(
            during_load,
            &main,
            None,
            &HashMap::new(),
            XIncludeOptions::default(),
            true,
            &mut answer,
        );
        assert_eq!(log, ["Xml a.xml"]);
        let xml = expanded.unwrap().to_xml_string().unwrap();
        assert!(xml.contains("<a></a>"), "{xml}");
    }
}

#[test]
fn engines_accept_the_same_document_structure_in_strict_and_recovery_mode() {
    fn load_bytes(
        main: &str,
        reader_options: ReaderOptions,
        answer: &mut Answer<'_>,
    ) -> exemel::Result<Document> {
        let options = DocumentOptions::default()
            .with_reader_options(reader_options)
            .with_xinclude(XIncludeOptions::default().with_reader_options(reader_options));
        let mut parser = ByteParser::with_options(&options)?;
        let mut pushed = parser.push(main.as_bytes())?;
        let early = pushed.next_item().transpose()?.is_some();
        drop(pushed);
        assert!(!early, "the main document requests nothing before it ends");
        let mut items = parser.finish()?;
        loop {
            match items.next_item().expect("the parser completes")? {
                ParserItem::Include(request) => answer(request)?,
                ParserItem::Complete(document) => return Ok(document),
                _ => panic!("unexpected parser item"),
            }
        }
    }
    let outcome = |result: exemel::Result<Document>| {
        result
            .map(|document| shape(&document))
            .map_err(|error| error.to_string())
    };
    let mut answer = |request: IncludeRequest<'_>| request.provide_xml("<a/>");
    for main in [
        String::from("<b/><c/>"),
        format!(r#"<c/><doc {XI}><xi:include href="a.xml"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml"/></doc><c/>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml"/><open></doc>"#),
        String::from("text without a root"),
    ] {
        for recover in [false, true] {
            let [session, loaded] = [false, true].map(|during_load| {
                let (_, expanded) = expand_once(
                    during_load,
                    &main,
                    None,
                    &HashMap::new(),
                    XIncludeOptions::default(),
                    recover,
                    &mut answer,
                );
                outcome(expanded)
            });
            let reader_options = ReaderOptions::default().with_recover(recover);
            let bytes = outcome(load_bytes(&main, reader_options, &mut answer));
            assert_eq!(session.is_ok(), recover, "{main} with recover={recover}");
            assert_eq!(loaded, session, "{main} with recover={recover}");
            assert_eq!(bytes, session, "{main} with recover={recover}");
        }
    }
}

#[test]
fn caller_driven_pull_events_preserve_namespaces_and_character_data_kinds() {
    let main = format!(r#"<doc {XI}><xi:include href="events.xml"/></doc>"#);
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        request.provide_events(&mut StringEventReader::from_str(
            r#"<p:root xmlns:p="urn:p" p:attr="value"><!--note--><![CDATA[raw]]><?pi data?>text</p:root>"#,
        ))
    })
    .unwrap();
    let out = document_element_xml(&doc);
    assert!(
        out.contains(r#"<p:root xmlns:p="urn:p" p:attr="value">"#),
        "{out}"
    );
    assert!(out.contains("<!--note-->"), "{out}");
    assert!(out.contains("<![CDATA[raw]]>"), "{out}");
    assert!(out.contains("<?pi data?>text"), "{out}");
}

#[test]
fn caller_driven_pull_events_recover_from_malformed_resources() {
    let main = format!(
        r#"<doc {XI}><xi:include href="bad.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
    );
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        request.provide_events(&mut StringEventReader::from_str("<unclosed>"))
    })
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><recovered></recovered></doc>"
    );
}

#[test]
fn caller_driven_pull_events_include_doctype() {
    let main = format!(r#"<doc {XI}><xi:include href="typed.xml"/></doc>"#);
    let typed = r"<!DOCTYPE included [<!ELEMENT included EMPTY>]><included/>";
    let expected = format!("<doc {XI}><included></included></doc>");
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        request.provide_events(&mut StringEventReader::from_str(typed))
    })
    .unwrap();
    assert_eq!(document_element_xml(&doc), expected);
    assert_eq!(process(&main, &[("typed.xml", typed)]).unwrap(), expected);
}

#[test]
fn resources_that_are_only_an_include_expand_alike_in_both_engines() {
    let main = format!(r#"<doc {XI}><xi:include href="c.xml"/></doc>"#);
    let chained = |href: &str| format!(r#"<xi:include {XI} href="{href}"/>"#);
    let (c, b) = (chained("b.xml"), chained("a.xml"));
    let leaf = r#"<p:leaf xmlns:p="urn:p" p:id="1" plain="2"><p:child>text</p:child></p:leaf>"#;
    let resources = [
        ("c.xml", c.as_str()),
        ("b.xml", b.as_str()),
        ("a.xml", leaf),
    ];
    let document = expand(&main, &resources, XIncludeOptions::with_fixups(), |_| None).unwrap();
    assert_eq!(
        document_element_xml(&document),
        format!(
            r#"<doc {XI}><p:leaf xmlns:p="urn:p" p:id="1" plain="2" xml:base="a.xml"><p:child>text</p:child></p:leaf></doc>"#
        )
    );
}

#[test]
fn caller_driven_nested_failure_inside_fallback_uses_enclosing_fallback() {
    let main = format!(
        r#"<doc {XI}><xi:include href="outer.xml"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
    );
    let outer = format!(
        r#"<outer {XI}><xi:include href="first.xml"><xi:fallback><xi:include href="second.xml"/></xi:fallback></xi:include></outer>"#
    );
    let doc = expand_answering(
        &main,
        None,
        &[],
        XIncludeOptions::default(),
        |request| match request.href() {
            "outer.xml" => request.provide_xml(&outer),
            "first.xml" | "second.xml" => request.unavailable(),
            href => panic!("unexpected request for {href}"),
        },
    )
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><recovered></recovered></doc>"
    );
}

#[test]
fn option_getters_reflect_builder_changes() {
    let defaults = XIncludeOptions::default();
    assert!(!defaults.base_fixup());
    assert!(!defaults.lang_fixup());

    let enabled = XIncludeOptions::with_fixups();
    assert!(enabled.base_fixup());
    assert!(enabled.lang_fixup());

    let mixed = enabled.with_base_fixup(false).with_lang_fixup(false);
    assert!(!mixed.base_fixup());
    assert!(!mixed.lang_fixup());
}

#[test]
fn includes_an_xml_resource() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let out = process(&main, &[("a.xml", "<a>hello</a>")]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a>hello</a></doc>"
    );
}

#[test]
fn includes_text_verbatim() {
    let main = format!(r#"<doc {XI}><xi:include href="t.txt" parse="text"/></doc>"#);
    let out = process(&main, &[("t.txt", "a < b & c")]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\">a &lt; b &amp; c</doc>"
    );
}

#[test]
fn processes_nested_includes() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let a = format!(r#"<a {XI}><xi:include href="b.xml"/></a>"#);
    let out = process(&main, &[("a.xml", &a), ("b.xml", "<b/>")]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a xmlns:xi=\"http://www.w3.org/2001/XInclude\"><b></b></a></doc>"
    );
}

#[test]
fn uses_fallback_when_resource_is_missing() {
    let main = format!(
        r#"<doc {XI}><xi:include href="missing.xml"><xi:fallback><oops/></xi:fallback></xi:include></doc>"#
    );
    let out = process(&main, &[]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><oops></oops></doc>"
    );
}

#[test]
fn empty_fallback_drops_the_include() {
    let main =
        format!(r#"<doc {XI}><xi:include href="missing.xml"><xi:fallback/></xi:include></doc>"#);
    let out = process(&main, &[]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"></doc>"
    );
}

#[test]
fn missing_resource_without_fallback_errors() {
    let main = format!(r#"<doc {XI}><xi:include href="missing.xml"/></doc>"#);
    let err = process(&main, &[]).unwrap_err();
    assert!(err.contains("XInclude"), "unexpected error: {err}");
}

#[test]
fn detects_inclusion_loops() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let a = format!(r#"<a {XI}><xi:include href="a.xml"/></a>"#);
    // The inner self-include loops; with no fallback the whole processing errors.
    let err = process(&main, &[("a.xml", &a)]).unwrap_err();
    assert!(err.contains("XInclude"), "unexpected error: {err}");
}

#[test]
fn entity_expansion_in_xml_text_answers_counts_against_the_size_budget() {
    let resource = super::xinclude_loading::mebibyte_expanding_resource();
    let main = format!(
        "<doc {XI}>{}</doc>",
        r#"<xi:include href="b.xml"><xi:fallback/></xi:include>"#.repeat(100)
    );
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let err = loop {
        let request = session
            .next()
            .expect("the size budget must stop expansion")
            .unwrap();
        if let Err(err) = request.provide_xml(&resource) {
            break err;
        }
    };
    assert!(
        err.to_string()
            .contains("XInclude expansion size budget exceeded"),
        "{err}"
    );
    assert_eq!(session.finish().unwrap_err(), err);
}

#[test]
fn size_budget_exhaustion_is_fatal_and_bypasses_fallback() {
    // A single resource over the 16 MiB cumulative-bytes budget must be refused, and that refusal
    // must NOT be swallowed by an `xi:fallback` sibling (unlike an ordinary resolution failure),
    // Resource-budget errors bypass fallback processing.
    let huge = "a".repeat(17 * 1024 * 1024);
    let main = format!(
        r#"<doc {XI}><xi:include href="huge.txt" parse="text"><xi:fallback>small</xi:fallback></xi:include></doc>"#
    );
    let err = process(&main, &[("huge.txt", &huge)]).unwrap_err();
    assert!(
        err.contains("size budget exceeded"),
        "unexpected error: {err}"
    );
}

#[test]
fn loop_is_not_recovered_by_fallback() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let a = format!(
        r#"<a {XI}><xi:include href="a.xml"><xi:fallback>stop</xi:fallback></xi:include></a>"#
    );
    let err = process(&main, &[("a.xml", &a)]).unwrap_err();
    assert!(err.contains("XInclude inclusion loop detected"), "{err}");
}

#[test]
fn selects_a_subresource_with_element_scheme() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="element(/1/2)"/></doc>"#);
    // The document element is /1; its 2nd child element is <second/>.
    let a = "<root><first/><second>pick me</second><third/></root>";
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><second>pick me</second></doc>"
    );
}

#[test]
fn selects_a_subresource_by_barename_id() {
    let main = format!(
        r#"<!DOCTYPE doc [<!ATTLIST y id ID #IMPLIED>]><doc {XI}><xi:include href="a.xml" xpointer="target"/></doc>"#
    );
    let a = r#"<root><x id="other"/><y id="target">found</y></root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><y id=\"target\">found</y></doc>"
    );
}

#[test]
fn selects_a_subresource_by_xml_id() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="target"/></doc>"#);
    let a = r#"<root><y xml:id="target">found</y></root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><y xml:id=\"target\">found</y></doc>"
    );
}

#[test]
fn id_based_pointers_resolve_dtd_ids_inside_the_included_resource() {
    for pointer in ["intro", "element(intro)", "xpointer(id('intro'))"] {
        let main = format!(
            r#"<!DOCTYPE doc [<!ATTLIST sec key ID #IMPLIED>]><doc {XI}><sec key="intro">outside</sec><xi:include href="a.xml" xpointer="{pointer}"/></doc>"#
        );
        let out = process(
            &main,
            &[(
                "a.xml",
                "<resource><sec key='intro'>inside</sec></resource>",
            )],
        )
        .unwrap();
        assert!(
            out.contains("<sec key=\"intro\">outside</sec><sec key=\"intro\">inside</sec>"),
            "{pointer}: {out}"
        );
    }
}

#[test]
fn id_based_pointers_do_not_treat_an_undeclared_id_attribute_as_an_id() {
    for pointer in ["target", "element(target)", "xpointer(id('target'))"] {
        for outside in ["", "<outside xml:id='target'/>"] {
            let main = format!(
                r#"<doc {XI}>{outside}<xi:include href="a.xml" xpointer="{pointer}"><xi:fallback><miss/></xi:fallback></xi:include></doc>"#
            );
            let out = process(
                &main,
                &[("a.xml", "<resource><selected id='target'/></resource>")],
            )
            .unwrap();
            assert!(out.contains("<miss></miss>"), "{pointer}: {out}");
            assert!(!out.contains("<selected"), "{pointer}: {out}");
        }
    }
}

#[test]
fn set_xml_id_overrides_included_top_level_xml_id() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" set-xml-id="new"/></doc>"#);
    let out = process(&main, &[("a.xml", r#"<a xml:id="old">v</a>"#)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a xml:id=\"new\">v</a></doc>"
    );
}

#[test]
fn set_xml_id_empty_clears_included_top_level_xml_id() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" set-xml-id=""/></doc>"#);
    let out = process(&main, &[("a.xml", r#"<a b="1" xml:id="old">v</a>"#)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a b=\"1\">v</a></doc>"
    );
}

#[test]
fn fragid_selects_subresource_when_xpointer_is_absent() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" fragid="target"/></doc>"#);
    let a = r#"<root><x xml:id="other"/><y xml:id="target">found</y></root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><y xml:id=\"target\">found</y></doc>"
    );
}

#[test]
fn xpointer_takes_precedence_over_fragid() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xp" fragid="frag"/></doc>"#);
    let a = r#"<root><x xml:id="frag">frag</x><y xml:id="xp">xpointer</y></root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><y xml:id=\"xp\">xpointer</y></doc>"
    );
}

#[test]
fn accept_and_accept_language_are_accepted() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml" accept="application/xml" accept-language="en-US"/></doc>"#
    );
    let out = process(&main, &[("a.xml", "<a/>")]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a></a></doc>"
    );
}

#[test]
fn unresolvable_xpointer_falls_back() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml" xpointer="element(/1/9)"><xi:fallback>nope</xi:fallback></xi:include></doc>"#
    );
    let a = "<root><only/></root>";
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\">nope</doc>"
    );
}

#[test]
fn preserves_included_namespaces() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml"/></doc>"#);
    let a = r#"<a:root xmlns:a="urn:a"><a:child>v</a:child></a:root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><a:root xmlns:a="urn:a"><a:child>v</a:child></a:root></doc>"#
    );
}

#[test]
fn multiple_includes_in_order() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml"/><sep/><xi:include href="b.xml"/></doc>"#);
    let out = process(&main, &[("a.xml", "<a/>"), ("b.xml", "<b/>")]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><a></a><sep></sep><b></b></doc>"
    );
}

fn process_with_fixups(main: &str, resources: &[(&str, &str)]) -> Result<String, String> {
    expand(main, resources, XIncludeOptions::with_fixups(), |_| None)
        .map(|doc| document_element_xml(&doc))
        .map_err(|error| error.to_string())
}

#[test]
fn base_fixup_adds_xml_base_to_top_level_included_elements() {
    let main = format!(r#"<doc {XI}><xi:include href="http://ex/a.xml"/></doc>"#);
    let out = process_with_fixups(&main, &[("http://ex/a.xml", "<a>hi</a>")]).unwrap();
    assert!(
        out.contains(r#"<a xml:base="http://ex/a.xml">hi</a>"#),
        "{out}"
    );
}

#[test]
fn base_fixup_alone_adds_xml_base() {
    let main = format!(r#"<doc {XI}><xi:include href="http://ex/a.xml"/></doc>"#);
    let doc = expand(
        &main,
        &[("http://ex/a.xml", "<a>hi</a>")],
        XIncludeOptions::default()
            .with_base_fixup(true)
            .with_lang_fixup(false),
        |_| None,
    )
    .unwrap();
    let out = document_element_xml(&doc);
    assert!(out.contains(r#"xml:base="http://ex/a.xml""#), "{out}");
}

#[test]
fn lang_fixup_alone_copies_xml_lang() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="target"/></doc>"#);
    let a = r#"<root xml:lang="fr"><deep xml:id="target">bonjour</deep></root>"#;
    let doc = expand(
        &main,
        &[("a.xml", a)],
        XIncludeOptions::default()
            .with_base_fixup(false)
            .with_lang_fixup(true),
        |_| None,
    )
    .unwrap();
    let out = document_element_xml(&doc);
    assert!(out.contains(r#"xml:lang="fr""#), "{out}");
}

#[test]
fn base_fixup_respects_existing_xml_base() {
    let main = format!(r#"<doc {XI}><xi:include href="http://ex/a.xml"/></doc>"#);
    // The included element already declares xml:base, so fix-up must not override it.
    let out = process_with_fixups(
        &main,
        &[("http://ex/a.xml", r#"<a xml:base="urn:keep">hi</a>"#)],
    )
    .unwrap();
    assert!(out.contains(r#"xml:base="urn:keep""#), "{out}");
    assert!(!out.contains("http://ex/a.xml"), "{out}");
}

#[test]
fn lang_fixup_preserves_inherited_language_on_xpointer_subselection() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="target"/></doc>"#);
    // <deep> inherits xml:lang="fr" from <root>; selecting it via xpointer would lose that
    // context, so language fix-up copies xml:lang onto the included element.
    let a = r#"<root xml:lang="fr"><deep xml:id="target">bonjour</deep></root>"#;
    let out = process_with_fixups(&main, &[("a.xml", a)]).unwrap();
    assert!(out.contains(r#"xml:lang="fr""#), "{out}");
}

#[test]
fn lang_fixup_copies_the_nearest_ancestor_language_onto_each_selected_element() {
    let main = format!(
        r#"<doc {XI} xml:lang="en"><xi:include href="a.xml" xpointer="xpointer(//p)"/></doc>"#
    );
    let a = r#"<root xml:lang="de"><sec xml:lang="fr"><mid><p>bonjour</p></mid></sec><p>hallo</p><p xml:lang="it">ciao</p></root>"#;
    let doc = expand(
        &main,
        &[("a.xml", a)],
        XIncludeOptions::default().with_lang_fixup(true),
        |selection| {
            Some(
                selection
                    .holder()
                    .descendants()
                    .filter(|node| node.local_name() == Some("p"))
                    .map(NodeRef::handle)
                    .collect(),
            )
        },
    )
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        format!(
            r#"<doc {XI} xml:lang="en"><p xml:lang="fr">bonjour</p><p xml:lang="de">hallo</p><p xml:lang="it">ciao</p></doc>"#
        )
    );
}

#[test]
fn fixup_attributes_are_in_the_xml_namespace() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="target"/></doc>"#);
    let doc = expand(
        &main,
        &[(
            "a.xml",
            r#"<root xml:lang="fr"><deep xml:id="target">bonjour</deep></root>"#,
        )],
        XIncludeOptions::default()
            .with_base_fixup(true)
            .with_lang_fixup(true),
        |_| None,
    )
    .unwrap();

    let included = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .map(|element| element.as_node().handle())
        .find(|&node| doc.local_name(node) == Some("deep"))
        .unwrap();
    for local in ["base", "lang"] {
        let attr = doc
            .cursor_attributes(included)
            .find(|&attr| doc.local_name(attr) == Some(local))
            .unwrap_or_else(|| panic!("missing xml:{local} fixup attribute"));
        assert_eq!(
            doc.namespace_uri(attr),
            Some("http://www.w3.org/XML/1998/namespace")
        );
    }
}

#[test]
fn xpointer_scheme_id_and_child_sequence() {
    // xpointer(id('x')/1): the first child element of the element with id 'x'.
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(id('sec')/1)"/></doc>"#);
    let a = r#"<root><sec xml:id="sec"><p>first</p><p>second</p></sec></root>"#;
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><p>first</p></doc>"
    );
}

#[test]
fn xpointer_scheme_child_sequence_absolute() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(/1/2)"/></doc>"#);
    let a = "<root><first/><second>pick</second></root>";
    let out = process(&main, &[("a.xml", a)]).unwrap();
    assert_eq!(
        out,
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><second>pick</second></doc>"
    );
}

#[test]
fn xpointer_selection_handles_full_xpath_style_expression() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
    let xpointer = |holder: NodeRef<'_, dyn Navigator>, expr: &str| {
        assert_eq!(expr, "//wanted");
        assert_eq!(holder.local_name(), Some("__xinclude__"));
        Some(
            holder
                .descendants()
                .filter(|node| node.local_name() == Some("wanted"))
                .map(NodeRef::handle)
                .collect(),
        )
    };
    let doc = expand(
        &main,
        &[("a.xml", "<root><skip/><wanted>yes</wanted></root>")],
        XIncludeOptions::default(),
        |selection| xpointer(selection.holder(), selection.expression()),
    )
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        "<doc xmlns:xi=\"http://www.w3.org/2001/XInclude\"><wanted>yes</wanted></doc>"
    );
}

#[test]
fn includes_are_resolved_in_document_order_and_repeated_resources_are_allowed() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"/><xi:include href="b.xml"/><xi:include href="a.xml"/></doc>"#
    );
    let seen = RefCell::new(Vec::new());
    let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
    let resolver = |href: &str| {
        seen.borrow_mut().push(href.to_string());
        Some(format!("<{}/>", href.as_bytes()[0] as char))
    };
    answer_requests(doc.xinclude_session(&XIncludeOptions::default()), resolver).unwrap();
    assert_eq!(&*seen.borrow(), &["a.xml", "b.xml", "a.xml"]);
    assert_eq!(
        doc.resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap()
        )
        .unwrap()
        .to_xml_string()
        .unwrap(),
        format!(r"<doc {XI}><a></a><b></b><a></a></doc>")
    );
    assert_eq!(
        process(&main, &[("a.xml", "<a/>"), ("b.xml", "<b/>")]).unwrap(),
        format!(r"<doc {XI}><a></a><b></b><a></a></doc>")
    );
}

#[test]
fn attribute_copy_rules_handle_local_foreign_and_xml_attrs() {
    let main = format!(
        r#"<doc {XI}>
             <xi:include href="a.xml"
               xmlns:lx="http://www.w3.org/2001/XInclude/local-attributes"
               xmlns:f="urn:f"
               lx:local="local-value"
               f:foreign="foreign-value"
               xml:lang="de"/>
           </doc>"#
    );
    let doc = expand(
        &main,
        &[("a.xml", "<included/>")],
        XIncludeOptions::default(),
        |_| None,
    )
    .unwrap();
    let included = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .map(|element| element.as_node().handle())
        .find(|&node| doc.local_name(node) == Some("included"))
        .unwrap();
    assert_eq!(
        doc.resolve(included)
            .unwrap()
            .as_element()
            .unwrap()
            .attribute("local")
            .as_deref(),
        Some("local-value")
    );
    let foreign = doc
        .cursor_attributes(included)
        .find(|&a| doc.local_name(a) == Some("foreign"))
        .unwrap();
    assert_eq!(doc.namespace_uri(foreign), Some("urn:f"));
    assert_eq!(doc.node_text(foreign).as_deref(), Some("foreign-value"));
    assert_eq!(doc.attribute_count(included), 2);
    assert!(
        doc.cursor_attributes(included)
            .all(|a| doc.namespace_uri(a) != Some("http://www.w3.org/XML/1998/namespace"))
    );
}

#[test]
fn reports_validation_and_parse_errors_without_fallback() {
    for main in [
        format!(r#"<doc {XI}><xi:include parse="xml"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.txt" parse="text" set-xml-id="bad"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" accept="é"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" accept-language="é"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.bin" parse="application/octet-stream"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="bad:scheme"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="element(/0)"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(id(sec)"/></doc>"#),
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(id(sec))"/></doc>"#),
    ] {
        let err = expand(
            &main,
            &[
                ("a.txt", "text"),
                ("a.bin", "bytes"),
                ("a.xml", r#"<root><sec id="sec"><p/></sec></root>"#),
            ],
            XIncludeOptions::default(),
            |_| None,
        )
        .unwrap_err();
        assert!(err.is_xinclude(), "{err}");
    }
}

#[test]
fn parse_media_types_and_existing_fixup_attrs() {
    let main = format!(
        r#"<doc {XI}>
             <xi:include href="svg" parse="image/svg+xml; charset=utf-8"/>
             <xi:include href="txt" parse="text/plain; charset=utf-8"/>
             <xi:include href="nested" xpointer="target"/>
           </doc>"#
    );
    let out = process_with_fixups(
        &main,
        &[
            ("svg", "<svg/>"),
            ("txt", "plain"),
            (
                "nested",
                r#"<root xml:lang="en"><target xml:id="target" xml:base="keep" xml:lang="fr"/></root>"#,
            ),
        ],
    )
    .unwrap();
    assert!(out.contains("<svg"));
    assert!(out.contains("plain"));
    assert!(out.contains(r#"xml:base="keep""#));
    assert!(out.contains(r#"xml:lang="fr""#));
}

#[test]
fn recurses_through_normal_elements_and_xml_parse_failures_error() {
    let main = format!(r#"<doc {XI}><wrapper><xi:include href="a.xml"/></wrapper></doc>"#);
    let out = process(&main, &[("a.xml", "<a/>")]).unwrap();
    assert!(out.contains("<wrapper><a></a></wrapper>"), "{out}");

    let err = process(
        &format!(r#"<doc {XI}><xi:include href="bad.xml"/></doc>"#),
        &[("bad.xml", "<broken>")],
    )
    .unwrap_err();
    assert!(
        err.contains("XInclude") || err.contains("unexpected end"),
        "{err}"
    );
}

#[test]
fn xpointer_edge_cases_and_non_element_fixup_selection() {
    let main = format!(
        r#"<doc {XI}>
             <outside xml:id="target"/>
             <xi:include href="a.xml" xpointer="target"/>
             <xi:include href="a.xml" xpointer="element(sec/1)"/>
             <xi:include href="a.xml" xpointer="element()"><xi:fallback>empty</xi:fallback></xi:include>
             <xi:include href="mixed.xml" xpointer="xpointer(//text())"/>
           </doc>"#
    );
    let xpointer = |holder: NodeRef<'_, dyn Navigator>, expr: &str| {
        assert_eq!(expr, "//text()");
        Some(
            holder
                .descendants()
                .filter(|node| node.kind() == NodeKind::Text)
                .map(NodeRef::handle)
                .collect(),
        )
    };
    let doc = expand(
        &main,
        &[
            (
                "a.xml",
                r#"<root><sec xml:id="sec"><p>one</p></sec><inside xml:id="target">in</inside></root>"#,
            ),
            ("mixed.xml", "<mixed>lead<a/></mixed>"),
        ],
        XIncludeOptions::with_fixups(),
        |selection| xpointer(selection.holder(), selection.expression()),
    )
    .unwrap();
    let out = document_element_xml(&doc);
    assert!(out.contains("<inside xml:id=\"target\""), "{out}");
    assert!(out.contains("<p xml:base=\"a.xml\">one</p>"), "{out}");
    assert!(out.contains("empty"), "{out}");
    assert!(out.contains("lead"), "{out}");
}

/// A depth-budget failure raised *below* the top level must stay fatal all the way out.
///
/// Every level carries an `xi:fallback`; the level-64 refusal must retain its `Fatal`
/// classification through the recursive return path instead of being absorbed as a fallback.
#[test]
fn nested_depth_budget_exhaustion_is_fatal_and_bypasses_every_fallback() {
    let mut resources: Vec<(String, String)> = Vec::new();
    for level in 0..80 {
        resources.push((
            format!("d{level}.xml"),
            format!(
                r#"<lvl{level} {XI}><xi:include href="d{next}.xml"><xi:fallback><stop/></xi:fallback></xi:include></lvl{level}>"#,
                next = level + 1
            ),
        ));
    }
    resources.push(("d80.xml".to_string(), "<leaf/>".to_string()));
    let borrowed: Vec<(&str, &str)> = resources
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    let main = format!(
        r#"<doc {XI}><xi:include href="d0.xml"><xi:fallback><stop/></xi:fallback></xi:include></doc>"#
    );
    let err = process(&main, &borrowed).unwrap_err();
    assert!(
        err.contains("too deep"),
        "nested depth-budget refusal must surface as a fatal error, got: {err}"
    );
}

#[test]
fn nesting_limit_admits_exactly_64_nested_inclusions() {
    for (levels, admitted) in [(64, true), (65, false)] {
        let resources: Vec<(String, String)> = (1..=levels)
            .map(|level| {
                let body = if level == levels {
                    "<leaf/>".to_string()
                } else {
                    format!(r#"<lvl {XI}><xi:include href="d{}.xml"/></lvl>"#, level + 1)
                };
                (format!("d{level}.xml"), body)
            })
            .collect();
        let borrowed: Vec<(&str, &str)> = resources
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let main = format!(r#"<doc {XI}><xi:include href="d1.xml"/></doc>"#);
        match process(&main, &borrowed) {
            Ok(xml) => {
                assert!(admitted, "{levels} nested inclusions must be refused");
                assert!(
                    xml.contains("<leaf") && !xml.contains("xi:include"),
                    "{xml}"
                );
            }
            Err(err) => {
                assert!(!admitted, "{levels} nested inclusions must load: {err}");
                assert!(err.contains("XInclude nesting is too deep"), "{err}");
            }
        }
    }
}

#[test]
fn size_budget_admits_exactly_16_mib_of_resource_content() {
    let main = format!(r#"<doc {XI}><xi:include href="big.txt" parse="text"/></doc>"#);
    let limit = 16 * 1024 * 1024;
    let text = "a".repeat(limit);
    let xml = process(&main, &[("big.txt", &text)]).unwrap();
    assert!(xml.contains(&text));
    let err = process(&main, &[("big.txt", &"a".repeat(limit + 1))]).unwrap_err();
    assert!(err.contains("size budget exceeded"), "{err}");
}

#[test]
fn inclusion_borrows_native_and_erased_navigators() {
    fn include(doc: &(impl Navigator + ?Sized)) {
        let mut target =
            parse("<r xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='part'/></r>");
        let mut session = target.xinclude_session(&XIncludeOptions::default());
        session.next().unwrap().unwrap().provide(doc).unwrap();
        session.finish().unwrap();
        assert_eq!(
            target
                .document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "part"
        );
        assert_eq!(doc.document_element().unwrap().local_name(), "part");
    }
    let doc = parse("<part>retained</part>");
    include(&doc);
    include(&doc as &dyn Navigator);
    #[cfg(feature = "readonly-dom")]
    include(&ReadOnlyDocument::from_document(&doc).unwrap());
}

/// Expands `main` during the load, answering the only resource request with `resource`.
fn load_expanding(main: &str, resource: &str) -> exemel::Result<String> {
    expand_once(
        true,
        main,
        None,
        &HashMap::new(),
        XIncludeOptions::default(),
        false,
        &mut |request| request.provide_xml(resource),
    )
    .1
    .map(|doc| document_element_xml(&doc))
}

#[test]
fn copied_attributes_rebind_a_prefix_that_the_resource_uses_differently() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xmlns:p="urn:x" p:c="v"/></doc>"#);
    let doc = format!("<doc {XI}>");
    for (resource, expected) in [
        (
            r#"<a xmlns:p="urn:other" xmlns:q="urn:x"/>"#,
            r#"<a xmlns:p="urn:other" xmlns:q="urn:x" q:c="v"></a>"#,
        ),
        (
            r#"<a xmlns:p="urn:other" xmlns:ns0="urn:y"/>"#,
            r#"<a xmlns:p="urn:other" xmlns:ns0="urn:y" xmlns:ns1="urn:x" ns1:c="v"></a>"#,
        ),
        (
            r#"<a xmlns:p="urn:x"/>"#,
            r#"<a xmlns:p="urn:x" p:c="v"></a>"#,
        ),
    ] {
        assert_eq!(
            load_expanding(&main, resource).unwrap(),
            format!("{doc}{expected}</doc>"),
            "{resource}"
        );
    }
    let generated = (0..64).fold(String::new(), |mut generated, n| {
        write!(generated, r#" xmlns:ns{n}="urn:g{n}""#).unwrap();
        generated
    });
    let error =
        load_expanding(&main, &format!(r#"<a xmlns:p="urn:other"{generated}/>"#)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("XInclude attribute namespace prefixes are exhausted"),
        "{error}"
    );
}

#[test]
fn included_elements_leave_a_default_namespace_of_the_include_context() {
    let main = format!(r#"<doc xmlns="urn:d" {XI}><xi:include href="a.xml"/></doc>"#);
    for (resource, expected) in [
        (r"<part/>", r#"<part xmlns=""></part>"#),
        (
            r#"<a xmlns:p="urn:p"/>"#,
            r#"<a xmlns:p="urn:p" xmlns=""></a>"#,
        ),
        (r#"<b xmlns="urn:b"/>"#, r#"<b xmlns="urn:b"></b>"#),
    ] {
        let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
            request.provide_xml(resource)
        })
        .unwrap();
        let serialized = document_element_xml(&doc);
        assert_eq!(
            serialized,
            format!(r#"<doc xmlns="urn:d" {XI}>{expected}</doc>"#)
        );
        let reparsed = Document::parse(StringEventReader::from_str(&serialized)).unwrap();
        let child = reparsed
            .document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap();
        if resource.contains("urn:b") {
            assert_eq!(child.namespace_uri(), Some("urn:b"));
        } else {
            assert_eq!(child.namespace_uri(), None);
        }
    }
}

#[test]
fn nested_and_xpointer_inclusions_preserve_default_namespace_boundaries() {
    let main = format!(r#"<root xmlns="urn:outer" {XI}><xi:include href="a.xml"/></root>"#);
    let a = format!(r#"<a {XI}><xi:include href="b.xml"/></a>"#);
    let b = "<b/>";
    let doc = expand_answering(
        &main,
        None,
        &[],
        XIncludeOptions::default(),
        |request| match request.href() {
            "a.xml" => request.provide_xml(&a),
            "b.xml" => request.provide_xml(b),
            other => panic!("unexpected href {other}"),
        },
    )
    .unwrap();
    let xml = document_element_xml(&doc);
    let reparsed = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let elem_a = reparsed
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let elem_b = elem_a.as_node().child_elements().next().unwrap();
    assert_eq!(elem_a.namespace_uri(), None);
    assert_eq!(elem_b.namespace_uri(), None);

    // XPointer selecting an element inside a non-empty default namespace must keep that namespace.
    let xp_main = format!(
        r#"<root xmlns="urn:outer" {XI}><xi:include href="part.xml" xpointer="element(/1/1)"/></root>"#
    );
    let xp_part = r#"<wrap xmlns="urn:part"><leaf/></wrap>"#;
    let xp_doc = expand_answering(&xp_main, None, &[], XIncludeOptions::default(), |request| {
        request.provide_xml(xp_part)
    })
    .unwrap();
    let xp_xml = document_element_xml(&xp_doc);
    let xp_reparsed = Document::parse(StringEventReader::from_str(&xp_xml)).unwrap();
    let leaf = xp_reparsed
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(leaf.local_name(), "leaf");
    assert_eq!(leaf.namespace_uri(), Some("urn:part"));
}

#[test]
fn xinclude_cycle_detection_normalizes_uri_aliases() {
    let cases = [
        (
            "https://example.test/dir/a.xml",
            "HTTPS://EXAMPLE.TEST/dir/a.xml",
        ),
        (
            "https://example.test/dir/a.xml",
            "https://example.test/dir/%61.xml",
        ),
        (
            "https://example.test/dir/a.xml",
            "https://example.test/dir/sub/%2e%2e/a.xml",
        ),
        (
            "https://example.test/dir/a.xml",
            "https://example.test/dir/sub/../a.xml",
        ),
        ("a.xml", "sub/%2e%2e/a.xml"),
    ];
    for (first_href, alias_href) in cases {
        let main = format!(r#"<root {XI}><xi:include href="{first_href}"/></root>"#);
        let loop_doc = format!(r#"<part {XI}><xi:include href="{alias_href}"/></part>"#);
        let error = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
            request.provide_xml(&loop_doc)
        })
        .unwrap_err();
        assert!(
            error.to_string().contains("loop"),
            "expected loop error for {first_href} -> {alias_href}, got {error}"
        );
    }
}

#[test]
fn abandoned_or_failed_xinclude_sessions_detach_synthetic_holders() {
    let options = XIncludeOptions::default();

    // 1. Early drop during chunked XML input.
    let xml_src = format!(
        r#"<root {XI}><xi:include href="a.xml"><xi:fallback><ok/></xi:fallback></xi:include></root>"#
    );
    let mut doc = Document::parse(StringEventReader::from_str(&xml_src)).unwrap();
    let mut session = doc.xinclude_session(&options);
    let request = session.next().unwrap().unwrap();
    request.push_xml("<part>").unwrap();
    drop(session);
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("__xinclude__"), "leaked holder in {out}");
    assert!(
        out.contains("<xi:fallback><ok></ok></xi:fallback>"),
        "{out}"
    );

    // 2. Early drop during chunked text input.
    let text_src = format!(r#"<root {XI}><xi:include href="a.txt" parse="text"/></root>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&text_src)).unwrap();
    let mut session = doc.xinclude_session(&options);
    let request = session.next().unwrap().unwrap();
    request.push_text("hello ").unwrap();
    drop(session);
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("__xinclude__"), "leaked holder in {out}");

    // 3. Failure in push_text (disallowed NUL character).
    let mut doc = Document::parse(StringEventReader::from_str(&text_src)).unwrap();
    let mut session = doc.xinclude_session(&options);
    let request = session.next().unwrap().unwrap();
    request.push_text("hello ").unwrap();
    let next = session.next().unwrap().unwrap();
    next.provide_text("\0bad").unwrap_err();
    drop(session);
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("__xinclude__"), "leaked holder in {out}");

    // 4. Unanswered XPointer selection request dropped before completion.
    let xp_src =
        format!(r#"<root {XI}><xi:include href="a.xml" xpointer="xpointer(//item)"/></root>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&xp_src)).unwrap();
    let mut session = doc.xinclude_session(&options);
    let request = session.next().unwrap().unwrap();
    request.provide_xml("<wrap><item/></wrap>").unwrap();
    let selection_request = session.next().unwrap().unwrap();
    assert!(selection_request.selection().is_some());
    drop(selection_request);
    drop(session);
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("__xinclude__"), "leaked holder in {out}");

    // 5. Document-level finish_xml failure (empty selection in strict mode).
    let doc_level_empty =
        format!(r#"<xi:include {XI} href="a.xml" xpointer="xpointer(//missing)"/>"#);
    let mut doc = Document::parse(StringEventReader::from_str(&doc_level_empty)).unwrap();
    {
        let mut session = doc.xinclude_session(&options);
        let request = session.next().unwrap().unwrap();
        request.provide_xml("<wrap/>").unwrap();
        let sel = session.next().unwrap().unwrap();
        let _ = sel.provide_selection(Vec::new());
    }
    let out = doc.to_xml_string().unwrap();
    assert!(!out.contains("__xinclude__"), "leaked holder in {out}");
}

#[test]
fn include_children_other_than_fallback_are_ignored() {
    let main = format!(
        r#"<doc {XI}><xi:include href="a.xml"><!--note--><x:meta xmlns:x="urn:x"><inner/></x:meta> <xi:fallback>f</xi:fallback></xi:include></doc>"#
    );
    for (resource, expected) in [(Some("<a/>"), "<a></a>"), (None, "f")] {
        let doc =
            expand_answering(
                &main,
                None,
                &[],
                XIncludeOptions::default(),
                |request| match resource {
                    Some(xml) => request.provide_xml(xml),
                    None => request.unavailable(),
                },
            )
            .unwrap();
        assert_eq!(
            document_element_xml(&doc),
            format!("<doc {XI}>{expected}</doc>")
        );
    }
}

#[test]
fn load_time_selection_rejects_nodes_that_cannot_be_included() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
    let foreign = parse("<foreign/>");
    for (invalid, message) in [
        ("foreign", "invalid retained node handle"),
        ("document", "must contain child-list nodes"),
        ("attribute", "must contain child-list nodes"),
        ("holder", "outside the included resource"),
    ] {
        let (log, result) = expand_once(
            true,
            &main,
            None,
            &HashMap::new(),
            XIncludeOptions::default(),
            false,
            &mut |request| {
                if request.selection().is_none() {
                    return request.provide_xml("<root a='value'><wanted/></root>");
                }
                answer_selection(request, |holder, _| {
                    let root = holder.first_child().unwrap().as_element().unwrap();
                    let node = match invalid {
                        "foreign" => foreign.root_handle().as_node(),
                        "document" => holder.parent().unwrap().handle(),
                        "attribute" => root.attributes().next().unwrap().as_node().handle(),
                        "holder" => holder.handle(),
                        _ => unreachable!(),
                    };
                    Some(vec![node])
                })
            },
        );
        assert_eq!(log.len(), 2, "{invalid}: {log:?}");
        let error = result.unwrap_err();
        assert!(error.to_string().contains(message), "{invalid}: {error}");
    }
}

#[test]
fn an_unavailable_selection_reports_the_xpointer_child_step_error() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(id('x')/abc)"/></doc>"#);
    let error = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        if request.selection().is_some() {
            request.unavailable()
        } else {
            request.provide_xml(r#"<root xml:id="x"><a/></root>"#)
        }
    })
    .unwrap_err();
    assert!(
        error.to_string().contains("invalid xpointer child number"),
        "{error}"
    );
}

#[test]
fn overlapping_selections_move_a_selected_descendant_out_of_its_selected_ancestor() {
    let main = format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//x)"/></doc>"#);
    let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
        if request.selection().is_none() {
            return request
                .provide_xml("<root><outer><inner><leaf/></inner><after/></outer></root>");
        }
        answer_selection(request, |holder, _| {
            Some(
                holder
                    .descendants()
                    .filter(|node| matches!(node.local_name(), Some("outer" | "inner")))
                    .map(NodeRef::handle)
                    .collect(),
            )
        })
    })
    .unwrap();
    assert_eq!(
        document_element_xml(&doc),
        format!("<doc {XI}><outer><after></after></outer><inner><leaf></leaf></inner></doc>")
    );
}

#[test]
fn a_held_selection_request_blocks_session_configuration() {
    let main =
        format!(r#"<doc {XI}><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#);
    let mut doc = parse(&main);
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    session
        .next()
        .unwrap()
        .unwrap()
        .provide_xml("<root><wanted>yes</wanted></root>")
        .unwrap();
    let request = session.next().unwrap().unwrap();
    assert!(request.selection().is_some());
    let error = session.set_base_uri("https://example.test/").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("XInclude operation is already running"),
        "{error}"
    );
    answer_selection(request, |holder, _| {
        Some(
            holder
                .descendants()
                .filter(|node| node.local_name() == Some("wanted"))
                .map(NodeRef::handle)
                .collect(),
        )
    })
    .unwrap();
    session.finish().unwrap();
    assert_eq!(doc.root().as_node().string_value(), "yes");
}

struct ScriptedReader<I>(I);

impl<I: Iterator<Item = XmlEvent<'static, 'static>>> EventReader<'static> for ScriptedReader<I> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.0.next().map(Ok)
    }
}

#[test]
fn included_event_origins_survive_selection_and_splicing() {
    let source = "https://example.test/entity.xml";
    for pointer in ["", r#" xpointer="element(/1/1)""#] {
        let main = format!(r#"<doc {XI}><xi:include href="a.xml"{pointer}/></doc>"#);
        let doc = expand_answering(&main, None, &[], XIncludeOptions::default(), |request| {
            let events = vec![
                XmlEvent::new(EventKind::StartDocument { declaration: None }),
                XmlEvent::start_element(XmlName::new("root")),
                XmlEvent::text("text"),
                XmlEvent::new(EventKind::ProcessingInstruction {
                    target: "target",
                    data: "data",
                }),
                XmlEvent::start_element(XmlName::new("wanted")),
                XmlEvent::end_element(XmlName::new("wanted")),
                XmlEvent::end_element(XmlName::new("root")),
                XmlEvent::new(EventKind::EndDocument),
            ]
            .into_iter()
            .map(|event| event.with_origin(Some(EventOrigin::new(source))));
            request.provide_events(&mut ScriptedReader(events))
        })
        .unwrap();
        let mut origins = Vec::new();
        let mut events = doc.events();
        while let Some(event) = events.next_event() {
            let event = event.unwrap();
            if let EventKind::StartElement { name, .. } = event.kind() {
                origins.push((
                    name.local.to_string(),
                    event
                        .event_origin()
                        .map(|origin| origin.base_uri().to_string()),
                ));
            }
        }
        let wanted = ("wanted".to_string(), Some(source.to_string()));
        if pointer.is_empty() {
            assert_eq!(
                origins,
                [
                    ("doc".to_string(), None),
                    ("root".to_string(), Some(source.to_string())),
                    wanted
                ]
            );
        } else {
            assert_eq!(origins, [("doc".to_string(), None), wanted]);
        }
    }
}
