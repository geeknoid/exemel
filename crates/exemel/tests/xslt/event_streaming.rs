#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use exemel::stream::adapters::StringEventReader;

use exemel::dom::Document;
use exemel::model::EventKind;
use exemel::xslt::{StylesheetForStreaming, TransformationItem};

fn compile(terminate: bool) -> StylesheetForStreaming {
    StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(&(format!(
            r#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
              <xsl:output method="xml" omit-xml-declaration="yes"/>
              <xsl:template match="/"><out><xsl:apply-templates select="r/item"/></out></xsl:template>
              <xsl:template match="item"><v><xsl:value-of select="@id"/>
                <xsl:message terminate="{}">message: <xsl:value-of select="@id"/></xsl:message>
              </v></xsl:template>
            </xsl:stylesheet>"#,
            if terminate { "yes" } else { "no" }
        ))))
        .unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap()
}

#[test]
fn event_output_and_messages_work_without_byte_adapters() {
    let schema = compile(false);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut transform = schema.transform_events(&memory).unwrap();
    let mut reader = StringEventReader::from_str("<r><item id='é😀'/></r>");
    let mut output = Vec::new();
    let mut messages = Vec::new();
    while let Some(event) = reader.next_event() {
        for item in transform.push(&event.unwrap()).unwrap() {
            match item.unwrap() {
                TransformationItem::Output(mut chunk) => {
                    chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
                }
                TransformationItem::Message(message) => messages.push(message),
                TransformationItem::Document(request) => {
                    panic!("unexpected request: {request:?}")
                }
            }
        }
    }
    transform.finish().unwrap();
    drop(schema);
    drop(memory);
    assert_eq!(output, "<out><v>é😀</v></out>".as_bytes());
    assert_eq!(messages, ["message: é😀"]);
}

#[test]
fn termination_delivers_its_message_before_a_sticky_error() {
    let schema = compile(true);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut transform = schema.transform_events(&memory).unwrap();
    let mut reader = StringEventReader::from_str("<r><item id='1'/></r>");
    let mut messages = Vec::new();
    let mut failure = None;
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        let mut items = transform.push(&event).unwrap();
        while let Some(item) = items.next() {
            match item {
                Ok(TransformationItem::Output(_)) => {}
                Ok(TransformationItem::Message(message)) => messages.push(message),
                Ok(TransformationItem::Document(request)) => {
                    panic!("unexpected request: {request:?}")
                }
                Err(error) => {
                    failure = Some(error);
                    assert!(items.next().is_none());
                    assert!(items.next().is_none());
                    break;
                }
            }
        }
        if failure.is_some() {
            break;
        }
    }
    assert_eq!(messages, ["message: 1"]);
    let error = failure.unwrap();
    assert!(error.to_string().contains("terminated"));
    assert_eq!(transform.finish().unwrap_err(), error);
}

#[test]
fn checks_event_boundaries_and_matching_names() {
    use crate::owned_events::{event_fixture, reborrow};
    use exemel::xslt;
    const STYLESHEET: &str = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:output method="xml" omit-xml-declaration="yes"/>
        <xsl:template match="/"><out><xsl:apply-templates select="root/row"/></out></xsl:template>
        <xsl:template match="row"><value><xsl:value-of select="@id"/></value></xsl:template>
        </xsl:stylesheet>"#;

    use exemel::stream::adapters::StringEventReader;

    use exemel::{ErrorCategory, model::XmlEvent};
    let sheet = xslt::StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(STYLESHEET)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let memory = bytesbuf::mem::GlobalPool::new();
    event_fixture!(original, "<root><row/></root>");
    for case in 0..4 {
        let mut events: Vec<_> = original.iter().map(reborrow).collect();
        match case {
            0 => {
                events.remove(0);
            }
            1 => {
                events.insert(
                    1,
                    XmlEvent::new(EventKind::StartDocument { declaration: None }),
                );
            }
            2 => events.swap(3, 4),
            _ => events.push(XmlEvent::new(EventKind::EndDocument)),
        }
        let mut session = sheet.transform_events(&memory).unwrap();
        let error = events
            .iter()
            .find_map(|event| {
                session
                    .push(event)
                    .and_then(Iterator::collect::<exemel::Result<Vec<_>>>)
                    .err()
            })
            .expect("invalid sequence must fail");
        assert_eq!(
            error.category(),
            if case == 3 {
                ErrorCategory::InvalidState
            } else {
                ErrorCategory::InvalidInput
            }
        );
        assert_eq!(
            session
                .push(&XmlEvent::new(EventKind::EndDocument))
                .unwrap_err(),
            error
        );
        assert_eq!(session.finish().unwrap_err(), error);
    }
}
