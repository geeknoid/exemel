//! Caller-owned selection borrows and answer-once inclusion lifecycle.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

use core::cmp::Ordering;
#[cfg(feature = "xpath")]
use exemel::dom::ElementHandle;
use exemel::dom::{
    Document, DocumentLoadOptions, IncludeRequest, LoadRequest, Navigator, NodeHandle, NodeRef,
    XIncludeOptions, XIncludeSession,
};
use exemel::stream::adapters::StringEventReader;
#[cfg(feature = "xpath")]
use exemel::xpath;
use exemel::{Error, Position};

const MAIN: &str = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml" xpointer="xpointer(//wanted)"/></doc>"#;
const RESOURCE: &str = "<resource><skip>no</skip><wanted>yes</wanted></resource>";

fn pending<'a>(session: &mut XIncludeSession<'a>) -> IncludeRequest<'a> {
    let resource = session.next().unwrap().unwrap();
    assert!(resource.selection().is_none());
    resource.provide_xml(RESOURCE).unwrap();
    let request = session.next().unwrap().unwrap();
    assert_eq!(request.location(), "a.xml");
    assert_eq!(request.selection().unwrap().expression(), "//wanted");
    assert!(!request.is_continuation());
    request
}

fn selected(request: &IncludeRequest<'_>) -> Vec<NodeHandle> {
    request
        .selection()
        .unwrap()
        .holder()
        .descendants()
        .filter(|node| node.local_name() == Some("wanted"))
        .map(NodeRef::handle)
        .collect()
}

#[test]
fn selection_nodes_match_views_resolved_through_the_borrowed_source() {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut doc = document();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = pending(&mut session);
    let holder = request.selection().unwrap().holder();
    let downstream: &dyn Navigator = holder.document();
    let resolved = downstream.resolve(holder.handle()).unwrap();
    assert_eq!(holder, resolved);
    let mut left = DefaultHasher::new();
    let mut right = DefaultHasher::new();
    holder.hash(&mut left);
    resolved.hash(&mut right);
    assert_eq!(left.finish(), right.finish());
    assert_eq!(holder.document_order(resolved).unwrap(), Ordering::Equal);
    assert_eq!(
        holder.in_document_order([resolved, holder]).unwrap(),
        [holder]
    );
    let nodes = selected(&request);
    request.provide_selection(nodes.iter().copied()).unwrap();
    session.finish().unwrap();
    assert_eq!(doc.root().as_node().string_value(), "yes");
}

fn document() -> Document {
    Document::parse(StringEventReader::from_str(MAIN)).unwrap()
}

#[test]
fn selection_follows_completed_chunks_events_and_document_inputs() {
    for input in ["chunks", "events", "document"] {
        let mut doc = document();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = session.next().unwrap().unwrap();
        match input {
            "chunks" => {
                request.push_xml("<resource><skip>no</skip>").unwrap();
                let request = session.next().unwrap().unwrap();
                assert!(request.is_continuation());
                assert!(request.selection().is_none());
                request
                    .provide_xml("<wanted>yes</wanted></resource>")
                    .unwrap();
            }
            "events" => request
                .provide_events(&mut StringEventReader::from_str(RESOURCE))
                .unwrap(),
            "document" => request
                .provide(&Document::parse(StringEventReader::from_str(RESOURCE)).unwrap())
                .unwrap(),
            _ => unreachable!(),
        }
        let mut request = session.next().unwrap().unwrap();
        assert!(request.set_resource_uri("too-late").is_err());
        let nodes = selected(&request);
        assert_eq!(nodes.len(), 1);
        request.provide_selection(nodes).unwrap();
        session.finish().unwrap();
        assert_eq!(doc.root().as_node().string_value(), "yes", "{input}");
    }
}

#[test]
fn selection_borrow_survives_an_actual_pending_await() {
    use std::future::{Future, poll_fn};
    use std::task::{Context, Poll, Waker};

    let mut doc = document();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = pending(&mut session);
    let mut future = Box::pin(async move {
        let selection = request.selection().unwrap();
        let mut resumed = false;
        poll_fn(|_| {
            if resumed {
                Poll::Ready(())
            } else {
                resumed = true;
                Poll::Pending
            }
        })
        .await;
        let nodes: Vec<_> = selection
            .holder()
            .descendants()
            .filter(|node| node.local_name() == Some("wanted"))
            .map(NodeRef::handle)
            .collect();
        request.provide_selection(nodes)
    });
    let mut cx = Context::from_waker(Waker::noop());
    assert!(future.as_mut().poll(&mut cx).is_pending());
    assert!(matches!(future.as_mut().poll(&mut cx), Poll::Ready(Ok(()))));
    drop(future);
    session.finish().unwrap();
    assert_eq!(doc.root().as_node().string_value(), "yes");
}

