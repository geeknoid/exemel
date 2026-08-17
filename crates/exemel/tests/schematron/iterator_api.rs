#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use core::future::poll_fn;
use core::mem;

use core::pin::pin;
use core::task::{Context, Poll, Waker};
use exemel::dom::ReadOnlyDocument;
use exemel::schematron::ValidationMessage;
use exemel::schematron::{Schematron, ValidationItem, ValidationOptions, ValidationReport};
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, Position};

fn compile(source: &str) -> Schematron {
    Schematron::compile(ReadOnlyDocument::parse(StringEventReader::from_str(source)).unwrap())
        .unwrap()
        .into_result()
        .unwrap()
}

#[test]
fn pattern_documents_resolve_nested_xml_base_before_requesting_auxiliary_trees() {
    let schema = compile(
        r#"<schema xml:base="schemas/">
          <title>Policy<!--ignored--><?metadata ignored?></title>
          <pattern xml:base="aux/" documents="'data.xml'">
            <rule context="aux"><report test="true()">matched</report></rule>
          </pattern>
        </schema>"#,
    );
    let document = ReadOnlyDocument::parse(StringEventReader::from_str("<root/>")).unwrap();
    let mut requests = Vec::new();
    let mut messages = Vec::new();
    for item in schema.validate(&document) {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                requests.push(request.location().to_string());
                request
                    .provide(
                        ReadOnlyDocument::parse(StringEventReader::from_str("<aux/>")).unwrap(),
                    )
                    .unwrap();
            }
            ValidationItem::Message(message) => messages.push(message.text().to_string()),
        }
    }
    assert_eq!(requests, ["schemas/aux/data.xml"]);
    assert_eq!(messages, ["matched"]);
}

#[test]
fn auxiliary_appends_keep_saved_fragment_names_ids_and_uri_order() {
    let schema = compile(
        r#"<schema>
        <ns prefix="f" uri="urn:fragment"/>
        <let name="fragment"><f:item xmlns:f="urn:fragment" xml:id="same">fragment</f:item></let>
        <let name="saved" value="document('first')/aux/*"/>
        <pattern><rule context="r"><report test="true()">local</report></rule></pattern>
        <pattern documents="/r/ref"><rule context="aux"><report test="true()">
          <value-of select="concat(namespace-uri(id('same')), ':', id('same'), ':',
            namespace-uri($saved), ':', $saved, ':', namespace-uri($fragment/f:item),
            ':', $fragment/f:item, ':', count(id('same') | $fragment/f:item), ':', count($saved | $saved))"/>
        </report></rule></pattern>
        </schema>"#,
    );
    let primary = ReadOnlyDocument::parse(StringEventReader::from_str("<r xmlns:p='urn:primary'><p:item xml:id='same'>primary</p:item><ref>second</ref><ref>third</ref><ref>first</ref><ref>second</ref></r>"))
    .unwrap();
    let mut requests = Vec::new();
    let mut messages = Vec::new();
    let mut validation = schema.validate(&primary);
    for item in validation.by_ref() {
        match item.unwrap() {
            ValidationItem::Document(request) => {
                let uri = request.location().to_string();
                let document = ReadOnlyDocument::parse(StringEventReader::from_str(
                    &(format!(
                        "<aux xmlns:p='urn:{uri}'><p:item xml:id='same'>{uri}</p:item></aux>"
                    )),
                ))
                .unwrap();
                requests.push(uri);
                request.provide(document).unwrap();
            }
            ValidationItem::Message(message) => messages.push(message.text().to_string()),
        }
    }
    assert_eq!(requests, ["first", "second", "third"]);
    assert_eq!(
        messages,
        [
            "local",
            "urn:second:second:urn:first:first:urn:fragment:fragment:2:1",
            "urn:third:third:urn:first:first:urn:fragment:fragment:2:1",
            "urn:first:first:urn:first:first:urn:fragment:fragment:2:1",
            "urn:second:second:urn:first:first:urn:fragment:fragment:2:1",
        ],
    );
    assert!(validation.next().is_none());
}

