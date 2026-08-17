//! Owned, ordered messages across the XSLT workflows.
#![cfg(feature = "xslt")]
#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use crate::support::assert_error;
use crate::support::{HEADER, transform_str, transform_str_with_options, xslt};
use bytesbuf::mem::testing::FixedBlockMemory;
use exemel::Error;
use exemel::ErrorCategory;
use exemel::Position;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::{Stylesheet, StylesheetOptions, TransformationItem, TransformationOptions};
use std::num::NonZero;

fn memory() -> FixedBlockMemory {
    FixedBlockMemory::new(NonZero::new(4096).unwrap())
}

fn stylesheet(root: &str, row: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/">{root}</xsl:template>
        <xsl:template match="item">{row}</xsl:template></xsl:stylesheet>"#
    )
}

fn compile(xml: &str) -> Stylesheet {
    Stylesheet::compile(Document::parse(StringEventReader::from_str(xml)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

#[derive(Debug, PartialEq, Eq)]
enum Observed {
    Output(Vec<u8>),
    Message(String),
}

fn observe(items: &mut Vec<Observed>, item: TransformationItem) {
    match item {
        TransformationItem::Output(mut bytes) => {
            assert!(!bytes.is_empty() && bytes.len() <= 4096);
            if !matches!(items.last(), Some(Observed::Output(_))) {
                items.push(Observed::Output(Vec::new()));
            }
            let Some(Observed::Output(output)) = items.last_mut() else {
                panic!("missing output");
            };
            bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
        }
        TransformationItem::Message(message) => items.push(Observed::Message(message)),
        TransformationItem::Document(_) => panic!("unexpected request"),
    }
}

#[test]
fn document_messages_are_owned_and_precede_termination_errors() {
    let held;
    {
        let memory = memory();
        let sheet = compile(&stylesheet(
            r#"<out><xsl:text>before</xsl:text><xsl:message terminate="yes">stop</xsl:message>after</out>"#,
            "<unused/>",
        ));
        let source = Document::parse(StringEventReader::from_str("<items/>")).unwrap();
        let mut transform = sheet.transform(&source, &memory);
        let mut before = Vec::new();
        loop {
            match transform.next().unwrap().unwrap() {
                TransformationItem::Message(message) => {
                    held = message;
                    break;
                }
                item => observe(&mut before, item),
            }
        }
        assert_eq!(before, [Observed::Output(b"<out>before".to_vec())]);
        let error = transform.next().unwrap().unwrap_err();
        assert!(error.to_string().contains("xsl:message terminated: stop"));
        assert_eq!(transform.next(), None);
        assert_eq!(transform.next(), None);
    };
    assert_eq!(held, "stop");
}

#[test]
fn nested_messages_do_not_leak_into_captured_strings() {
    let sheet = compile(&stylesheet(
        r#"<out>first<xsl:variable name="v"><xsl:message>from variable</xsl:message>value</xsl:variable>
        <xsl:message>A<e>B<xsl:message>nested</xsl:message>C</e>D</xsl:message>
        <xsl:value-of select="$v"/></out>"#,
        "<unused/>",
    ));
    let memory = memory();
    let source = Document::parse(StringEventReader::from_str("<items/>")).unwrap();
    let mut items = Vec::new();
    for item in sheet.transform(&source, &memory) {
        observe(&mut items, item.unwrap());
    }
    assert_eq!(
        items,
        [
            Observed::Output(b"<out>first".to_vec()),
            Observed::Message("from variable".into()),
            Observed::Message("nested".into()),
            Observed::Message("ABCD".into()),
            Observed::Output(b"value</out>".to_vec()),
        ]
    );
}

#[test]
fn document_requests_interleave_with_messages_and_keep_cancellation_rules() {
    let sheet = compile(&stylesheet(
        r#"<out>before<xsl:message>first<xsl:value-of select="document('inside')/d"/></xsl:message>
        <xsl:value-of select="document('after')/d"/><xsl:message>last</xsl:message></out>"#,
        "<unused/>",
    ));
    let source = Document::parse(StringEventReader::from_str("<items/>")).unwrap();
    let memory = memory();
    let mut transform = sheet.transform(&source, &memory);
    let mut items = Vec::new();
    loop {
        match transform.next().transpose().unwrap() {
            Some(TransformationItem::Document(request)) => {
                let xml = format!("<d>{}</d>", request.location());
                request
                    .provide(Document::parse(StringEventReader::from_str(&xml)).unwrap())
                    .unwrap();
            }
            Some(item) => observe(&mut items, item),
            None => break,
        }
    }
    assert_eq!(
        items,
        [
            Observed::Output(b"<out>before".to_vec()),
            Observed::Message("firstinside".into()),
            Observed::Output(b"after".to_vec()),
            Observed::Message("last".into()),
            Observed::Output(b"</out>".to_vec()),
        ]
    );
    for fail in [false, true] {
        let mut transform = sheet.transform(&source, &memory);
        let request = loop {
            if let TransformationItem::Document(request) = transform.next().unwrap().unwrap() {
                break request;
            }
        };
        if fail {
            let error = Error::well_formedness(Position::START).with_context("caller refused");
            assert_eq!(request.fail(error.clone()).unwrap_err(), error);
            assert_eq!(transform.next().unwrap().unwrap_err(), error);
        } else {
            transform.next().unwrap().unwrap_err();
            request.unavailable().unwrap_err();
        }
        assert_eq!(transform.next(), None);
    }
}

#[test]
fn message_is_delivered_even_when_a_later_expression_fails() {
    let sheet = compile(&stylesheet(
        r#"<out><xsl:message>visible</xsl:message><xsl:value-of select="unknown()"/></out>"#,
        "<unused/>",
    ));
    let source = Document::parse(StringEventReader::from_str("<items/>")).unwrap();
    let memory = memory();
    let mut transform = sheet.transform(&source, &memory);
    let mut messages = Vec::new();
    loop {
        match transform.next().unwrap() {
            Ok(TransformationItem::Message(message)) => messages.push(message),
            Ok(_) => {}
            Err(_) => break,
        }
    }
    assert_eq!(messages, ["visible"]);
    assert_eq!(transform.next(), None);
}

#[test]
fn message_terminate_copy_of_namespaced_and_generate_id_edges() {
    // xsl:message terminate="yes" aborts the transform.
    let term = format!(
        r#"{HEADER}<xsl:template match="/"><xsl:message terminate="yes">stop</xsl:message></xsl:template></xsl:stylesheet>"#
    );
    assert_error(
        transform_str(&term, "<r/>"),
        ErrorCategory::InvalidInput,
        "xsl:message terminated: stop",
        "",
    );

    // Non-terminating message is collected, not fatal.
    let msg = format!(
        r#"{HEADER}<xsl:template match="/"><out><xsl:message>note</xsl:message></out></xsl:template></xsl:stylesheet>"#
    );
    let res = transform_str_with_options(
        &msg,
        "<r/>",
        &StylesheetOptions::new(),
        &TransformationOptions::new(),
    )
    .unwrap();
    assert!(
        res.messages().iter().any(|m| m.contains("note")),
        "{:?}",
        res.messages()
    );

    // copy-of a namespaced subtree, a comment, and a PI.
    let copy = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
        <xsl:template match="/"><out><xsl:copy-of select="/r/p:e"/><xsl:copy-of select="/r/comment()"/><xsl:copy-of select="/r/processing-instruction()"/></out></xsl:template>
        </xsl:stylesheet>"#;
    let out = xslt(
        copy,
        r#"<r xmlns:p="urn:p"><p:e a="1">x</p:e><!--cm--><?pi d?></r>"#,
    );
    assert!(
        out.contains("p:e") && out.contains("<!--cm-->") && out.contains("<?pi d?>"),
        "{out}"
    );

    // generate-id of a non-node argument yields the empty string.
    let gid = format!(
        r#"{HEADER}<xsl:template match="/"><g><xsl:value-of select="generate-id('lit')"/></g></xsl:template></xsl:stylesheet>"#
    );
    assert_eq!(xslt(&gid, "<r/>"), "<g></g>");
}

#[cfg(feature = "std")]
mod streaming {
    use super::*;
    use exemel::compile::CompilationStep;
    use exemel::model::EventKind;
    use exemel::model::XmlEvent;
    use exemel::xslt::CompilationError;
    use exemel::xslt::StylesheetForStreaming;

    fn plan(xml: &str) -> StylesheetForStreaming {
        StylesheetForStreaming::compile(Document::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap()
            .into_result()
            .unwrap()
    }

    #[test]
    fn all_processors_preserve_message_string_values_and_item_order() {
        let xml = stylesheet(
            r#"<xsl:message>root-before</xsl:message><out>
            <xsl:apply-templates select="items/item"/>
            <xsl:message>completed</xsl:message></out><xsl:message>root-after</xsl:message>"#,
            r#"<row>pre<xsl:message>A<xsl:value-of select="@id"/><e><xsl:value-of select="name"/></e><xsl:message>nested</xsl:message>Z</xsl:message>
            <xsl:value-of select="name"/><xsl:message terminate="no">done</xsl:message>post</row>
            <xsl:message>record-after</xsl:message>"#,
        );
        let sheet = compile(&xml);
        let plan = plan(&xml);
        let input = "<items><item id='7'><name>é&amp;&lt;</name></item></items>";
        let source = Document::parse(StringEventReader::from_str(input)).unwrap();
        let memory = memory();
        let mut expected = Vec::new();
        for item in sheet.transform(&source, &memory) {
            observe(&mut expected, item.unwrap());
        }
        assert!(expected.contains(&Observed::Message("A7é&<Z".into())));
        assert_eq!(
            expected
                .iter()
                .filter_map(|item| match item {
                    Observed::Message(message) => Some(message.as_str()),
                    Observed::Output(_) => None,
                })
                .collect::<Vec<_>>(),
            [
                "root-before",
                "nested",
                "A7é&<Z",
                "done",
                "record-after",
                "completed",
                "root-after"
            ]
        );
        let utf16 = [
            vec![0xff, 0xfe],
            input.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        ]
        .concat();
        for bytes in [input.as_bytes(), utf16.as_slice()] {
            for size in [1, 7, bytes.len()] {
                let mut actual = Vec::new();
                let mut session = plan.transform_bytes(&memory).unwrap();
                for input in bytes.chunks(size) {
                    for item in session.push(input).unwrap() {
                        observe(&mut actual, item.unwrap());
                    }
                }
                for item in session.finish().unwrap() {
                    observe(&mut actual, item.unwrap());
                }
                assert_eq!(actual, expected);
            }
        }
        let mut actual = Vec::new();
        let mut reader = StringEventReader::from_str(input);
        let mut session = plan.transform_events(&memory).unwrap();
        while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            for item in session.push(&event).unwrap() {
                observe(&mut actual, item.unwrap());
            }
        }
        session.finish().unwrap();
        assert_eq!(actual, expected);
    }

    #[test]
    fn terminating_message_precedes_original_sticky_error_in_byte_and_event_sessions() {
        let xml = stylesheet(
            r#"<out><xsl:apply-templates select="items/item"/></out>"#,
            r#"<row>before<xsl:message terminate="yes">stop:<xsl:value-of select="@id"/></xsl:message>after</row>"#,
        );
        let sheet = compile(&xml);
        let plan = plan(&xml);
        let input = "<items><item id='7'/><item id='8'/></items>";
        let source = Document::parse(StringEventReader::from_str(input)).unwrap();
        let memory = memory();
        let mut expected = Vec::new();
        let expected_error = sheet
            .transform(&source, &memory)
            .find_map(|item| match item {
                Ok(item) => {
                    observe(&mut expected, item);
                    None
                }
                Err(error) => Some(error),
            })
            .unwrap();
        assert_eq!(expected.last(), Some(&Observed::Message("stop:7".into())));
        let mut bytes = plan.transform_bytes(&memory).unwrap();
        let mut actual = Vec::new();
        // The trailing invalid input is never processed after termination.
        let input = input.to_owned() + "!";
        let mut operation = bytes.push(input.as_bytes()).unwrap();
        loop {
            match operation.next().unwrap() {
                Ok(item) => observe(&mut actual, item),
                Err(error) => {
                    assert_eq!(error, expected_error);
                    break;
                }
            }
        }
        assert_eq!(operation.next(), None);
        assert_eq!(operation.next(), None);
        drop(operation);
        assert_eq!(actual, expected);
        assert_eq!(bytes.push(b"").unwrap_err(), expected_error);
        assert_eq!(bytes.finish().unwrap_err(), expected_error);
        let mut events = plan.transform_events(&memory).unwrap();
        let mut reader = StringEventReader::from_str("<items><item id='7'/></items>");
        let mut actual = Vec::new();
        'events: while let Some(event) = reader.next_event() {
            let event = event.unwrap();
            let mut operation = events.push(&event).unwrap();
            for item in operation.by_ref() {
                match item {
                    Ok(item) => observe(&mut actual, item),
                    Err(error) => {
                        assert_eq!(error, expected_error);
                        assert_eq!(operation.next(), None);
                        break 'events;
                    }
                }
            }
        }
        assert_eq!(actual, expected);
        assert_eq!(
            events
                .push(&XmlEvent::new(EventKind::EndDocument))
                .unwrap_err(),
            expected_error
        );
        assert_eq!(events.finish().unwrap_err(), expected_error);
    }

    #[test]
    fn unsupported_message_attributes_and_bodies_fail_before_input() {
        for message in [
            r#"<xsl:message terminate="true">bad</xsl:message>"#,
            r#"<xsl:message unknown="yes">bad</xsl:message>"#,
            r#"<xsl:message><xsl:apply-templates select="items/item"/></xsl:message>"#,
            r#"<xsl:message><xsl:if test="true()">bad</xsl:if></xsl:message>"#,
            r#"<xsl:message><xsl:value-of select="@id"/></xsl:message>"#,
            r#"<xsl:message><xsl:value-of select="name"/></xsl:message>"#,
        ] {
            let xml = stylesheet(
                &format!(r#"<out>{message}<xsl:apply-templates select="items/item"/></out>"#),
                "<row/>",
            );
            assert!(
                StylesheetForStreaming::compile(
                    Document::parse(StringEventReader::from_str(&xml)).unwrap()
                )
                .and_then(CompilationStep::<_, CompilationError>::into_result)
                .is_err(),
                "{message}"
            );
        }
        for body in [
            r"<xsl:apply-templates/>",
            r#"<xsl:value-of select="../name"/>"#,
            r#"<xsl:text disable-output-escaping="yes">bad</xsl:text>"#,
            r#"<e attr="{name}"/>"#,
        ] {
            let xml = stylesheet(
                r#"<out><xsl:apply-templates select="items/item"/></out>"#,
                &format!("<row><xsl:message>{body}</xsl:message></row>"),
            );
            assert!(
                StylesheetForStreaming::compile(
                    Document::parse(StringEventReader::from_str(&xml)).unwrap()
                )
                .and_then(CompilationStep::<_, CompilationError>::into_result)
                .is_err(),
                "{body}"
            );
        }
    }

    #[test]
    fn long_messages_are_not_chunk_limited_and_survive_early_drop() {
        let value = "é&".repeat(6000);
        let xml = stylesheet(
            r#"<out><xsl:apply-templates select="items/item"/></out>"#,
            r#"<row><xsl:message><xsl:value-of select="name"/></xsl:message><xsl:message>second</xsl:message></row>"#,
        );
        let plan = plan(&xml);
        let memory = memory();
        let held;
        {
            let input = format!(
                "<items><item><name>{}</name></item></items>",
                value.replace('&', "&amp;")
            );
            let mut session = plan.transform_bytes(&memory).unwrap();
            let mut operation = session.push(input.as_bytes()).unwrap();
            held = loop {
                if let TransformationItem::Message(message) = operation.next().unwrap().unwrap() {
                    break message;
                }
            };
            drop(operation);
            assert!(session.finish().unwrap_err().to_string().contains("cancel"));
        };
        assert_eq!(held, value);
    }

    #[test]
    fn one_push_suspends_between_messages_and_output_across_await() {
        use std::future::{Future, poll_fn};
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};

        async fn wait() {
            let mut pending = true;
            poll_fn(|_| {
                if pending {
                    pending = false;
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
        }
        let xml = stylesheet(
            r#"<out><xsl:apply-templates select="items/item"/></out>"#,
            r"<row>pre<xsl:message>first</xsl:message><xsl:message>second</xsl:message>post</row>",
        );
        let plan = plan(&xml);
        let memory = memory();
        let input = "<items><item/></items>";
        let mut expected = Vec::new();
        let sheet = compile(&xml);
        let source = Document::parse(StringEventReader::from_str(input)).unwrap();
        for item in sheet.transform(&source, &memory) {
            observe(&mut expected, item.unwrap());
        }
        for mode in 0..3 {
            let mut task = pin!(async {
                let mut items = Vec::new();
                if mode == 0 {
                    for item in sheet.transform(&source, &memory) {
                        let item = item.unwrap();
                        wait().await;
                        observe(&mut items, item);
                    }
                } else if mode == 1 {
                    let mut session = plan.transform_events(&memory).unwrap();
                    let mut reader = StringEventReader::from_str(input);
                    while let Some(event) = reader.next_event() {
                        let event = event.unwrap();
                        for item in session.push(&event).unwrap() {
                            let item = item.unwrap();
                            wait().await;
                            observe(&mut items, item);
                        }
                    }
                    session.finish().unwrap();
                } else {
                    let mut session = plan.transform_bytes(&memory).unwrap();
                    for item in session.push(input.as_bytes()).unwrap() {
                        let item = item.unwrap();
                        wait().await;
                        observe(&mut items, item);
                    }
                    for item in session.finish().unwrap() {
                        let item = item.unwrap();
                        wait().await;
                        observe(&mut items, item);
                    }
                }
                items
            });
            let mut context = Context::from_waker(Waker::noop());
            let mut suspensions = 0;
            loop {
                match task.as_mut().poll(&mut context) {
                    Poll::Ready(items) => {
                        assert_eq!(items, expected);
                        assert!(suspensions >= 4);
                        break;
                    }
                    Poll::Pending => suspensions += 1,
                }
            }
        }
    }

    fn parts(
        items: impl Iterator<Item = exemel::Result<TransformationItem>>,
    ) -> (Vec<u8>, Vec<String>) {
        let mut output = Vec::new();
        let mut messages = Vec::new();
        for item in items {
            match item.unwrap() {
                TransformationItem::Output(mut bytes) => {
                    bytes.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                TransformationItem::Message(message) => messages.push(message),
                TransformationItem::Document(_) => panic!("unexpected request"),
            }
        }
        (output, messages)
    }

    #[test]
    fn wrapper_and_record_prefix_messages_match_general_results() {
        let xml = stylesheet(
            r#"<out><xsl:message><xsl:text> wrapper </xsl:text><e>before</e></xsl:message><xsl:apply-templates select="items/item"/></out>"#,
            r#"<xsl:message>record-before</xsl:message><row><xsl:value-of select="@id"/></row>"#,
        );
        let source =
            Document::parse(StringEventReader::from_str("<items><item id='7'/></items>")).unwrap();
        let memory = memory();
        let sheet = compile(&xml);
        let plan = plan(&xml);
        let expected = parts(sheet.transform(&source, &memory));
        let mut bytes = plan.transform_bytes(&memory).unwrap();
        let (mut output, mut messages) =
            parts(bytes.push(b"<items><item id='7'/></items>").unwrap());
        let (tail, tail_messages) = parts(bytes.finish().unwrap());
        output.extend(tail);
        messages.extend(tail_messages);
        assert_eq!((output, messages), expected);
        assert_eq!(expected.0, b"<out><row>7</row></out>");
        assert_eq!(expected.1, [" wrapper before", "record-before"]);
    }

    #[test]
    fn message_text_is_independent_of_the_result_serialization_method() {
        for method in ["xml", "html", "text"] {
            let xml = stylesheet(
                r#"<out><xsl:apply-templates select="items/item"/></out>"#,
                r#"<row>before<xsl:message><e>é&amp;&lt;<xsl:value-of select="@id"/></e></xsl:message>after</row>"#,
            ).replace("method=\"xml\"", &format!("method=\"{method}\""));
            let source =
                Document::parse(StringEventReader::from_str("<items><item id='7'/></items>"))
                    .unwrap();
            let memory = memory();
            let sheet = compile(&xml);
            let plan = plan(&xml);
            let expected = parts(sheet.transform(&source, &memory));
            assert_eq!(expected.1, ["é&<7"]);
            assert!(
                !expected
                    .0
                    .windows("é".len())
                    .any(|bytes| bytes == "é".as_bytes())
            );
            let mut session = plan.transform_bytes(&memory).unwrap();
            let (mut output, messages) =
                parts(session.push(b"<items><item id='7'/></items>").unwrap());
            let (tail, tail_messages) = parts(session.finish().unwrap());
            assert_eq!(tail_messages, Vec::<String>::new());
            output.extend(tail);
            assert_eq!((output, messages), expected);
            let mut reader = StringEventReader::from_str("<items><item id='7'/></items>");
            let mut session = plan.transform_events(&memory).unwrap();
            let mut output = Vec::new();
            let mut messages = Vec::new();
            while let Some(event) = reader.next_event() {
                let event = event.unwrap();
                let (bytes, current) = parts(session.push(&event).unwrap());
                output.extend(bytes);
                messages.extend(current);
            }
            session.finish().unwrap();
            assert_eq!((output, messages), expected);
        }
    }

    #[test]
    fn delivered_messages_survive_later_input_errors() {
        let xml = stylesheet(
            r#"<out><xsl:apply-templates select="items/item"/></out>"#,
            r"<row><xsl:message>delivered</xsl:message></row>",
        );
        let plan = plan(&xml);
        let memory = memory();
        let mut session = plan.transform_bytes(&memory).unwrap();
        let mut messages = Vec::new();
        for item in session.push(b"<items><item/>").unwrap() {
            if let TransformationItem::Message(message) = item.unwrap() {
                messages.push(message);
            }
        }
        assert_eq!(messages, ["delivered"]);
        let mut operation = session.finish().unwrap();
        let error = loop {
            if let Err(error) = operation.next().unwrap() {
                break error;
            }
        };
        assert_eq!(operation.next(), None);
        assert_eq!(operation.next(), None);
        drop(operation);
        assert_eq!(error.category(), ErrorCategory::InvalidInput);
        assert_eq!(messages, ["delivered"]);
    }

    #[test]
    fn dropping_after_the_last_message_cancels_finalization() {
        let xml = stylesheet(
            r#"<out><xsl:apply-templates select="items/item"/></out><xsl:message>last</xsl:message>"#,
            "<row/>",
        );
        let plan = plan(&xml);
        let memory = memory();
        let mut session = plan.transform_bytes(&memory).unwrap();
        for item in session.push(b"<items/>").unwrap() {
            item.unwrap();
        }
        let mut operation = session.finish().unwrap();
        let held = loop {
            if let TransformationItem::Message(message) = operation.next().unwrap().unwrap() {
                break message;
            }
        };
        drop(operation);
        assert_eq!(held, "last");
    }

    #[test]
    fn event_message_survives_cancellation_and_all_input_lifetimes() {
        let held = {
            let xml = stylesheet(
                r#"<xsl:message>first</xsl:message><out><xsl:apply-templates select="items/item"/></out>"#,
                "<row/>",
            );
            let plan = plan(&xml);
            let memory = memory();
            let mut session = plan.transform_events(&memory).unwrap();
            let event = XmlEvent::new(EventKind::StartDocument { declaration: None });
            let mut items = session.push(&event).unwrap();
            let TransformationItem::Message(message) = items.next().unwrap().unwrap() else {
                panic!("root message must precede output");
            };
            drop(items);
            let error = session.finish().unwrap_err();
            assert!(error.to_string().contains("cancel"));
            message
        };
        assert_eq!(held, "first");
    }
}
