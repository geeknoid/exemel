//! Mixed content order, capture policies, limits, and lossless misc output.
#![expect(clippy::unwrap_used, clippy::panic, reason = "contract assertions")]

use core::iter;
use std::collections::BTreeMap;

use core::cmp::Ordering;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementMut;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementRef;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Navigator;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::NodeMut;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::NodeRef;
use exemel::model::EventKind;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
use exemel::serialization;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{
    BufferedElement, Content, FromXmlElement, MixedContent, OwnedName, PreserveContent,
    ToXmlElement,
};
use exemel::serialization::{Context, Error, FromXmlEvents, Limit, Limits, ToXmlEvents};
use exemel::stream::adapters::StringEventReader;
use std::collections::HashMap;

#[cfg(feature = "readwrite-dom")]
use crate::support::invalid_misc;

#[test]
fn mixed_state_joins_cdata_and_preserves_input_budget_errors() {
    use exemel::model::{EventKind, XmlEvent};
    use exemel::serialization::{Content, ElementState, MixedContent, PreserveContent};
    let mut context = Context::new(Limits::default());
    let mut state = MixedContent::<u32, PreserveContent>::element_state();
    for event in [
        XmlEvent::start_element(XmlName::new("v")),
        XmlEvent::new(EventKind::CData("first")),
        XmlEvent::new(EventKind::CData("second")),
    ] {
        state.push_event(&event, &mut context).unwrap();
    }
    let value = state
        .push_event(&XmlEvent::end_element(XmlName::new("v")), &mut context)
        .unwrap()
        .unwrap();
    assert!(matches!(value.items(), [Content::CData(text)] if text == "firstsecond"));
    let mut state = MixedContent::<u32, PreserveContent>::element_state();
    state
        .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    assert_eq!(
        state
            .push_event(&XmlEvent::new(EventKind::EndDocument), &mut context)
            .unwrap_err()
            .to_string(),
        "[0]: unexpected mixed content",
    );
    for (limits, event, expected) in [
        (
            Limits::default().with_collection_entries(0),
            XmlEvent::text("value"),
            Limit::CollectionEntries,
        ),
        (
            Limits::default().with_scalar_bytes(3),
            XmlEvent::new(EventKind::ProcessingInstruction {
                target: "run",
                data: "x",
            }),
            Limit::ScalarBytes,
        ),
    ] {
        let mut context = Context::new(limits);
        let mut state = MixedContent::<u32, PreserveContent>::element_state();
        state
            .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
            .unwrap();
        assert!(
            matches!(state.push_event(&event, &mut context).unwrap_err().cause(), Error::LimitExceeded { limit, .. } if *limit == expected)
        );
    }
}

#[test]
fn child_element_source_errors_carry_the_item_index() {
    use exemel::serialization::{Content, MixedContent, OwnedName};
    let value = MixedContent::<String>::new(vec![
        Content::Text("a".into()),
        Content::Element {
            name: OwnedName::new(XmlName::new("b")),
            value: "too long".into(),
        },
    ]);
    let mut encoder =
        value.encoder_with_limits(XmlName::new("p"), Limits::default().with_scalar_bytes(4));
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the oversized child text must fail"),
            Err(error) => break error,
        }
    };
    assert!(error.to_string().starts_with("[1]: "), "{error}");
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn mixed_dom_reading_checks_text_entries_and_combined_instruction_bytes() {
    for (xml, limits, expected) in [
        (
            "<v>text</v>",
            Limits::default().with_collection_entries(0),
            Limit::CollectionEntries,
        ),
        (
            "<v><?run x?></v>",
            Limits::default().with_scalar_bytes(3),
            Limit::ScalarBytes,
        ),
    ] {
        let error =
            MixedContent::<u32, PreserveContent>::from_xml_with_limits(xml, limits).unwrap_err();
        assert!(matches!(error.cause(), Error::LimitExceeded { limit, .. } if *limit == expected));
    }
}

#[derive(Debug)]
struct Bold(u32);