fn run(future: impl Future<Output = ()>) -> usize {
    let mut future = pin!(future);
    let mut pending = 0;
    while future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending()
    {
        pending += 1;
        assert!(pending < 100);
    }
    pending
}

async fn suspend() {
    let mut first = true;
    poll_fn(|cx| {
        if mem::take(&mut first) {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

#[test]
fn document_findings_precede_later_requests_and_errors_without_replay() {
    let schema = compile(
        r#"<schema>
      <pattern documents="/r/ref"><rule context="aux"><assert test="@ok">external</assert></rule></pattern>
      <pattern><rule context="b"><report test="true()">b first pattern</report></rule></pattern>
      <pattern><rule context="a|b"><assert test="false()"><name/></assert></rule></pattern>
    </schema>"#,
    );
    let doc = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<r><a/><b/><ref>one.xml</ref><ref>two.xml</ref><ref>one.xml</ref></r>",
    ))
    .unwrap();
    let mut validation = schema.validate(&doc);
    let mut messages = Vec::new();
    let mut locations = Vec::new();
    assert!(
        run(async {
            for item in validation.by_ref() {
                match item.unwrap() {
                    ValidationItem::Message(message) => {
                        messages.push(message);
                        suspend().await;
                    }
                    ValidationItem::Document(request) => {
                        assert_eq!(messages.len(), if locations.is_empty() { 3 } else { 4 });
                        locations.push(request.location().to_string());
                        suspend().await;
                        request
                            .provide(
                                ReadOnlyDocument::parse(StringEventReader::from_str("<aux/>"))
                                    .unwrap(),
                            )
                            .unwrap();
                    }
                }
            }
        }) >= 7
    );
    assert_eq!(locations, ["one.xml", "two.xml"]);
    assert_eq!(
        messages
            .iter()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        [
            "a",
            "b first pattern",
            "b",
            "external",
            "external",
            "external"
        ]
    );
    let report: ValidationReport = messages.into_iter().collect();
    assert!(!report.is_valid());
    assert!(report.to_svrl().unwrap().contains("successful-report"));
    assert!(validation.next().is_none());

    let mut validation = schema.validate(&doc);
    for _ in 0..3 {
        assert!(matches!(
            validation.next().unwrap().unwrap(),
            ValidationItem::Message(_)
        ));
    }
    let ValidationItem::Document(request) = validation.next().unwrap().unwrap() else {
        panic!("request")
    };
    let error = Error::invalid_encoding(Position::new(9, 2, 3)).with_context("original");
    assert_eq!(request.fail(error.clone()).unwrap_err(), error);
    assert_eq!(validation.next().unwrap().unwrap_err(), error);
    assert!(validation.next().is_none());
}

#[test]
fn document_requests_cancel_after_drop_or_unanswered_advance() {
    let schema = compile(
        r#"<schema><pattern documents="'aux.xml'"><rule context="aux">
      <report test="true()">found</report></rule></pattern></schema>"#,
    );
    let main = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut validation = schema.validate(&main);
    let ValidationItem::Document(request) = validation.next().unwrap().unwrap() else {
        panic!("request")
    };
    drop(validation);
    assert!(
        request
            .provide(ReadOnlyDocument::parse(StringEventReader::from_str("<aux/>")).unwrap())
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );

    let mut validation = schema.validate(&main);
    let ValidationItem::Document(request) = validation.next().unwrap().unwrap() else {
        panic!("request")
    };
    assert!(
        validation
            .next()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("not answered")
    );
    assert!(validation.next().is_none());
    assert!(
        request
            .unavailable()
            .unwrap_err()
            .to_string()
            .contains("cancelled")
    );

    let mut validation = schema.validate(&main);
    let ValidationItem::Document(request) = validation.next().unwrap().unwrap() else {
        panic!("request")
    };
    drop(request);
    validation.next().unwrap().unwrap_err();
    assert!(validation.next().is_none());
}

#[test]
fn document_configuration_is_lazy_and_options_are_not_borrowed() {
    let schema = compile("<schema/>");
    let main = ReadOnlyDocument::parse(StringEventReader::from_str("<r/>")).unwrap();
    let mut validation = {
        let options = ValidationOptions::new().with_phase("missing");
        schema.validate_with_options(&main, options)
    };
    assert!(
        validation
            .next()
            .unwrap()
            .unwrap_err()
            .to_string()
            .contains("unknown validation phase")
    );
    assert!(validation.next().is_none());
    assert!(validation.next().is_none());
}

#[test]
fn auxiliary_findings_keep_document_order_within_each_uri_occurrence() {
    let schema = compile(
        r#"<schema>
      <pattern documents="/r/ref">
        <rule context="b"><report test="true()">b</report></rule>
        <rule context="a"><report test="true()">a</report></rule>
      </pattern>
      <pattern><rule context="r"><report test="true()">local</report></rule></pattern>
      <pattern documents="'one.xml'"><rule context="aux"><report test="true()">last pattern</report></rule></pattern>
    </schema>"#,
    );
    let main = ReadOnlyDocument::parse(StringEventReader::from_str(
        "<r><ref>one.xml</ref><ref>two.xml</ref><ref>one.xml</ref></r>",
    ))
    .unwrap();
    let mut messages = Vec::new();
    let mut requests = Vec::new();
    for item in schema.validate(&main) {
        match item.unwrap() {
            ValidationItem::Message(message) => messages.push(message),
            ValidationItem::Document(request) => {
                requests.push(request.location().to_string());
                request
                    .provide(
                        ReadOnlyDocument::parse(StringEventReader::from_str("<aux><a/><b/></aux>"))
                            .unwrap(),
                    )
                    .unwrap();
            }
        }
    }
    assert_eq!(requests, ["one.xml", "two.xml"]);
    assert_eq!(
        messages
            .iter()
            .map(ValidationMessage::text)
            .collect::<Vec<_>>(),
        ["local", "a", "b", "a", "b", "a", "b", "last pattern"]
    );
    let report: ValidationReport = messages.into_iter().collect();
    assert!(report.is_valid());
}

#[cfg(feature = "std")]
mod streaming {
    use super::*;
    use exemel::ErrorCategory;
    use exemel::model::EventKind;
    use exemel::model::XmlEvent;
    use exemel::schematron::{SchematronForStreaming, ValidationMessages};

    const SOURCE: &str = r#"<schema><pattern><rule context="item">
      <assert test="@ok">first</assert><report test="true()">second</report>
    </rule></pattern></schema>"#;

    fn checked() -> SchematronForStreaming {
        SchematronForStreaming::compile(
            ReadOnlyDocument::parse(StringEventReader::from_str(SOURCE)).unwrap(),
        )
        .unwrap()
        .into_result()
        .unwrap()
    }

    fn drain(messages: ValidationMessages<'_>) {
        for message in messages {
            message.unwrap();
        }
    }

    #[test]
    fn byte_messages_suspend_before_later_input_error_and_keep_original_error() {
        let checked = checked();
        let mut session = checked.byte_validator();
        assert!(format!("{session:?}").contains("failure: None"));
        let mut messages = session.push(b"<root><item/><broken></mismatch>").unwrap();
        assert!(format!("{messages:?}").contains("finished: false"));
        assert_eq!(messages.next().unwrap().unwrap().text(), "first");
        assert_eq!(messages.next().unwrap().unwrap().text(), "second");
        let error = messages.next().unwrap().unwrap_err();
        assert!(messages.next().is_none());
        assert!(messages.next().is_none());
        drop(messages);
        assert_eq!(session.push(b"").unwrap_err(), error);
        assert_eq!(session.finish().unwrap_err(), error);
    }

    #[test]
    fn dropping_unpolled_partial_or_last_message_cancels_both_session_types() {
        let checked = checked();
        for count in 0..=2 {
            let mut session = checked.byte_validator();
            let mut messages = session.push(b"<item/>").unwrap();
            for _ in 0..count {
                messages.next().unwrap().unwrap();
            }
            drop(messages);
            let error = session.push(b"").unwrap_err();
            assert!(error.to_string().contains("cancelled"));
            assert_eq!(session.finish().unwrap_err(), error);

            let mut session = checked.validate_events();
            drain(
                session
                    .push(&XmlEvent::new(EventKind::StartDocument {
                        declaration: None,
                    }))
                    .unwrap(),
            );
            let mut reader = StringEventReader::from_str("<item/>");
            reader.next_event().unwrap().unwrap();
            let event = reader.next_event().unwrap().unwrap();
            let mut messages = session.push(&event).unwrap();
            for _ in 0..count {
                messages.next().unwrap().unwrap();
            }
            drop(messages);
            let error = session.push(&event).unwrap_err();
            assert!(error.to_string().contains("cancelled"));
            assert_eq!(session.finish().unwrap_err(), error);
        }
        let mut session = checked.byte_validator();
        drop(session.push(b"").unwrap());
        session.finish().unwrap_err();
        let mut session = checked.byte_validator();
        drain(session.push(b"<item/>").unwrap());
        drop(session.finish().unwrap());
    }

    #[test]
    fn messages_can_be_awaited_across_byte_chunks_and_event_pushes() {
        let checked = checked();
        let mut bytes = checked.byte_validator();
        let mut texts = Vec::new();
        assert_eq!(
            run(async {
                for chunk in [
                    b"<root><item/>".as_slice(),
                    b"<item ok='yes'/></root>".as_slice(),
                ] {
                    for message in bytes.push(chunk).unwrap() {
                        let message = message.unwrap();
                        suspend().await;
                        texts.push(message.text().to_string());
                    }
                    suspend().await;
                }
                for message in bytes.finish().unwrap() {
                    message.unwrap();
                }
            }),
            5
        );
        assert_eq!(texts, ["first", "second", "second"]);

        let mut events = checked.validate_events();
        let mut reader = StringEventReader::from_str("<root><item/><item ok='yes'/></root>");
        let mut actual = Vec::new();
        assert_eq!(
            run(async {
                while let Some(event) = reader.next_event() {
                    let event = event.unwrap();
                    for message in events.push(&event).unwrap() {
                        let message = message.unwrap();
                        suspend().await;
                        actual.push(message.text().to_string());
                    }
                }
            }),
            3
        );
        events.finish().unwrap();
        assert_eq!(actual, texts);
    }

    #[test]
    fn byte_completion_errors_are_yielded_once_then_sticky() {
        let checked = checked();
        for bytes in [
            b"<root>".as_slice(),
            b"\xff\xfe\x3c".as_slice(),
            b"".as_slice(),
        ] {
            let mut session = checked.byte_validator();
            drain(session.push(bytes).unwrap());
            let mut completion = session.finish().unwrap();
            let error = completion.next().unwrap().unwrap_err();
            assert!(completion.next().is_none());
            drop(completion);
            assert_eq!(error.category(), ErrorCategory::InvalidInput);
        }
    }

    #[test]
    fn event_operational_errors_are_yielded_once_then_sticky() {
        let checked = checked();
        let mut events = checked.validate_events();
        assert!(format!("{events:?}").contains("failure: None"));
        let invalid = XmlEvent::new(EventKind::EndDocument);
        let mut messages = events.push(&invalid).unwrap();
        let error = messages.next().unwrap().unwrap_err();
        assert!(messages.next().is_none());
        assert!(messages.next().is_none());
        drop(messages);
        assert!(format!("{events:?}").contains("failure: Some"));
        assert_eq!(events.push(&invalid).unwrap_err(), error);
        assert_eq!(events.finish().unwrap_err(), error);
    }
}
