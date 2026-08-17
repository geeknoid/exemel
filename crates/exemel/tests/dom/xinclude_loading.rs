//! Inclusion loading is a post-validation phase for both stores and input protocols.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use exemel::dom::Navigator;
use exemel::dom::{
    DocumentFilter, DocumentOptions, IncludeParseMode, IncludeRequest, ParserItem, XIncludeOptions,
};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::{
    Error, Position,
    model::{EventKind, XmlEvent},
};
use std::future::poll_fn;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

const MAIN: &str =
    r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"/></r>"#;
const FALLBACK: &str = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml"><xi:fallback><backup/></xi:fallback></xi:include></r>"#;

fn options() -> DocumentOptions {
    DocumentOptions::default().with_xinclude(XIncludeOptions::with_fixups())
}

fn include<D>(item: Option<exemel::Result<ParserItem<'_, D>>>) -> IncludeRequest<'static> {
    match item.unwrap().unwrap() {
        ParserItem::Include(request) => request,
        _ => panic!("expected an inclusion request"),
    }
}

fn next_include<D>(
    item: Option<exemel::Result<ParserItem<'_, D>>>,
) -> exemel::Result<IncludeRequest<'static>> {
    item.unwrap().map(|item| match item {
        ParserItem::Include(request) => request,
        _ => panic!("expected an inclusion request"),
    })
}

/// Answer the first `parse` request of `next` with a partial chunk, then answer its continuation
/// with a chunk of the other mode, and return the error that rejects it and ends the load.
fn other_mode_error(
    parse: &str,
    next: &mut dyn FnMut() -> exemel::Result<IncludeRequest<'static>>,
) -> Error {
    let first = next().unwrap();
    if parse == "xml" {
        first.push_xml("<lo").unwrap();
    } else {
        first.push_text("ab").unwrap();
    }
    let request = next().unwrap();
    assert!(request.is_continuation());
    let error = if parse == "xml" {
        request.push_text("cd")
    } else {
        request.push_xml("<wrong/>")
    }
    .unwrap_err();
    assert_eq!(next().unwrap_err(), error);
    error
}

fn complete<D>(item: Option<exemel::Result<ParserItem<'_, D>>>) -> D {
    match item.unwrap().unwrap() {
        ParserItem::Complete(document) => document,
        _ => panic!("expected the final document"),
    }
}