impl FromXmlEvents for Bold {
    const ROOT_LOCAL: Option<&'static str> = Some("b");
    fn element_state() -> impl serialization::ElementState<Self> {
        let mut state = u32::element_state();
        serialization::PublicState::new(move |event: &XmlEvent<'_, '_>, context: &mut Context| {
            serialization::ElementState::push_event(&mut state, event, context)
                .map(|value| value.map(Self))
        })
    }
}

impl ToXmlEvents for Bold {
    fn element_source<'a>(&'a self, name: XmlName<'a>) -> impl serialization::EventSource + 'a {
        self.0.element_source(name)
    }
}

#[cfg(feature = "readwrite-dom")]
impl FromXmlElement for Bold {
    const ROOT_LOCAL: Option<&'static str> = Some("b");
    fn from_xml_element_with_context<S: Navigator + ?Sized>(
        elem: ElementRef<'_, S>,
        context: &mut Context,
    ) -> Result<Self, Error> {
        u32::from_xml_element_with_context(elem, context).map(Self)
    }
}

#[cfg(feature = "readwrite-dom")]
impl ToXmlElement for Bold {
    fn append_xml_element_with_context<'a>(
        &self,
        parent: &'a mut NodeMut<'_>,
        name: XmlName<'_>,
        context: &mut Context,
    ) -> Result<ElementMut<'a>, Error> {
        self.0
            .append_xml_element_with_context(parent, name, context)
    }
    fn write_xml_element_with_context(
        &self,
        name: XmlName<'_>,
        out: &mut String,
        context: &mut Context,
    ) -> Result<(), Error> {
        self.0.write_xml_element_with_context(name, out, context)
    }
}

#[test]
fn preserves_order_and_joins_fragmented_text() {
    use exemel::serialization::{Content, MixedContent};
    use exemel::stream::{ByteReader, ReaderItem};
    type Mixed = MixedContent<Bold>;
    let xml = "<p>before<b>2</b>middle<b>3</b>after</p>";
    let mut decoder = Mixed::decoder();
    let mut reader = ByteReader::new();
    for byte in xml.as_bytes().chunks(1) {
        let mut events = reader.push(byte).unwrap();
        while let Some(item) = events.next_item() {
            if let ReaderItem::Event(event) = item.unwrap() {
                decoder.push(&event).unwrap();
            }
        }
    }
    let mut events = reader.finish().unwrap();
    while let Some(item) = events.next_item() {
        if let ReaderItem::Event(event) = item.unwrap() {
            decoder.push(&event).unwrap();
        }
    }
    let content = decoder.finish().unwrap();
    assert!(
        matches!(content.items(), [Content::Text(a), Content::Element { value: Bold(2), .. }, Content::Text(b), Content::Element { value: Bold(3), .. }, Content::Text(c)] if a == "before" && b == "middle" && c == "after")
    );
    let mut source = content.encoder(XmlName::new("p"));
    let mut decoder = Mixed::decoder();
    while let Some(frame) = source.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap().items().len(), 5);
    #[cfg(feature = "readwrite-dom")]
    {
        assert_eq!(Mixed::from_xml(xml).unwrap().items().len(), 5);
        assert_eq!(
            Mixed::from_xml(content.to_xml_element_string(XmlName::new("p")).unwrap())
                .unwrap()
                .items()
                .len(),
            5
        );
        let doc = content.to_xml_document(XmlName::new("p")).unwrap();
        assert_eq!(
            Mixed::from_xml_element(doc.document_element().unwrap())
                .unwrap()
                .items()
                .len(),
            5
        );
    }
}

#[test]
fn capture_is_explicit_and_preserves_misc_and_unknown_content() {
    use exemel::serialization::{Content, MixedContent, PreserveContent};
    type Capture = MixedContent<Bold, PreserveContent>;
    let xml = "<p>a<![CDATA[b]]><!--note--><?pi data?><other a=\"v\"/>c</p>";
    let value = <Capture as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(xml),
    )
    .unwrap();
    assert!(
        matches!(value.items(), [Content::Text(a), Content::CData(b), Content::Comment(note), Content::ProcessingInstruction { target, data }, Content::Unknown(other), Content::Text(c)] if a == "a" && b == "b" && note == "note" && target == "pi" && data == "data" && other.name().local == "other" && c == "c")
    );
    <MixedContent<Bold> as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(xml),
    )
    .unwrap_err();
    #[cfg(feature = "readwrite-dom")]
    {
        let output = value.to_xml_element_string(XmlName::new("p")).unwrap();
        assert!(output.contains("<![CDATA[b]]>"));
        assert!(output.contains("<!--note-->"));
        assert!(output.contains("<?pi data?>"));
        assert!(output.contains("<other"));
        let doc = value.to_xml_document(XmlName::new("p")).unwrap();
        let root = doc.document_element().unwrap();
        assert_eq!(root.as_node().children().count(), 6);
    }
}