#[test]
fn unanswered_selection_is_terminal_and_late_answers_are_cancelled() {
    for drop_request in [false, true] {
        let mut doc = document();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = pending(&mut session);
        let nodes = selected(&request);
        let request = if drop_request {
            drop(request);
            None
        } else {
            Some(request)
        };
        let error = session.next().unwrap().unwrap_err();
        assert!(error.to_string().contains("not answered"));
        assert!(session.next().is_none());
        if let Some(request) = request {
            assert!(
                request
                    .provide_selection(nodes)
                    .unwrap_err()
                    .to_string()
                    .contains("cancelled")
            );
        }
        assert_eq!(session.finish().unwrap_err(), error);
    }
}

#[test]
fn dropped_session_keeps_selection_readable_but_rejects_answers() {
    let mut doc = document();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let request = pending(&mut session);
    drop(session);
    let nodes = selected(&request);
    assert_eq!(nodes.len(), 1);
    assert!(
        request
            .provide_selection(nodes)
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );
}

#[test]
fn selection_errors_are_sticky_and_wrong_answer_modes_are_rejected() {
    for mode in ["application", "xml", "text", "events", "document"] {
        let mut doc = document();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        let request = pending(&mut session);
        let supplied = Error::xinclude(Position::START).with_context("selection application error");
        let error = match mode {
            "application" => request.fail(supplied.clone()).unwrap_err(),
            "xml" => request.provide_xml("<wrong/>").unwrap_err(),
            "text" => request.provide_text("wrong").unwrap_err(),
            "events" => request
                .provide_events(&mut StringEventReader::from_str("<wrong/>"))
                .unwrap_err(),
            "document" => request.provide(&document()).unwrap_err(),
            _ => unreachable!(),
        };
        if mode == "application" {
            assert_eq!(error, supplied);
        } else {
            assert!(
                error.to_string().contains("needs a selection"),
                "{mode}: {error}"
            );
        }
        assert_eq!(session.next().unwrap().unwrap_err(), error);
        assert!(session.next().is_none());
        assert_eq!(session.finish().unwrap_err(), error);
    }
    let mut doc = document();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let error = session
        .next()
        .unwrap()
        .unwrap()
        .provide_selection([])
        .unwrap_err();
    assert!(error.to_string().contains("needs resource content"));
    assert_eq!(session.finish().unwrap_err(), error);
}