fn owned_item<D>(item: ParserItem<'_, D>) -> ParserItem<'static, D> {
    match item {
        ParserItem::Include(request) => ParserItem::Include(request),
        ParserItem::Complete(doc) => ParserItem::Complete(doc),
        ParserItem::Resource(_) => panic!("finalization fixture has no external DTD"),
        _ => panic!("unexpected future API variant"),
    }
}

/// A resource of about 1 KiB whose nested entities expand to 1 MiB of text.
pub(super) fn mebibyte_expanding_resource() -> String {
    let refs = |name: &str| format!("&{name};").repeat(32);
    format!(
        "<!DOCTYPE r [<!ENTITY a '{}'><!ENTITY b '{}'><!ENTITY c '{}'><!ENTITY d '{}'>]><r>&d;</r>",
        "x".repeat(32),
        refs("a"),
        refs("b"),
        refs("c"),
    )
}

/// Answers a chain of `levels` nested inclusions whose innermost resource is a leaf.
fn answer_chain<D>(
    levels: usize,
    next: &mut dyn FnMut() -> Option<exemel::Result<ParserItem<'static, D>>>,
) -> exemel::Result<D> {
    for level in 1..=levels {
        let ParserItem::Include(request) = next().unwrap()? else {
            panic!("expected inclusion {level} of {levels}");
        };
        let xml = if level == levels {
            String::from("<leaf/>")
        } else {
            format!(
                r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="nested-{level}.xml"/></r>"#
            )
        };
        if let Err(error) = request.provide_xml(xml) {
            assert!(matches!(next(), Some(Err(reported)) if reported == error));
            return Err(error);
        }
    }
    Ok(complete(next()))
}

struct WakeOnce(AtomicBool);
impl Wake for WakeOnce {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

macro_rules! loading_contracts {
    ($module:ident, $doc:ident, $bytes:ident, $events:ident, $items:ident) => {
        mod $module {
            use super::*;
            use exemel::dom::{
                $doc as Doc, $bytes as Bytes, $events as Events, $items as Items,
            };

            fn start(xml: &str, options: &DocumentOptions) -> Items<'static, [u8; 0]> {
                let mut parser = Bytes::with_options(options).unwrap();
                for chunk in xml.as_bytes().chunks(7) {
                    let mut push = parser.push(chunk).unwrap();
                    assert!(push.next_item().is_none(), "inclusions must wait for finish");
                }
                parser.finish().unwrap()
            }

            fn event_finish(xml: &str, options: &DocumentOptions) -> exemel::dom::DocumentFinish<Doc> {
                let mut parser = Events::with_options(options).unwrap();
                let mut reader = StringEventReader::from_str(xml);
                while let Some(event) = reader.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                parser.finish().unwrap()
            }

            #[test]
            fn default_is_lossless_and_enabled_expands_after_parsing() {
                assert!(DocumentOptions::default().xinclude().is_none());
                assert_eq!(options().xinclude(), Some(XIncludeOptions::with_fixups()));
                let expected = Doc::parse(exemel::stream::adapters::StringEventReader::from_str(&MAIN)).unwrap().to_xml_string().unwrap();
                for events in [false, true] {
                    let doc = if events {
                        complete(event_finish(MAIN, &DocumentOptions::default()).next_item())
                    } else {
                        complete(start(MAIN, &DocumentOptions::default()).next_item())
                    };
                    assert_eq!(doc.to_xml_string().unwrap(), expected);
                }
                let mut bytes = start(MAIN, &options());
                let request = include(bytes.next_item());
                assert_eq!(request.href(), "a.xml");
                assert_eq!(request.parse_mode(), IncludeParseMode::Xml);
                request.provide_xml("<loaded>yes</loaded>").unwrap();
                let doc = complete(bytes.next_item());
                assert_eq!(doc.root().as_node().string_value(), "yes");
                assert!(!doc.to_xml_string().unwrap().contains("xi:include"));
                assert!(bytes.next_item().is_none());

                let mut events = event_finish(MAIN, &options());
                let request = include(events.next_item());
                request.provide(&Doc::parse(exemel::stream::adapters::StringEventReader::from_str("<loaded>events</loaded>")).unwrap()).unwrap();
                let doc = complete(events.next_item());
                assert_eq!(doc.root().as_node().string_value(), "events");
                assert!(events.next_item().is_none());
            }

            #[test]
            fn main_errors_precede_requests_even_after_a_complete_root() {
                let mut parser = Bytes::with_options(&options()).unwrap();
                assert!(parser.push(MAIN).unwrap().next_item().is_none());
                let error = parser.push("<another/>").unwrap().next_item().unwrap().unwrap_err();
                assert_eq!(parser.finish().unwrap_err(), error);

                let mut parser = Bytes::with_options(&options()).unwrap();
                let unfinished = MAIN.strip_suffix("</r>").unwrap();
                assert!(parser.push(unfinished).unwrap().next_item().is_none());
                let mut finalization = parser.finish().unwrap();
                assert!(finalization.next_item().unwrap().is_err());
                assert!(finalization.next_item().is_none());

                let mut parser = Events::with_options(&options()).unwrap();
                let mut reader = StringEventReader::from_str(MAIN);
                while let Some(event) = reader.next_event() {
                    let event = event.unwrap();
                    if matches!(event.kind(), EventKind::EndDocument) {
                        break;
                    }
                    parser.push(&event).unwrap();
                }
                assert!(parser.finish().is_err());
                parser_event_after_end_is_invalid();
            }

            fn parser_event_after_end_is_invalid() {
                let mut parser = Events::with_options(&options()).unwrap();
                let mut reader = StringEventReader::from_str(MAIN);
                while let Some(event) = reader.next_event() {
                    parser.push(&event.unwrap()).unwrap();
                }
                let error = parser.push(&XmlEvent::new(EventKind::EndDocument)).unwrap_err();
                assert_eq!(parser.finish().unwrap_err(), error);
            }

            #[test]
            fn nested_chunks_keep_source_redirect_and_request_metadata() {
                let mut finalization = start(MAIN, &options());
                finalization.set_base_uri("https://example.test/source/main.xml").unwrap();
                let mut request = include(finalization.next_item());
                assert_eq!(request.location(), "https://example.test/source/a.xml");
                request.set_resource_uri("https://cdn.test/redirect/outer.xml").unwrap();
                request.push_xml("<outer xmlns:xi='http://www.w3.org/2001/XInclude'>").unwrap();
                let request = include(finalization.next_item());
                assert!(request.is_continuation());
                request.provide_xml("<xi:include href='child.txt' parse='text' accept='text/plain' accept-language='en'/></outer>").unwrap();
                let request = include(finalization.next_item());
                assert!(!request.is_continuation());
                assert_eq!(request.parse_mode(), IncludeParseMode::Text);
                assert_eq!(request.location(), "https://cdn.test/redirect/child.txt");
                assert_eq!(request.accept(), Some("text/plain"));
                assert_eq!(request.accept_language(), Some("en"));
                request.push_text("é &").unwrap();
                let request = include(finalization.next_item());
                assert!(request.is_continuation());
                request.provide_text(" text").unwrap();
                let doc = complete(finalization.next_item());
                assert_eq!(doc.base_uri(), Some("https://example.test/source/main.xml"));
                assert_eq!(doc.root().as_node().string_value(), "é & text");
                assert!(doc.to_xml_string().unwrap().contains("https://cdn.test/redirect/outer.xml"));
            }

            #[test]
            fn event_finalization_supports_chunks_and_resource_events() {
                let mut finalization = event_finish(MAIN, &options());
                finalization.set_base_uri("https://example.test/main.xml").unwrap();
                let request = include(finalization.next_item());
                assert_eq!(request.location(), "https://example.test/a.xml");
                let mut reader = StringEventReader::from_str(
                    "<outer xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='text' parse='text'/></outer>",
                );
                request.provide_events(&mut reader).unwrap();
                include(finalization.next_item()).push_text("part").unwrap();
                include(finalization.next_item()).provide_text(" two").unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value(), "part two");
            }

            #[test]
            fn requests_survive_a_genuine_pending_await() {
                let mut finalization = start(MAIN, &options());
                let request = include(finalization.next_item());
                let mut yielded = false;
                let mut future = Box::pin(async move {
                    poll_fn(|cx| {
                        if yielded {
                            Poll::Ready(())
                        } else {
                            yielded = true;
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                    }).await;
                    request.provide_xml("<awaited/>")
                });
                let wake = Arc::new(WakeOnce(AtomicBool::new(false)));
                let waker = Waker::from(Arc::clone(&wake));
                let mut context = Context::from_waker(&waker);
                assert!(future.as_mut().poll(&mut context).is_pending());
                assert!(wake.0.load(Ordering::Relaxed));
                assert!(matches!(future.as_mut().poll(&mut context), Poll::Ready(Ok(()))));
                let doc = complete(finalization.next_item());
                assert!(doc.to_xml_string().unwrap().contains("<awaited"));
            }

            #[test]
            fn unavailability_and_malformed_resources_use_fallback_but_loader_errors_do_not() {
                for malformed in [false, true] {
                    let mut finalization = start(FALLBACK, &options());
                    let request = include(finalization.next_item());
                    if malformed {
                        request.provide_xml("<broken>").unwrap();
                    } else {
                        request.unavailable().unwrap();
                    }
                    assert!(complete(finalization.next_item()).to_xml_string().unwrap().contains("<backup"));
                }
                for capacity in [false, true] {
                    let original = if capacity {
                        Error::capacity_exceeded(Position::START).with_context("loader capacity")
                    } else {
                        Error::invalid_state(Position::START).with_context("loader denied request")
                    };
                    let mut finalization = start(FALLBACK, &options());
                    assert_eq!(include(finalization.next_item()).fail(original.clone()).unwrap_err(), original);
                    assert_eq!(finalization.failure(), Some(&original));
                    assert_eq!(finalization.next_item().unwrap().unwrap_err(), original);
                    assert_eq!(finalization.failure(), Some(&original));
                    assert!(finalization.next_item().is_none());

                    let mut finalization = event_finish(FALLBACK, &options());
                    assert_eq!(include(finalization.next_item()).fail(original.clone()).unwrap_err(), original);
                    assert_eq!(finalization.failure(), Some(&original));
                    assert_eq!(finalization.next_item().unwrap().unwrap_err(), original);
                    assert_eq!(finalization.failure(), Some(&original));
                    assert!(finalization.next_item().is_none());
                }
            }

            #[test]
            fn event_fallback_can_load_nested_resources() {
                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="missing"><xi:fallback><xi:include href="backup.xml"/></xi:fallback></xi:include></r>"#;
                let mut finalization = event_finish(xml, &options());
                include(finalization.next_item()).unavailable().unwrap();
                let request = include(finalization.next_item());
                assert_eq!(request.href(), "backup.xml");
                request.push_xml("<backup>").unwrap();
                include(finalization.next_item()).provide_xml("loaded</backup>").unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value(), "loaded");

                let mut finalization = event_finish(MAIN, &options());
                let error = include(finalization.next_item()).unavailable().unwrap_err();
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
                assert_eq!(finalization.failure(), Some(&error));
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn abandoned_requests_and_dropped_operations_are_cancelled() {
                let mut finalization = start(MAIN, &options());
                let request = include(finalization.next_item());
                drop(finalization);
                assert!(request.provide_xml("<too-late/>").is_err());
                let mut finalization = event_finish(MAIN, &options());
                let request = include(finalization.next_item());
                drop(finalization);
                assert!(request.unavailable().is_err());

                let mut finalization = start(MAIN, &options());
                let request = include(finalization.next_item());
                let original = finalization.next_item().unwrap().unwrap_err();
                assert!(request.provide_xml("<too-late/>").is_err());
                assert_eq!(finalization.failure(), Some(&original));
                assert!(finalization.next_item().is_none());
                let mut finalization = event_finish(MAIN, &options());
                drop(include(finalization.next_item()));
                let original = finalization.next_item().unwrap().unwrap_err();
                assert_eq!(finalization.failure(), Some(&original));
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn filtering_includes_content_xml_space_and_main_dtd_metadata() {
                let xml = r#"<?xml version="1.0"?><!DOCTYPE r [<!ATTLIST r ident ID #REQUIRED><!ENTITY word "main"><!NOTATION bin SYSTEM "bin"><!ENTITY image SYSTEM "image.bin" NDATA bin>]><r ident="root-id" xmlns:xi="http://www.w3.org/2001/XInclude"> <!--main--><?main pi?>&word;<xi:include href="a.xml"/></r>"#;
                let filter = DocumentFilter::NONE
                    .with_strip_comments(true)
                    .with_strip_processing_instructions(true)
                    .with_strip_whitespace_only_text(true)
                    .with_strip_doctype(true)
                    .with_strip_declaration(true);
                let mut finalization = start(xml, &options().with_filter(filter));
                include(finalization.next_item()).provide_xml(
                    "<included> <!--resource--><?p i?><keep xml:space='preserve'> \n </keep><strip> \n </strip></included>",
                ).unwrap();
                let doc = complete(finalization.next_item());
                assert_eq!(doc.root().as_node().string_value(), " main \n ");
                assert!(doc.element_by_id("root-id").is_some());
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));
                let output = doc.to_xml_string().unwrap();
                assert!(!output.contains("<!--"));
                assert!(!output.contains("<?"));
                assert!(!output.contains("<!DOCTYPE"));
                assert!(!output.contains("xi:include"));

                let xml = r#"<r xml:space="preserve" xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="text" parse="text"/></r>"#;
                let mut finalization = event_finish(xml, &options().with_filter(filter));
                include(finalization.next_item()).provide_text(" \n ").unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value(), " \n ");

                let xml = r#"<r xml:space="preserve" xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="xml" xpointer="element(/1/1)"/></r>"#;
                let mut finalization = start(xml, &options().with_filter(filter));
                include(finalization.next_item()).provide_xml("<resource><selected> \n </selected></resource>").unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value(), " \n ");
            }

            #[test]
            fn builtin_xpointer_selects_before_retention() {
                for pointer in ["selected", "element(/1/2)", "xpointer(id('selected'))"] {
                    let xml = format!(r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml" xpointer="{pointer}"/></r>"#);
                    let filter = DocumentFilter::NONE.with_strip_comments(true).with_strip_whitespace_only_text(true);
                    let mut finalization = start(&xml, &options().with_filter(filter));
                    let request = include(finalization.next_item());
                    assert_eq!(request.xpointer(), Some(pointer));
                    request.provide_xml("<outer><!--ignore--><skip/><chosen xml:id='selected' xml:space='preserve'> <!--remove-->yes</chosen></outer>").unwrap();
                    let doc = complete(finalization.next_item());
                    let output = doc.to_xml_string().unwrap();
                    assert!(output.contains("<chosen"));
                    assert!(!output.contains("<outer"));
                    assert!(!output.contains("<skip"));
                    assert!(!output.contains("<!--"));
                    assert_eq!(doc.root().as_node().string_value(), " yes");
                }
            }

            #[test]
            fn selection_waits_for_nested_expansion_in_both_input_protocols() {
                fn finish(mut next: impl FnMut() -> Option<exemel::Result<ParserItem<'static, Doc>>>) -> Doc {
                    include(next()).provide_xml(
                        r#"<resource xmlns:xi="http://www.w3.org/2001/XInclude"><skip>no</skip><xi:include href="nested"/></resource>"#
                    ).unwrap();
                    let nested = include(next());
                    assert!(nested.selection().is_none());
                    assert_eq!(nested.href(), "nested");
                    nested.provide_xml("<wanted>yes</wanted>").unwrap();
                    let request = include(next());
                    let selection = request.selection().unwrap();
                    assert_eq!(selection.expression(), "//wanted");
                    let nodes: Vec<_> = selection.holder().descendants()
                        .filter(|node| node.local_name() == Some("wanted"))
                        .map(exemel::dom::NodeRef::handle).collect();
                    request.provide_selection(nodes).unwrap();
                    complete(next())
                }
                let xml = MAIN.replace("href=\"a.xml\"", "href=\"a.xml\" xpointer=\"xpointer(//wanted)\"");
                let mut bytes = start(&xml, &options());
                assert_eq!(finish(|| bytes.next_item().map(|item| item.map(owned_item))).root().as_node().string_value(), "yes");
                assert!(bytes.next_item().is_none());
                let mut events = event_finish(&xml, &options());
                assert_eq!(finish(|| events.next_item()).root().as_node().string_value(), "yes");
                assert!(events.next_item().is_none());
            }

            #[test]
            fn owned_selection_survives_finalization_drop_but_cannot_answer() {
                let xml = MAIN.replace("href=\"a.xml\"", "href=\"a.xml\" xpointer=\"xpointer(//wanted)\"");
                let mut finalization = start(&xml, &options());
                include(finalization.next_item()).provide_xml("<wanted>held</wanted>").unwrap();
                let request = include(finalization.next_item());
                drop(finalization);
                let selection = request.selection().unwrap();
                assert_eq!(selection.holder().string_value(), "held");
                let nodes: Vec<_> = selection.holder().children().map(exemel::dom::NodeRef::handle).collect();
                assert!(request.provide_selection(nodes).unwrap_err().to_string().contains("cancelled"));
            }

            #[test]
            fn external_dtd_requests_precede_inclusion_and_keep_ids() {
                let xml = r#"<!DOCTYPE r SYSTEM "external.dtd"><r ident="root-id" xmlns:xi="http://www.w3.org/2001/XInclude">&word;<xi:include href="a.xml"/></r>"#;
                let mut parser = Bytes::with_resource_requests(&options()).unwrap();
                let mut push = parser.push(xml).unwrap();
                let ParserItem::Resource(request) = push.next_item().unwrap().unwrap() else {
                    panic!("DTD must precede inclusion");
                };
                request.provide(r#"<!ATTLIST r ident ID #REQUIRED><!ENTITY word "dtd"><!NOTATION bin SYSTEM "bin"><!ENTITY image SYSTEM "image.bin" NDATA bin>"#);
                assert!(push.next_item().is_none());
                drop(push);
                let mut finalization = parser.finish().unwrap();
                include(finalization.next_item()).provide_xml("<included>resource</included>").unwrap();
                let doc = complete(finalization.next_item());
                assert_eq!(doc.root().as_node().string_value(), "dtdresource");
                assert!(doc.element_by_id("root-id").is_some());
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));

                let policy = options().with_reader_options(ReaderOptions::hardened());
                let mut parser = Bytes::with_resource_requests(&policy).unwrap();
                assert!(parser.push(xml).unwrap().next_item().unwrap().is_err());
                assert!(parser.finish().is_err());
            }

            #[test]
            fn expanded_xml_answers_charge_the_size_budget() {
                let resource = mebibyte_expanding_resource();
                let xml = format!(
                    "<r xmlns:xi='http://www.w3.org/2001/XInclude'>{}</r>",
                    "<xi:include href='b.xml'/>".repeat(100),
                );
                let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
                let mut finalization = start(&xml, &options);
                let error = loop {
                    if let Err(error) = include(finalization.next_item()).provide_xml(&resource) {
                        break error;
                    }
                };
                assert!(
                    error.to_string().contains("XInclude expansion size budget exceeded"),
                    "{error}"
                );
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn expanded_event_answers_charge_the_size_budget() {
                let resource = Doc::parse(StringEventReader::from_str(&mebibyte_expanding_resource())).unwrap();
                let xml = format!(
                    "<r xmlns:xi='http://www.w3.org/2001/XInclude'>{}</r>",
                    "<xi:include href='b.xml'/>".repeat(100),
                );
                let options = DocumentOptions::default().with_xinclude(XIncludeOptions::new());
                let mut finalization = start(&xml, &options);
                let error = loop {
                    if let Err(error) = include(finalization.next_item()).provide(&resource) {
                        break error;
                    }
                };
                assert!(
                    error.to_string().contains("XInclude expansion size budget exceeded"),
                    "{error}"
                );
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
            }

            #[test]
            fn finalization_debug_reports_the_pending_request() {
                let mut finalization = event_finish(MAIN, &options());
                let idle = format!("{finalization:?}");
                assert!(idle.contains("EventExpansion") && idle.contains("pending: false"), "{idle}");
                let request = include(finalization.next_item());
                let waiting = format!("{finalization:?}");
                assert!(waiting.contains("pending: true"), "{waiting}");
                request.provide_xml("<a/>").unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value(), "");
            }

            #[test]
            fn answers_must_match_the_request_mode() {
                for parse in ["xml", "text"] {
                    let xml = format!(
                        r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a" parse="{parse}"/></r>"#
                    );
                    let mut finalization = start(&xml, &options());
                    let request = include(finalization.next_item());
                    let error = if parse == "xml" {
                        request.provide_text("wrong")
                    } else {
                        request.provide_xml("<wrong/>")
                    }
                    .unwrap_err();
                    assert!(
                        error.to_string().contains("XInclude request is not waiting for this resource"),
                        "{parse}: {error}"
                    );
                    assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
                    assert!(finalization.next_item().is_none());
                }
            }

            #[test]
            fn a_continuation_rejects_a_whole_event_answer() {
                let mut finalization = start(MAIN, &options());
                include(finalization.next_item()).push_xml("<lo").unwrap();
                let request = include(finalization.next_item());
                assert!(request.is_continuation());
                let mut reader = StringEventReader::from_str("<other/>");
                let error = request.provide_events(&mut reader).unwrap_err();
                assert!(
                    error.to_string().contains("XInclude request is not waiting for XML events"),
                    "{error}"
                );
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
            }

            #[test]
            fn a_continuation_rejects_a_chunk_of_the_other_mode() {
                for parse in ["xml", "text"] {
                    let xml = format!(
                        r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a" parse="{parse}"/></r>"#
                    );
                    for events in [false, true] {
                        let error = if events {
                            let mut finalization = event_finish(&xml, &options());
                            other_mode_error(parse, &mut || next_include(finalization.next_item()))
                        } else {
                            let mut finalization = start(&xml, &options());
                            other_mode_error(parse, &mut || next_include(finalization.next_item()))
                        };
                        assert_eq!(
                            error.context(),
                            Some("XInclude request is not waiting for this resource"),
                            "{parse} {events}: {error}"
                        );
                    }
                }
            }

            #[test]
            fn included_xml_inherits_the_host_reader_policy() {
                let resource = "<!DOCTYPE a [<!ENTITY x 'v'>]><a>&x;</a>";
                for (host, explicit, rejected) in [
                    (ReaderOptions::hardened(), None, true),
                    (ReaderOptions::default(), None, false),
                    (ReaderOptions::hardened(), Some(ReaderOptions::default()), false),
                ] {
                    let xinclude = explicit.map_or_else(XIncludeOptions::new, |policy| {
                        XIncludeOptions::new().with_reader_options(policy)
                    });
                    let options = DocumentOptions::from(host).with_xinclude(xinclude);
                    for chunked in [false, true] {
                        let mut finalization = start(MAIN, &options);
                        let request = include(finalization.next_item());
                        let answered = if chunked {
                            let (head, tail) = resource.split_at(resource.find("<a>").unwrap());
                            request
                                .push_xml(head)
                                .and_then(|()| include(finalization.next_item()).provide_xml(tail))
                        } else {
                            request.provide_xml(resource)
                        };
                        assert_eq!(answered.is_err(), rejected, "chunked {chunked}, explicit {explicit:?}");
                    }
                }
            }

            #[test]
            fn requests_keep_the_resolved_enclosing_base_and_report_their_actual_state() {
                let xml = "<r xml:base='dir/' xmlns:xi='http://www.w3.org/2001/XInclude'><xi:include href='leaf.xml'/></r>";
                for event_input in [false, true] {
                    let mut bytes = start(xml, &options());
                    let mut events = event_finish(xml, &options());
                    bytes.set_base_uri("https://example.test/top/main.xml").unwrap();
                    events.set_base_uri("https://example.test/top/main.xml").unwrap();
                    let mut next = || if event_input {
                        events.next_item()
                    } else {
                        bytes.next_item().map(|item| item.map(owned_item))
                    };
                    let request = include(next());
                    assert_eq!(request.base_uri(), Some("https://example.test/top/dir/"));
                    assert_eq!(request.location(), "https://example.test/top/dir/leaf.xml");
                    let diagnostic = format!("{request:?}");
                    assert!(diagnostic.contains("is_continuation: false"), "{diagnostic}");
                    assert!(diagnostic.contains("selection: None"), "{diagnostic}");
                    assert!(diagnostic.contains("leaf.xml"), "{diagnostic}");
                    request.provide_xml("<loaded>yes</loaded>").unwrap();
                    let document = complete(next());
                    assert_eq!(document.root().as_node().string_value(), "yes");
                    let xml = document.to_xml_string().unwrap();
                    assert!(xml.contains("leaf.xml"), "{xml}");
                    assert!(!xml.contains("xi:include"), "{xml}");
                    assert!(next().is_none());
                }
            }

            #[test]
            fn inclusion_loops_compare_resolved_locations_and_are_fatal() {
                let xi = "xmlns:xi='http://www.w3.org/2001/XInclude'";
                let main = format!("<r {xi}><xi:include href='dir/inc.xml'/></r>");
                let mut finalization = start(&main, &options());
                finalization.set_base_uri("https://example.test/top.xml").unwrap();
                let first = include(finalization.next_item());
                assert_eq!(first.location(), "https://example.test/dir/inc.xml");
                first
                    .provide_xml(format!("<inc {xi}><xi:include href='dir/inc.xml'/></inc>"))
                    .unwrap();
                let nested = include(finalization.next_item());
                assert_eq!(nested.location(), "https://example.test/dir/dir/inc.xml");
                nested.provide_xml("<leaf/>").unwrap();
                complete(finalization.next_item());

                let main = format!("<r {xi}><xi:include href='a.xml'/></r>");
                let mut finalization = start(&main, &options());
                finalization.set_base_uri("https://example.test/x/main.xml").unwrap();
                include(finalization.next_item())
                    .provide_xml(format!(
                        "<a {xi}><xi:include href='../x/a.xml'><xi:fallback>stop</xi:fallback></xi:include></a>"
                    ))
                    .unwrap();
                let error = finalization.next_item().unwrap().unwrap_err();
                assert!(error.to_string().contains("XInclude inclusion loop detected"), "{error}");
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn limits_apply_to_owned_loading() {
                for (levels, admitted) in [(64, true), (65, false)] {
                    let mut bytes = start(MAIN, &options());
                    let mut events = event_finish(MAIN, &options());
                    let mut next_bytes = || bytes.next_item().map(|item| item.map(owned_item));
                    let mut next_events = || events.next_item();
                    let paths: [&mut dyn FnMut() -> Option<exemel::Result<ParserItem<'static, Doc>>>; 2] =
                        [&mut next_bytes, &mut next_events];
                    for next in paths {
                        match answer_chain(levels, next) {
                            Ok(doc) => {
                                assert!(admitted, "{levels} nested inclusions must be refused");
                                let xml = doc.to_xml_string().unwrap();
                                assert!(xml.contains("<leaf") && !xml.contains("xi:include"), "{xml}");
                            }
                            Err(error) => {
                                assert!(!admitted, "{levels} nested inclusions must load: {error}");
                                assert!(error.to_string().contains("XInclude nesting is too deep"), "{error}");
                            }
                        }
                        assert!(next().is_none());
                    }
                }

                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="text" parse="text"/></r>"#;
                let limit = 16 * 1024 * 1024;
                let mut finalization = event_finish(xml, &options());
                include(finalization.next_item()).provide_text("x".repeat(limit)).unwrap();
                assert_eq!(complete(finalization.next_item()).root().as_node().string_value().len(), limit);
                assert!(finalization.next_item().is_none());
                let mut finalization = event_finish(xml, &options());
                let error = include(finalization.next_item()).provide_text("x".repeat(limit + 1)).unwrap_err();
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), error);
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn text_resources_reject_characters_the_document_version_does_not_allow() {
                const TEXT_WITH_FALLBACK: &str = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="t.txt" parse="text"><xi:fallback>fallback</xi:fallback></xi:include></r>"#;
                for (declaration, text, allowed) in [
                    ("", "a\u{1}b", false),
                    ("<?xml version='1.0'?>", "a\u{fffe}b", false),
                    ("<?xml version='1.1'?>", "a\u{1}b", true),
                    ("<?xml version='1.1'?>", "a\u{fffe}b", false),
                ] {
                    let xml = format!("{declaration}{TEXT_WITH_FALLBACK}");
                    let mut bytes = start(&xml, &options());
                    let mut events = event_finish(&xml, &options());
                    let mut next_bytes = || bytes.next_item().map(|item| item.map(owned_item));
                    let mut next_events = || events.next_item();
                    let paths: [&mut dyn FnMut() -> Option<exemel::Result<ParserItem<'static, Doc>>>; 2] =
                        [&mut next_bytes, &mut next_events];
                    for next in paths {
                        include(next()).push_text("ok ").unwrap();
                        match include(next()).provide_text(text) {
                            Ok(()) => {
                                assert!(allowed, "{text:?} must be refused after {declaration:?}");
                                assert_eq!(complete(next()).root().as_node().string_value(), format!("ok {text}"));
                            }
                            Err(error) => {
                                assert!(!allowed, "{text:?} must load after {declaration:?}: {error}");
                                assert_eq!(
                                    error.context(),
                                    Some("XInclude text resource contains a character that XML does not allow")
                                );
                                assert!(matches!(next(), Some(Err(reported)) if reported == error));
                            }
                        }
                        assert!(next().is_none());
                    }
                }
            }

            #[test]
            fn cumulative_count_limit_accepts_exactly_ten_thousand_includes() {
                let expand = |count: usize| {
                    let xml = format!(
                        "<r xmlns:xi='http://www.w3.org/2001/XInclude'>{}</r>",
                        "<xi:include href='a.xml'/>".repeat(count),
                    );
                    let mut parser = Bytes::with_options(&options()).unwrap();
                    assert!(parser.push(xml).unwrap().next_item().is_none());
                    let mut finalization = parser.finish().unwrap();
                    for _ in 0..count.min(10_000) {
                        include(finalization.next_item()).provide_xml("<included/>").unwrap();
                    }
                    finalization
                };
                let mut finalization = expand(10_001);
                assert!(finalization.next_item().unwrap().is_err());
                assert!(finalization.next_item().is_none());
                complete(expand(10_000).next_item());
            }


            #[test]
            fn byte_sessions_filter_after_selection_and_keep_metadata() {
                let xml = r#"<!DOCTYPE r [<!ATTLIST r ident ID #REQUIRED><!NOTATION bin SYSTEM "bin"><!ENTITY image SYSTEM "image.bin" NDATA bin>]><r ident="root-id" xmlns:xi="http://www.w3.org/2001/XInclude"><!--main--><xi:include href="a.xml" xpointer="element(/1/2)"/></r>"#;
                let filter = DocumentFilter::NONE.with_strip_comments(true).with_strip_doctype(true);
                let mut finalization = start(xml, &options().with_filter(filter));
                include(finalization.next_item()).provide_xml(
                    "<outer><!--before--><skip/><selected><!--inside-->yes</selected></outer>"
                ).unwrap();
                let doc = complete(finalization.next_item());
                assert!(doc.element_by_id("root-id").is_some());
                assert_eq!(doc.unparsed_entity_uri("image"), Some("image.bin"));
                assert_eq!(doc.root().as_node().string_value(), "yes");
                let output = doc.to_xml_string().unwrap();
                assert!(output.contains("<selected"));
                for discarded in ["<!--", "<!DOCTYPE", "<outer", "<skip", "xi:include"] {
                    assert!(!output.contains(discarded));
                }
                let hardened = options().with_reader_options(ReaderOptions::hardened());
                let mut parser = Bytes::with_options(&hardened).unwrap();
                assert!(parser.push(xml).unwrap().next_item().unwrap().is_err());
            }

            #[test]
            fn byte_sessions_require_explicit_answers_and_preserve_failures() {
                let mut finalization = start(FALLBACK, &options());
                include(finalization.next_item()).unavailable().unwrap();
                assert!(complete(finalization.next_item()).to_xml_string().unwrap().contains("<backup"));

                let mut finalization = start(FALLBACK, &options());
                drop(include(finalization.next_item()));
                let error = finalization.next_item().unwrap().unwrap_err();
                assert_eq!(finalization.failure(), Some(&error));
                assert!(finalization.next_item().is_none());

                let original = Error::invalid_state(Position::START).with_context("loader failed");
                let mut finalization = start(FALLBACK, &options());
                assert_eq!(include(finalization.next_item()).fail(original.clone()).unwrap_err(), original);
                assert_eq!(finalization.next_item().unwrap().unwrap_err(), original);
                assert!(finalization.next_item().is_none());
            }

            #[test]
            fn prefix_scopes_and_fallback_wrappers_keep_resource_bases() {
                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude" xml:base="parts/"><branch xml:base="inner/"><before/><xi:include href="missing.xml"><xi:fallback xml:base="backup/"><xi:include href="child.xml"/></xi:fallback></xi:include></branch><xi:include href="sibling.xml"/></r>"#;
                let mut finalization = start(xml, &options());
                finalization.set_base_uri("https://example.test/main.xml").unwrap();
                let request = include(finalization.next_item());
                assert_eq!(request.location(), "https://example.test/parts/inner/missing.xml");
                request.unavailable().unwrap();
                let request = include(finalization.next_item());
                assert_eq!(request.location(), "https://example.test/parts/inner/backup/child.xml");
                request.provide_xml("<child/>").unwrap();
                let request = include(finalization.next_item());
                assert_eq!(request.location(), "https://example.test/parts/sibling.xml");
                request.provide_xml("<sibling/>").unwrap();
                let document = complete(finalization.next_item());
                assert!(document.to_xml_string().unwrap().contains("<before"));
            }

            #[test]
            fn copied_attributes_do_not_rebind_resource_element_names() {
                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="part.xml" xmlns:p="urn:copy" p:flag="yes" xmlns:local="http://www.w3.org/2001/XInclude/local-attributes" local:note="kept"/></r>"#;
                let mut finalization = start(xml, &options());
                include(finalization.next_item()).provide_xml(r#"<p:part xmlns:p="urn:resource"><p:child/></p:part>"#).unwrap();
                let document = complete(finalization.next_item());
                let root = exemel::dom::NavigatorExt::document_element(&document).unwrap();
                let part = root.as_node().child_elements().next().unwrap();
                assert_eq!(part.namespace_uri(), Some("urn:resource"));
                assert_eq!(part.attribute_ns(Some("urn:copy"), "flag").as_deref(), Some("yes"));
                assert_eq!(part.attribute("note").as_deref(), Some("kept"));
                assert_eq!(part.as_node().child_elements().next().unwrap().namespace_uri(), Some("urn:resource"));
                let output = document.to_xml_string().unwrap();
                let reparsed = Doc::parse(StringEventReader::from_str(&output)).unwrap();
                let part = exemel::dom::NavigatorExt::document_element(&reparsed).unwrap().as_node().child_elements().next().unwrap();
                assert_eq!(part.namespace_uri(), Some("urn:resource"));
                assert_eq!(part.attribute_ns(Some("urn:copy"), "flag").as_deref(), Some("yes"));
            }

            #[test]
            fn selections_move_duplicate_and_overlapping_nodes_once() {
                let xml = r#"<r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="part.xml" xpointer="xpointer(custom)"/></r>"#;
                let mut finalization = start(xml, &options());
                include(finalization.next_item()).provide_xml("<outer><inner>inside</inner><!--memo--><tail>tail</tail></outer>").unwrap();
                let request = include(finalization.next_item());
                let holder = request.selection().unwrap().holder();
                let outer = holder.children().find(|node| node.local_name() == Some("outer")).unwrap();
                let inner = outer.children().find(|node| node.local_name() == Some("inner")).unwrap();
                let comment = outer.children().find(|node| node.kind() == exemel::model::NodeKind::Comment).unwrap();
                let nodes = vec![inner.handle(), outer.handle(), inner.handle(), comment.handle()];
                request.provide_selection(nodes).unwrap();
                let document = complete(finalization.next_item());
                let root = exemel::dom::NavigatorExt::document_element(&document).unwrap();
                let children: Vec<_> = root.as_node().child_elements().collect();
                assert_eq!(children.iter().map(|node| node.local_name()).collect::<Vec<_>>(), ["outer", "inner"]);
                assert_eq!(children[0].as_node().string_value(), "tail");
                assert_eq!(children[1].as_node().string_value(), "inside");
                assert_eq!(root.as_node().children().filter(|node| node.kind() == exemel::model::NodeKind::Comment).count(), 1);
            }

            #[test]
            fn resource_selection_keeps_main_dtd_id_declarations() {
                for pointer in ["intro", "element(intro)", "xpointer(id('intro'))"] {
                    let xml = format!(r#"<!DOCTYPE r [<!ATTLIST sec key ID #IMPLIED>]><r xmlns:xi="http://www.w3.org/2001/XInclude"><sec key="intro">outside</sec><xi:include href="part.xml" xpointer="{pointer}"/></r>"#);
                    let mut finalization = start(&xml, &options());
                    include(finalization.next_item()).provide_xml("<resource><sec key='intro'>inside</sec></resource>").unwrap();
                    let document = complete(finalization.next_item());
                    assert_eq!(Navigator::root(&document).string_value(), "outsideinside", "{pointer}");
                }
            }

            #[test]
            fn resource_names_do_not_inherit_the_insertion_default_namespace() {
                for pointer in ["", r#" xpointer="element(/1/1)""#] {
                    let xml = format!(r#"<r xmlns="urn:main" xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="part.xml"{pointer}/></r>"#);
                    let mut finalization = start(&xml, &options());
                    include(finalization.next_item()).provide_xml("<resource><part><child/></part></resource>").unwrap();
                    let document = complete(finalization.next_item());
                    let root = document.document_element().unwrap();
                    assert_eq!(root.namespace_uri(), Some("urn:main"));
                    let resource = root.as_node().child_elements().next().unwrap();
                    assert_eq!(resource.namespace_uri(), None);
                    assert_eq!(resource.as_node().child_elements().next().unwrap().namespace_uri(), None);
                    let output = document.to_xml_string().unwrap();
                    let reparsed = Doc::parse(StringEventReader::from_str(&output)).unwrap();
                    assert_eq!(reparsed.document_element().unwrap().as_node().child_elements().next().unwrap().namespace_uri(), None);
                }
            }

            #[test]
            fn resource_doctype_is_not_inserted_into_the_main_tree() {
                let xml = r#"<!DOCTYPE r><r xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="part.xml"/></r>"#;
                let mut finalization = start(xml, &options());
                include(finalization.next_item()).provide_xml("<!DOCTYPE part [<!ENTITY text 'included'>]><part>&text;</part>").unwrap();
                let document = complete(finalization.next_item());
                assert_eq!(Navigator::root(&document).string_value(), "included");
                let output = document.to_xml_string().unwrap();
                assert_eq!(output.matches("<!DOCTYPE").count(), 1);
                assert!(Doc::parse(StringEventReader::from_str(&output)).is_ok());
            }

        }
    };
}

#[cfg(feature = "readwrite-dom")]
loading_contracts!(mutable, Document, ByteParser, EventParser, ParserItems);
#[cfg(feature = "readonly-dom")]
loading_contracts!(
    compact,
    ReadOnlyDocument,
    ReadOnlyByteParser,
    ReadOnlyEventParser,
    ReadOnlyParserItems
);