#[test]
fn limits_and_invalid_misc_output_fail_without_success_shaped_results() {
    use exemel::serialization::{Content, MixedContent, OwnedName};
    let value = MixedContent::<u32>::new(vec![
        Content::Text("aa".into()),
        Content::Element {
            name: OwnedName::new(XmlName::new("item")),
            value: 1,
        },
        Content::Text("bb".into()),
    ]);
    let limits = Limits::default().with_scalar_bytes(3);
    let mut encoder = value.encoder_with_limits(XmlName::new("p"), limits);
    let error = loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("expected aggregate scalar limit"),
            Err(error) => break error,
        }
    };
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            ..
        }
    ));
    assert!(encoder.next_event().unwrap().is_none());
    #[cfg(feature = "readwrite-dom")]
    {
        value
            .to_xml_element_string_with_limits(XmlName::new("p"), limits)
            .unwrap_err();
        value
            .to_xml_document_with_limits(XmlName::new("p"), limits)
            .unwrap_err();
    };
    for bad in [
        Content::<u32>::CData("bad]]>data".into()),
        Content::Comment("bad--comment".into()),
        Content::ProcessingInstruction {
            target: "xml".into(),
            data: String::new(),
        },
    ] {
        let value = MixedContent::<u32>::new(vec![bad]);
        let mut encoder = value.encoder(XmlName::new("p"));
        let mut failed = false;
        loop {
            match encoder.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
        assert!(failed);
        #[cfg(feature = "readwrite-dom")]
        value.to_xml_element_string(XmlName::new("p")).unwrap_err();
    }
    let a = OwnedName::new(XmlName {
        local: "name",
        namespace: Some("urn:n"),
        prefix: Some("a"),
    });
    let b = OwnedName::new(XmlName {
        local: "name",
        namespace: Some("urn:n"),
        prefix: Some("b"),
    });
    assert_eq!(a, b);
    assert_eq!(a.partial_cmp(&b), Some(Ordering::Equal));
    assert_eq!(HashMap::from([(a.clone(), 1), (b.clone(), 2)]).len(), 1);
    assert_eq!(BTreeMap::from([(a, 1), (b, 2)]).len(), 1);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn rejects_malformed_and_lossy_misc_in_every_output() {
    for item in invalid_misc() {
        let value = MixedContent::<u32, PreserveContent>::new(vec![item]);
        assert!(
            value.to_xml_element_string(XmlName::new("r")).is_err(),
            "{value:?}"
        );
        assert!(
            value.to_xml_document(XmlName::new("r")).is_err(),
            "{value:?}"
        );
        let mut encoder = value.encoder(XmlName::new("r"));
        let failed = loop {
            match encoder.next_event() {
                Ok(Some(_)) => {}
                Ok(None) => break false,
                Err(_) => break true,
            }
        };
        assert!(failed, "{value:?}");
        assert!(encoder.next_event().unwrap().is_none());
    }
}

#[cfg(feature = "readwrite-dom")]
#[derive(exemel_derive::ToXmlElement)]
struct NamedChild {
    value: u32,
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn wrapper_namespace_does_not_change_typed_child_names() {
    let value = MixedContent::<NamedChild>::new(vec![Content::Element {
        name: OwnedName::new(XmlName::new("child")),
        value: NamedChild { value: 7 },
    }]);
    let mut context = Context::new(Limits::default());
    let mut xml = String::new();
    value
        .write_xml_element_with_context(
            XmlName {
                local: "root",
                namespace: Some("urn:r"),
                prefix: None,
            },
            &mut xml,
            &mut context,
        )
        .unwrap();
    assert_eq!(context.depth(), 0);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let root = doc.document_element().unwrap();
    assert_eq!(root.namespace_uri(), Some("urn:r"));
    let child = root
        .as_node()
        .children()
        .find_map(NodeRef::as_element)
        .unwrap();
    assert_eq!(child.namespace_uri(), None);
    let scalar = child
        .as_node()
        .children()
        .find_map(NodeRef::as_element)
        .unwrap();
    assert_eq!(scalar.namespace_uri(), None);
    assert!(!context.has_default_namespace());

    let mut context = Context::new(Limits::default().with_depth(1));
    context.replace_default_namespace(true);
    assert!(
        value
            .write_xml_element_with_context(XmlName::new("root"), &mut String::new(), &mut context)
            .is_err()
    );
    assert_eq!(context.depth(), 0);
    assert!(context.has_default_namespace());
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn valid_preserved_payloads_round_trip_without_normalization() {
    let value = MixedContent::<u32, PreserveContent>::new(vec![
        Content::CData("a\nb\t<&".into()),
        Content::Comment("a\nb\t<&".into()),
        Content::ProcessingInstruction {
            target: "run".into(),
            data: "a\nb\t<& ".into(),
        },
        Content::Text("a\rb".into()),
    ]);
    let xml = value.to_xml_element_string(XmlName::new("r")).unwrap();
    let captured = <BufferedElement as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(&xml),
    )
    .unwrap();
    let rewritten = captured.to_xml_element_string(XmlName::new("r")).unwrap();
    let again = <BufferedElement as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(&rewritten),
    )
    .unwrap();
    let payloads = |value: &BufferedElement| {
        value
            .events()
            .filter_map(|event| match event.kind() {
                EventKind::Text(text) => Some(("text", text.to_owned())),
                EventKind::CData(text) => Some(("cdata", text.to_owned())),
                EventKind::Comment(text) => Some(("comment", text.to_owned())),
                EventKind::ProcessingInstruction { data, .. } => Some(("pi", data.to_owned())),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        payloads(&again),
        [
            ("cdata", "a\nb\t<&".into()),
            ("comment", "a\nb\t<&".into()),
            ("pi", "a\nb\t<& ".into()),
            ("text", "a\rb".into()),
        ]
    );
    let doc = value.to_xml_document(XmlName::new("r")).unwrap();
    let from_dom = BufferedElement::from_xml_element(doc.document_element().unwrap()).unwrap();
    assert_eq!(payloads(&from_dom), payloads(&again));
}

#[test]
fn mixed_content_collection_traits_preserve_order_and_mutability() {
    use exemel::serialization::{Content, MixedContent};
    let mut content: MixedContent<()> = iter::once(Content::Text("first".into())).collect();
    content.extend([Content::CData("second".into())]);
    for item in &mut content {
        if let Content::Text(value) = item {
            value.push('!');
        }
    }
    assert_eq!((&content).into_iter().count(), 2);
    assert!(matches!(&content.items()[0], Content::Text(value) if value == "first!"));
    let (text, cdata): (MixedContent<()>, MixedContent<()>) = content
        .into_iter()
        .partition(|item| matches!(item, Content::Text(_)));
    assert!(matches!(&text.items()[0], Content::Text(value) if value == "first!"));
    assert!(matches!(&cdata.items()[0], Content::CData(value) if value == "second"));
}

#[test]
fn preserved_mixed_content_replays_unknown_children_and_valid_misc_events() {
    use exemel::serialization::{Content, MixedContent, PreserveContent};
    type Capture = MixedContent<Bold, PreserveContent>;
    let xml = "<p>a<![CDATA[b]]><!--note--><?pi data?><other a='v'><nested/></other><b>7</b>c</p>";
    let value = <Capture as FromXmlEvents>::from_xml_str(xml).unwrap();
    let mut encoder = value.encoder(XmlName::new("p"));
    let mut decoder = Capture::decoder();
    while let Some(event) = encoder.next_event().unwrap() {
        decoder.push(&event).unwrap();
    }
    let value = decoder.finish().unwrap();
    assert!(matches!(value.items(), [
        Content::Text(a), Content::CData(b), Content::Comment(note),
        Content::ProcessingInstruction { target, data },
        Content::Unknown(other), Content::Element { value: Bold(7), .. }, Content::Text(c)
    ] if a == "a" && b == "b" && note == "note" && target == "pi" && data == "data"
        && other.name().local == "other" && other.events().count() == 4 && c == "c"));
    #[cfg(feature = "readwrite-dom")]
    {
        for (index, value) in [
            Capture::from_xml(xml).unwrap(),
            Capture::from_xml(value.to_xml_element_string(XmlName::new("p")).unwrap()).unwrap(),
            {
                let doc = value.to_xml_document(XmlName::new("p")).unwrap();
                Capture::from_xml_element(doc.document_element().unwrap()).unwrap()
            },
        ]
        .into_iter()
        .enumerate()
        {
            let rest = if index < 2 {
                assert!(matches!(value.items().first(), Some(Content::Text(text)) if text == "ab"));
                &value.items()[1..]
            } else {
                assert!(
                    matches!(&value.items()[..2], [Content::Text(a), Content::CData(b)] if a == "a" && b == "b")
                );
                &value.items()[2..]
            };
            assert!(
                matches!(rest, [
                Content::Comment(note),
                Content::ProcessingInstruction { target, data },
                Content::Unknown(other), Content::Element { value: Bold(7), .. }, Content::Text(c)
            ] if note == "note" && target == "pi" && data == "data"
                && other.name().local == "other" && c == "c"),
                "{value:?}"
            );
        }
        let value =
            MixedContent::<Bold>::from_xml("<p>a<!--ignored--><?pi x?><![CDATA[b]]><b>3</b></p>")
                .unwrap();
        assert!(
            matches!(value.items(), [Content::Text(text), Content::Element { value: Bold(3), .. }] if text == "ab")
        );
        assert!(
            matches!(MixedContent::<Bold>::from_xml("<p><other/></p>").unwrap_err().cause(), Error::UnknownField(name) if name == "other")
        );
    }
}

#[test]
fn mixed_content_enforces_cumulative_buffered_bytes_across_unknown_children_and_direct_scalar_bytes()
 {
    use exemel::model::XmlEvent;
    use exemel::serialization::{
        BufferedElement, ElementState, MixedContent, PathSegment, PreserveContent,
    };

    let single = <BufferedElement as FromXmlEvents>::from_xml_str("<u/>")
        .unwrap()
        .buffered_bytes();
    let xml = "<p><u/><u/></p>";

    let exact = Limits::default().with_buffered_bytes(2 * single);
    let ok = <MixedContent<Bold, PreserveContent> as FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str(xml),
        exact,
    )
    .unwrap();
    assert_eq!(ok.items().len(), 2);

    let tight = Limits::default().with_buffered_bytes(2 * single - 1);
    let event_err =
        <MixedContent<Bold, PreserveContent> as FromXmlEvents>::from_events_with_limits(
            &mut StringEventReader::from_str(xml),
            tight,
        )
        .unwrap_err();
    assert!(matches!(
        event_err.cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            maximum
        } if *maximum == 2 * single - 1
    ));
    assert_eq!(
        event_err.path().collect::<Vec<_>>(),
        [&PathSegment::Index(1)]
    );

    // Direct element_state() driving without Decoder must also enforce cumulative ScalarBytes.
    let mut state = <MixedContent<Bold, PreserveContent> as FromXmlEvents>::element_state();
    let limits = Limits::default().with_scalar_bytes(5);
    let mut context = Context::new(limits);
    state
        .push_event(&XmlEvent::start_element(XmlName::new("p")), &mut context)
        .unwrap();
    state
        .push_event(&XmlEvent::text("abc"), &mut context)
        .unwrap();
    state
        .push_event(&XmlEvent::start_element(XmlName::new("b")), &mut context)
        .unwrap();
    state
        .push_event(&XmlEvent::text("1"), &mut context)
        .unwrap();
    state
        .push_event(&XmlEvent::end_element(XmlName::new("b")), &mut context)
        .unwrap();
    let scalar_err = state
        .push_event(&XmlEvent::text("def"), &mut context)
        .unwrap_err();
    assert!(matches!(
        scalar_err.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            maximum: 5
        }
    ));

    #[cfg(feature = "readwrite-dom")]
    {
        let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let root = doc.document_element().unwrap();
        assert_eq!(
            MixedContent::<Bold, PreserveContent>::from_xml_element_with_limits(root, exact)
                .unwrap()
                .items()
                .len(),
            2
        );
        let dom_err =
            MixedContent::<Bold, PreserveContent>::from_xml_element_with_limits(root, tight)
                .unwrap_err();
        assert!(matches!(
            dom_err.cause(),
            Error::LimitExceeded {
                limit: Limit::BufferedBytes,
                maximum
            } if *maximum == 2 * single - 1
        ));
        assert_eq!(dom_err.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    }
}

#[test]
fn mixed_content_state_validates_initial_completion_and_payload_errors() {
    use exemel::model::XmlEvent;
    use exemel::serialization::{
        Content, ElementState, MixedContent, PathSegment, PreserveContent,
    };
    let mut context = Context::new(Limits::default());
    let mut state = MixedContent::<Bold>::element_state();
    assert_eq!(
        state
            .push_event(&XmlEvent::text("outside"), &mut context)
            .unwrap_err()
            .to_string(),
        "expected mixed-content wrapper"
    );
    state
        .push_event(&XmlEvent::start_element(XmlName::new("p")), &mut context)
        .unwrap();
    state
        .push_event(&XmlEvent::new(EventKind::Comment("ignore")), &mut context)
        .unwrap();
    state.push_event(&XmlEvent::text(""), &mut context).unwrap();
    assert!(
        state
            .push_event(&XmlEvent::end_element(XmlName::new("p")), &mut context)
            .unwrap()
            .unwrap()
            .items()
            .is_empty()
    );
    assert_eq!(
        state
            .push_event(&XmlEvent::text("after"), &mut context)
            .unwrap_err()
            .to_string(),
        "mixed content is already complete"
    );
    let error = <MixedContent<Bold> as FromXmlEvents>::from_xml_str("<p>before<b>invalid</b></p>")
        .unwrap_err();
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    let value = MixedContent::<u32, PreserveContent>::new(vec![
        Content::Text("before".into()),
        Content::ProcessingInstruction {
            target: "run".into(),
            data: "payload".into(),
        },
    ]);
    let error = crate::support::output_error(&value, &Limits::default().with_scalar_bytes(9));
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::ScalarBytes,
            maximum: 9
        }
    ));
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    let error = <MixedContent<Bold> as FromXmlEvents>::from_xml_str_with_options(
        "<p>a<b>2</b></p>",
        &serialization::ReadOptions::new()
            .with_limits(Limits::default().with_collection_entries(1)),
    )
    .unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::CollectionEntries,
            maximum: 1
        }
    ));
}