#[test]
fn nested_selection_unavailability_uses_enclosing_fallback() {
    let mut doc = Document::parse(StringEventReader::from_str(r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="outer"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#)).unwrap();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    session.next().unwrap().unwrap().provide_xml(MAIN).unwrap();
    let request = pending(&mut session);
    request.unavailable().unwrap();
    session.finish().unwrap();
    assert_eq!(
        doc.document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .local_name(),
        "recovered"
    );
    assert_eq!(
        doc.document_element()
            .unwrap()
            .as_node()
            .child_elements()
            .count(),
        1
    );
}

#[cfg(feature = "xpath")]
#[test]
fn utility_uses_fallback_for_invalid_expressions_and_empty_results() {
    for expression in ["[", "//missing"] {
        let main = format!(
            r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="a.xml" xpointer="xpointer({expression})"><xi:fallback><recovered/></xi:fallback></xi:include></doc>"#
        );
        let mut doc = Document::parse(StringEventReader::from_str(&main)).unwrap();
        let mut session = doc.xinclude_session(&XIncludeOptions::default());
        session
            .next()
            .unwrap()
            .unwrap()
            .provide_xml(RESOURCE)
            .unwrap();
        xpath::resolve_xinclude_selection(session.next().unwrap().unwrap()).unwrap();
        session.finish().unwrap();
        assert_eq!(
            doc.document_element()
                .unwrap()
                .as_node()
                .child_elements()
                .next()
                .unwrap()
                .local_name(),
            "recovered"
        );
    }
    let mut doc = document();
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    let error = xpath::resolve_xinclude_selection(session.next().unwrap().unwrap()).unwrap_err();
    assert!(error.to_string().contains("no pending selection"));
    assert_eq!(session.finish().unwrap_err(), error);
}

#[cfg(feature = "xpath")]
const XPATH_RESOURCE: &str =
    r#"<items><item id="a">A</item><item id="b">B</item><item id="c">C</item></items>"#;

#[cfg(feature = "xpath")]
fn expand_xpath_selection(doc: &mut Document) -> exemel::Result<()> {
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    for request in session.by_ref() {
        let request = request?;
        if request.selection().is_some() {
            xpath::resolve_xinclude_selection(request)?;
        } else {
            request.provide_xml(XPATH_RESOURCE)?;
        }
    }
    session.finish()
}

#[cfg(feature = "xpath")]
#[test]
fn predicate_narrows_inclusion() {
    let main = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="r" xpointer="xpointer(//item[@id='b'])"/></doc>"#;
    let mut doc = Document::parse(StringEventReader::from_str(main)).unwrap();
    expand_xpath_selection(&mut doc).unwrap();
    let out = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert_eq!(
        out,
        r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><item id="b">B</item></doc>"#
    );
}

#[cfg(feature = "xpath")]
#[test]
fn position_predicate_narrows_inclusion() {
    let main = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="r" xpointer="xpointer(//item[position()=3])"/></doc>"#;
    let mut doc = Document::parse(StringEventReader::from_str(main)).unwrap();
    expand_xpath_selection(&mut doc).unwrap();
    let out = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert_eq!(
        out,
        r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><item id="c">C</item></doc>"#
    );
}

#[cfg(feature = "xpath")]
#[test]
fn builtin_xpointer_forms_work_without_the_resolver() {
    // The id()/child-sequence subset is handled by the DOM alone; the resolver is only a fallback.
    let main = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="r" xpointer="element(/1/2)"/></doc>"#;
    let mut doc = Document::parse(StringEventReader::from_str(main)).unwrap();
    expand_xpath_selection(&mut doc).unwrap();
    let out = doc
        .resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        )
        .unwrap()
        .to_xml_string()
        .unwrap();
    assert_eq!(
        out,
        r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><item id="b">B</item></doc>"#
    );
}

#[cfg(feature = "xpath")]
#[test]
fn unresolvable_xpath_xpointer_errors() {
    let main = r#"<doc xmlns:xi="http://www.w3.org/2001/XInclude"><xi:include href="r" xpointer="xpointer(//item[@id='zzz'])"/></doc>"#;
    let mut doc = Document::parse(StringEventReader::from_str(main)).unwrap();
    expand_xpath_selection(&mut doc).unwrap_err();
}

#[test]
fn xpointer_isolation_preserves_declared_id_attributes_and_entity_origins() {
    let part_xml = r#"<!DOCTYPE part [<!ENTITY ext SYSTEM "https://example.test/ext.xml">]><part>&ext;</part>"#;
    let part = Document::parse_with_options(
        StringEventReader::from_str(part_xml),
        &DocumentLoadOptions::default(),
        Some(&mut |request| {
            if let LoadRequest::Resource(resource) = request {
                resource.provide(r#"<item code="k1">from-entity</item>"#);
            }
            Ok(())
        }),
    )
    .expect("included part with external entity parses");

    let host_xml = concat!(
        r#"<!DOCTYPE host [<!ATTLIST item code ID #IMPLIED>]>"#,
        r#"<host xmlns:xi="http://www.w3.org/2001/XInclude">"#,
        r#"<xi:include href="part.xml" xpointer="xpointer(//item)"/>"#,
        r#"</host>"#,
    );
    let mut host = Document::parse_str(host_xml).expect("host with ID declaration parses");

    let mut session = host.xinclude_session(&XIncludeOptions::with_fixups());
    let include_req = session
        .next()
        .expect("include step")
        .expect("include request");
    assert!(include_req.selection().is_none());
    include_req.provide(&part).expect("provide part document");

    let select_req = session
        .next()
        .expect("selection step")
        .expect("selection request");
    let handle = {
        let selection = select_req.selection().expect("selection metadata");
        let holder = selection.holder();
        let item = holder
            .element_by_id("k1")
            .expect("DTD scoped ID must be preserved in isolated selection document");
        assert_eq!(item.local_name(), "item");
        assert_eq!(item.as_node().string_value(), "from-entity");
        let mut item_events = item.events();
        let start = item_events
            .next()
            .expect("item start event")
            .expect("valid start event");
        assert_eq!(
            start.event_origin().map(|origin| origin.base_uri()),
            Some("https://example.test/ext.xml")
        );
        item.as_node().handle()
    };
    select_req
        .provide_selection([handle])
        .expect("provide selected item");
    assert!(session.next().is_none());
    session.finish().expect("finish xinclude session");

    let output = host.to_xml_string().expect("serialize expanded host");
    assert!(output.contains(r#"<item code="k1""#), "{output}");
    assert!(output.contains("from-entity"), "{output}");
}