#[test]
fn child_and_capture_failures_name_the_entry_index() {
    use exemel::serialization::{Content, MixedContent, OwnedName, PathSegment, PreserveContent};
    type Capture = MixedContent<Bold, PreserveContent>;
    let expect = |error: Error, limit: Limit| {
        crate::support::assert_limit(&error, limit);
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
    };
    let buffered = Limits::default().with_buffered_bytes(4);
    expect(
        crate::support::decode::<Capture>("<p><other>captured text</other></p>", &buffered)
            .unwrap_err(),
        Limit::BufferedBytes,
    );
    let entries = Limits::default().with_collection_entries(0);
    let depth = Limits::default().with_depth(1);
    let text = MixedContent::<u32>::new(vec![Content::Text("a".into())]);
    let element = MixedContent::<u32>::new(vec![Content::Element {
        name: OwnedName::new(XmlName::new("item")),
        value: 1,
    }]);
    expect(
        crate::support::output_error(&text, &entries),
        Limit::CollectionEntries,
    );
    expect(crate::support::output_error(&element, &depth), Limit::Depth);
    #[cfg(feature = "readwrite-dom")]
    {
        let error = MixedContent::<Bold>::from_xml("<p><b>bad</b></p>").unwrap_err();
        assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
        expect(
            Capture::from_xml_with_limits("<p><other>captured text</other></p>", buffered)
                .unwrap_err(),
            Limit::BufferedBytes,
        );
        let unknown = Capture::from_xml("<p><other/></p>").unwrap();
        let name = XmlName::new("p");
        expect(
            text.to_xml_document_with_limits(name, entries).unwrap_err(),
            Limit::CollectionEntries,
        );
        expect(
            text.to_xml_element_string_with_limits(name, entries)
                .unwrap_err(),
            Limit::CollectionEntries,
        );
        expect(
            element
                .to_xml_document_with_limits(name, depth)
                .unwrap_err(),
            Limit::Depth,
        );
        expect(
            unknown
                .to_xml_document_with_limits(name, depth)
                .unwrap_err(),
            Limit::Depth,
        );
        expect(
            unknown
                .to_xml_element_string_with_limits(name, depth)
                .unwrap_err(),
            Limit::Depth,
        );
    }
}

#[test]
fn mixed_content_clones_keep_independent_ordered_payloads() {
    use exemel::serialization::{Content, MixedContent};
    let mut original = MixedContent::<u32>::default();
    original.extend([Content::Text("original".into())]);
    let mut copy = original.clone();
    let items = copy.iter_mut();
    for item in items {
        if let Content::Text(text) = item {
            text.push_str(" copy");
        }
    }
    assert!(matches!(original.iter().next(), Some(Content::Text(text)) if text == "original"));
    assert!(
        matches!(copy.into_inner().as_slice(), [Content::Text(text)] if text == "original copy")
    );
    assert!(format!("{original:?}").contains("original"));
}

#[test]
fn mixed_content_hashes_exposes_slice_ref_and_attributes_unknown_capture_budget_errors() {
    use exemel::serialization::{
        Content, ElementState, MixedContent, PathSegment, PreserveContent, PublicState,
    };
    use std::collections::hash_map::RandomState;
    use std::hash::BuildHasher;

    #[derive(Debug)]
    struct Known;

    impl FromXmlEvents for Known {
        const ROOT_LOCAL: Option<&'static str> = Some("known");

        fn element_state() -> impl ElementState<Self> {
            let mut inner = <()>::element_state();
            PublicState::new(move |event, context| {
                inner
                    .push_event(event, context)
                    .map(|done| done.map(|()| Self))
            })
        }
    }

    let first = MixedContent::<u32>::new(vec![Content::Text("hello".into())]);
    let second = MixedContent::<u32>::new(vec![Content::Text("hello".into())]);
    let hasher = RandomState::new();
    assert_eq!(hasher.hash_one(&first), hasher.hash_one(&second));
    assert_eq!(first.as_ref().len(), 1);
    assert!(matches!(&first.as_ref()[0], Content::Text(text) if text == "hello"));

    // Context tightened before a second unknown child triggers capture_context error at index 1.
    let mut permissive = Context::new(Limits::default());
    let mut zero_buffer = Context::new(Limits::default().with_buffered_bytes(0));
    let mut state = MixedContent::<Known, PreserveContent>::element_state();
    for event in [
        XmlEvent::start_element(XmlName::new("p")),
        XmlEvent::start_element(XmlName::new("u1")),
        XmlEvent::end_element(XmlName::new("u1")),
    ] {
        state
            .push_event(&event, &mut permissive)
            .expect("first unknown child fits permissive budget");
    }
    let error = state
        .push_event(
            &XmlEvent::start_element(XmlName::new("u2")),
            &mut zero_buffer,
        )
        .expect_err("second unknown child must fail capture_context under zero budget");
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(1)]);
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            maximum: 0
        }
    ));

    // Context tightened before closing an in-progress unknown child triggers post-capture check at index 0.
    let mut state = MixedContent::<Known, PreserveContent>::element_state();
    for event in [
        XmlEvent::start_element(XmlName::new("p")),
        XmlEvent::start_element(XmlName::new("u1")),
    ] {
        state
            .push_event(&event, &mut permissive)
            .expect("open unknown child under permissive budget");
    }
    let error = state
        .push_event(&XmlEvent::end_element(XmlName::new("u1")), &mut zero_buffer)
        .expect_err("closing unknown child must fail outer buffered-bytes check");
    assert_eq!(error.path().collect::<Vec<_>>(), [&PathSegment::Index(0)]);
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            maximum: 0
        }
    ));
}
