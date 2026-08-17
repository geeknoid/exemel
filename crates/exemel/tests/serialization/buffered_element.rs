//! Bounded subtree capture and replay with `BufferedElement`.
#![expect(clippy::unwrap_used, reason = "contract assertions")]

#[cfg(feature = "readwrite-dom")]
use exemel::dom::{Document, NodeHandle};
use exemel::model::XmlEvent;
#[cfg(feature = "readwrite-dom")]
use exemel::model::{Attributes, EventKind, Namespaces, XmlName};
use exemel::serialization;
use exemel::serialization::{BufferedElement, Context, Error, Limit, Limits};
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{Content, FromXmlElement, FromXmlEvents, ToXmlElement, ToXmlEvents};
use exemel::stream::adapters::StringEventReader;
#[cfg(all(feature = "readwrite-dom", feature = "xpath"))]
use exemel::xpath;
#[cfg(all(feature = "readwrite-dom", feature = "xpath"))]
use exemel::xpath::Value;
#[cfg(feature = "readwrite-dom")]
use std::fmt;

#[cfg(feature = "readwrite-dom")]
use crate::support::invalid_misc;

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_unexpanded_entities_and_invalid_namespace_declarations() {
    use exemel::model::NamespaceBinding;
    use exemel::serialization::ElementState;
    let mut context = Context::new(Limits::default());
    let mut state = BufferedElement::element_state();
    state
        .push_event(&XmlEvent::start_element(XmlName::new("v")), &mut context)
        .unwrap();
    assert_eq!(
        state
            .push_event(
                &XmlEvent::new(EventKind::EntityReference("unexpanded")),
                &mut context
            )
            .unwrap_err()
            .to_string(),
        "buffer requires expanded element content",
    );
    let namespaces = [NamespaceBinding {
        prefix: Some("invalid:prefix"),
        uri: "urn:invalid",
    }];
    let mut state = BufferedElement::element_state();
    let error = state
        .push_event(
            &XmlEvent::new(EventKind::StartElement {
                name: XmlName::new("v"),
                attributes: Attributes::new(&[]),
                namespaces: Namespaces::new(&namespaces),
                empty: false,
            }),
            &mut context,
        )
        .unwrap_err();
    assert!(matches!(error, Error::Mapping(_)));
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn captured_child_output_checks_its_own_namespace_declarations() {
    use exemel::model::NamespaceBinding;
    use exemel::serialization::ElementState;
    let namespaces = [NamespaceBinding {
        prefix: Some("p"),
        uri: "urn:wrong",
    }];
    let child_name = XmlName {
        local: "child",
        namespace: Some("urn:expected"),
        prefix: Some("p"),
    };
    let mut context = Context::new(Limits::default());
    let mut state = BufferedElement::element_state();
    let mut value = None;
    for event in [
        XmlEvent::start_element(XmlName::new("v")),
        XmlEvent::new(EventKind::StartElement {
            name: child_name,
            attributes: Attributes::new(&[]),
            namespaces: Namespaces::new(&namespaces),
            empty: false,
        }),
        XmlEvent::end_element(child_name),
        XmlEvent::end_element(XmlName::new("v")),
    ] {
        value = state.push_event(&event, &mut context).unwrap();
    }
    let value = value.unwrap();
    let error = crate::support::output_error(&value, &Limits::default());
    assert_eq!(error.to_string(), "conflicting captured namespace prefix");
}

#[derive(Debug)]
struct EarlyMapping;

impl serialization::FromXmlEvents for EarlyMapping {
    fn element_state() -> impl serialization::ElementState<Self> {
        serialization::PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(Some(Self)))
    }
}

#[derive(Debug)]
struct IncompleteMapping;

impl serialization::FromXmlEvents for IncompleteMapping {
    fn element_state() -> impl serialization::ElementState<Self> {
        serialization::PublicState::new(|_: &XmlEvent<'_, '_>, _: &mut Context| Ok(None::<Self>))
    }
}

#[test]
fn buffered_replay_rejects_mappings_that_finish_early_or_never_finish() {
    let captured =
        <BufferedElement as serialization::FromXmlEvents>::from_xml_str("<v>text</v>").unwrap();
    let context = Context::new(Limits::default());
    assert!(
        captured
            .decode_with_context::<EarlyMapping>(&context)
            .unwrap_err()
            .to_string()
            .contains("invalid depth")
    );
    assert!(
        captured
            .decode_with_context::<IncompleteMapping>(&context)
            .unwrap_err()
            .to_string()
            .contains("incomplete buffered mapping")
    );
    assert_eq!(
        captured.decode_with_context::<String>(&context).unwrap(),
        "text"
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_an_external_tree_whose_child_reports_no_parent() {
    use exemel::dom::Navigator;
    use exemel::model::NodeKind;
    let source = crate::support::external_tree::with_orphan_child(NodeKind::Text);
    let root = source.root().child_elements().next().unwrap();
    let mut context = Context::new(Limits::default());
    assert_eq!(
        BufferedElement::from_xml_element_with_context(root, &mut context)
            .unwrap_err()
            .to_string(),
        "captured node has no parent",
    );
    assert_eq!(context.depth(), 0);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn captured_output_generates_missing_attribute_prefixes_and_rejects_conflicts() {
    let mut doc = Document::new().unwrap();
    {
        let mut document = doc.root_mut();
        let mut root = document.append_element("old").unwrap();
        root.set_attribute_ns(Some("urn:reserved"), Some("ns1"), "occupied", "a")
            .unwrap();
        root.set_attribute_ns(Some("urn:attribute"), None, "plain", "b")
            .unwrap();
        root.append_element("child")
            .unwrap()
            .set_attribute_ns(Some("urn:child"), None, "nested", "c")
            .unwrap()
    };
    let captured = BufferedElement::from_xml_element(doc.document_element().unwrap()).unwrap();
    let mut encoder = captured.encoder(XmlName::new("new"));
    let mut decoder = BufferedElement::decoder();
    let mut prefixes = Vec::new();
    while let Some(event) = encoder.next_event().unwrap() {
        if let EventKind::StartElement { attributes, .. } = event.kind() {
            for attr in attributes {
                if attr.name.namespace.is_some() {
                    prefixes.push((
                        attr.name.local.to_owned(),
                        attr.name.prefix.unwrap().to_owned(),
                    ));
                }
            }
        }
        decoder.push(&event).unwrap();
    }
    assert_eq!(
        prefixes,
        [
            ("occupied".into(), "ns1".into()),
            ("plain".into(), "ns2".into()),
            ("nested".into(), "ns1".into())
        ]
    );
    assert_eq!(decoder.finish().unwrap().name().local, "new");
    let conflicting =
        BufferedElement::from_xml("<old xmlns:p='urn:original' p:a='value'/>").unwrap();
    let mut encoder = conflicting.encoder(XmlName {
        local: "new",
        namespace: Some("urn:new"),
        prefix: Some("p"),
    });
    encoder.next_event().unwrap();
    assert!(
        encoder
            .next_event()
            .unwrap_err()
            .to_string()
            .contains("conflicting captured namespace")
    );
    assert!(encoder.next_event().unwrap().is_none());
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn buffered_output_restores_context_after_nested_depth_failure() {
    let captured = BufferedElement::from_xml("<v><child>value</child></v>").unwrap();
    let limits = Limits::default().with_depth(1);
    let mut context = Context::new(limits);
    assert!(matches!(
        captured
            .write_xml_element_with_context(XmlName::new("v"), &mut String::new(), &mut context)
            .unwrap_err()
            .cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            maximum: 1
        }
    ));
    assert_eq!(context.depth(), 0);
    let mut doc = Document::new().unwrap();
    assert!(matches!(
        captured
            .append_xml_element_with_context(
                &mut doc.root_mut().into_node(),
                XmlName::new("v"),
                &mut context
            )
            .unwrap_err()
            .cause(),
        Error::LimitExceeded {
            limit: Limit::Depth,
            maximum: 1
        }
    ));
    assert_eq!(context.depth(), 0);
}

#[cfg(all(feature = "readwrite-dom", feature = "xpath"))]
#[test]
fn appending_into_a_parsed_document_invalidates_its_parse_time_indexes() {
    let mut doc =
        Document::parse(StringEventReader::from_str(r#"<r><a xml:id="x"/></r>"#)).unwrap();
    assert_eq!(
        xpath::evaluate(&doc, "count(//b)").unwrap(),
        Value::Num(0.0)
    );
    assert!(doc.element_by_id("x").is_some());
    let root = doc.document_element_handle().unwrap().as_node();
    BufferedElement::from_xml(r#"<b xml:id="y"/>"#)
        .unwrap()
        .append_xml_element(&mut doc.edit(root).unwrap(), XmlName::new("b"))
        .unwrap();

    assert!(
        doc.document_element()
            .unwrap()
            .as_node()
            .descendants()
            .any(|node| node.local_name() == Some("b"))
    );
    assert_eq!(
        xpath::evaluate(&doc, "count(//*)").unwrap(),
        Value::Num(3.0)
    );
    assert_eq!(
        xpath::evaluate(&doc, "count(//b)").unwrap(),
        Value::Num(1.0)
    );
    assert_eq!(doc.element_by_id("y").unwrap().local_name(), "b");
    assert_ne!(doc.revision(), 0);
}

#[test]
fn replay_is_bounded_and_each_candidate_is_independent() {
    let xml = "<v><item>1</item><item>2</item></v>";
    let buffer = <BufferedElement as serialization::FromXmlEvents>::from_events(
        &mut StringEventReader::from_str(xml),
    )
    .unwrap();
    let bytes = buffer.buffered_bytes();
    let exact = Limits::default().with_buffered_bytes(bytes);
    let captured = <BufferedElement as serialization::FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str(xml),
        exact,
    )
    .unwrap();
    let context = Context::new(exact);
    assert_eq!(
        captured.decode_with_context::<Vec<u32>>(&context).unwrap(),
        [1, 2]
    );
    captured
        .decode_with_context::<String>(&context)
        .unwrap_err();
    assert_eq!(
        captured.decode_with_context::<Vec<u32>>(&context).unwrap(),
        [1, 2]
    );
    let error = <BufferedElement as serialization::FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str(xml),
        exact.with_buffered_bytes(bytes - 1),
    )
    .unwrap_err();
    assert!(matches!(
        error.cause(),
        Error::LimitExceeded {
            limit: Limit::BufferedBytes,
            ..
        }
    ));
    let mut context = Context::new(Limits::default().with_depth(2));
    context.enter_element().unwrap();
    captured
        .decode_with_context::<Vec<u32>>(&context)
        .unwrap_err();
    assert_eq!(context.depth(), 1);
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn captured_names_attributes_and_misc_content_survive_every_output_path() {
    let xml =
        "<old xmlns:p=\"urn:p\" p:a=\"value\">before<!--note--><?pi data?><p:child/>after</old>";
    let capture = BufferedElement::from_xml(xml).unwrap();
    let output = capture.to_xml_element_string(XmlName::new("new")).unwrap();
    let doc = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let root = doc.document_element().unwrap();
    assert_eq!(root.local_name(), "new");
    assert_eq!(root.attribute_ns(Some("urn:p"), "a").unwrap(), "value");
    assert_eq!(
        root.as_node()
            .child_elements()
            .next()
            .unwrap()
            .namespace_uri(),
        Some("urn:p")
    );
    assert!(output.contains("<!--note-->"));
    assert!(output.contains("<?pi data?>"));
    let doc = capture.to_xml_document(XmlName::new("new")).unwrap();
    let output = doc.to_xml_string().unwrap();
    assert!(output.contains("<!--note-->"));
    assert!(output.contains("<?pi data?>"));
    let mut source = capture.encoder(XmlName::new("new"));
    let mut decoder = BufferedElement::decoder();
    while let Some(frame) = source.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap().name().local, "new");

    let capture = BufferedElement::from_xml(
        "<old><p:child xmlns=\"urn:d\" xmlns:p=\"urn:p\"><inner/></p:child><?empty?></old>",
    )
    .unwrap();
    let output = capture.to_xml_element_string(XmlName::new("new")).unwrap();
    assert!(output.contains(" xmlns=\"urn:d\""), "{output}");
    assert!(output.contains("<?empty?>"), "{output}");
    let doc = Document::parse(StringEventReader::from_str(&output)).unwrap();
    let child = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    assert_eq!(child.namespace_uri(), Some("urn:p"));
    assert_eq!(
        child
            .as_node()
            .child_elements()
            .next()
            .unwrap()
            .namespace_uri(),
        Some("urn:d")
    );
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_malformed_and_lossy_manual_dom_content() {
    for item in invalid_misc() {
        let mut doc = Document::new().unwrap();
        let child: NodeHandle = match item {
            Content::Comment(value) => doc.create_comment(value).unwrap().handle().into(),
            Content::CData(value) => doc.create_cdata(value).unwrap().handle().into(),
            Content::ProcessingInstruction { target, data } => {
                doc.create_pi(target, data).unwrap().handle().into()
            }
            _ => unreachable!(),
        };
        doc.root_mut()
            .append_element("r")
            .unwrap()
            .append_child(child)
            .unwrap();
        BufferedElement::from_xml_element(doc.document_element().unwrap()).unwrap_err();
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_malformed_and_lossy_manual_events() {
    for item in invalid_misc() {
        let event = XmlEvent::new(match &item {
            Content::Comment(value) => EventKind::Comment(value),
            Content::CData(value) => EventKind::CData(value),
            Content::ProcessingInstruction { target, data } => {
                EventKind::ProcessingInstruction { target, data }
            }
            _ => unreachable!(),
        });
        let mut reader = StringEventReader::from_str("<r/>");
        let mut decoder = BufferedElement::decoder();
        let mut injected = false;
        while let Some(input) = reader.next_event() {
            let input = input.unwrap();
            decoder.push(&input).unwrap();
            if matches!(input.kind(), EventKind::StartElement { .. }) {
                assert!(decoder.push(&event).is_err());
                injected = true;
                break;
            }
        }
        assert!(injected);
        decoder.finish().unwrap_err();
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_invalid_names_and_scalar_characters() {
    for case in 0..5 {
        let mut doc = Document::new().unwrap();
        {
            let mut document = doc.root_mut();
            let mut root = document.append_element("r").unwrap();
            match case {
                0 => {
                    root.append_element("1invalid").unwrap();
                }
                1 => {
                    root.set_attribute("1invalid", "value").unwrap();
                }
                2 => {
                    root.set_attribute("valid", "\0").unwrap();
                }
                3 => {
                    root.append_text("\0").unwrap();
                }
                _ => {
                    root.set_attribute("xmlns", "urn:unexpected").unwrap();
                }
            }
        }
        assert!(
            BufferedElement::from_xml_element(doc.document_element().unwrap()).is_err(),
            "case {case}"
        );
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn capture_rejects_duplicate_attributes_and_namespace_bindings() {
    for duplicate_attribute in [true, false] {
        let mut reader = StringEventReader::from_str("<r xmlns:p=\"urn:x\" a=\"1\"/>");
        let mut decoder = BufferedElement::decoder();
        let mut injected = false;
        while let Some(input) = reader.next_event() {
            let input = input.unwrap();
            if let EventKind::StartElement {
                name,
                attributes,
                namespaces,
                empty,
            } = input.kind()
            {
                let mut attributes: Vec<_> = attributes.iter().collect();
                let mut namespaces: Vec<_> = namespaces.iter().collect();
                if duplicate_attribute {
                    attributes.push(attributes[0]);
                } else {
                    namespaces.push(namespaces[0]);
                }
                let input = XmlEvent::new(EventKind::StartElement {
                    name,
                    attributes: Attributes::new(&attributes),
                    namespaces: Namespaces::new(&namespaces),
                    empty,
                });
                assert!(decoder.push(&input).is_err());
                injected = true;
                break;
            }
            decoder.push(&input).unwrap();
        }
        assert!(injected);
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn dom_subtree_capture_avoids_duplicating_ancestor_and_xml_namespaces_and_preserves_undeclaration()
{
    let xml = concat!(
        r#"<outer xmlns="urn:outer" xmlns:p="urn:p">"#,
        r#"<target><p:child><inner xmlns=""><bare/></inner></p:child></target>"#,
        r#"</outer>"#
    );
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let target = doc
        .document_element()
        .unwrap()
        .as_node()
        .child_elements()
        .next()
        .unwrap();
    let captured = BufferedElement::from_xml_element(target).unwrap();

    let starts: Vec<_> = captured
        .events()
        .filter_map(|event| match event.kind() {
            EventKind::StartElement {
                name, namespaces, ..
            } => Some((
                name.local.to_owned(),
                namespaces
                    .iter()
                    .map(|ns| (ns.prefix.map(str::to_owned), ns.uri.to_owned()))
                    .collect::<Vec<_>>(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 4);
    assert_eq!(starts[0].0, "target");
    assert!(
        !starts[0]
            .1
            .iter()
            .any(|(prefix, _)| prefix.as_deref() == Some("xml")),
        "root must not emit implicit xmlns:xml: {:?}",
        starts[0].1
    );
    assert!(starts[0].1.contains(&(None, "urn:outer".into())));
    assert!(starts[0].1.contains(&(Some("p".into()), "urn:p".into())));
    assert!(
        starts[1].1.is_empty(),
        "descendant <p:child> must not duplicate ancestor bindings: {:?}",
        starts[1].1
    );
    assert_eq!(
        starts[2].1,
        vec![(None, String::new())],
        "<inner xmlns=\"\"> must preserve default-namespace undeclaration"
    );
    assert!(
        starts[3].1.is_empty(),
        "descendant <bare> must have no bindings: {:?}",
        starts[3].1
    );

    let rewritten = captured.to_xml_element_string(captured.name()).unwrap();
    assert!(!rewritten.contains("xmlns:xml"), "{rewritten}");
    let reparsed = Document::parse(StringEventReader::from_str(&rewritten)).unwrap();
    let root = reparsed.document_element().unwrap();
    assert_eq!(root.namespace_uri(), Some("urn:outer"));
    let p_child = root.as_node().child_elements().next().unwrap();
    assert_eq!(p_child.namespace_uri(), Some("urn:p"));
    let inner = p_child.as_node().child_elements().next().unwrap();
    assert_eq!(inner.namespace_uri(), None);
    let bare = inner.as_node().child_elements().next().unwrap();
    assert_eq!(bare.namespace_uri(), None);

    // Deep subtree under many ancestor namespaces should stay O(N) in buffered_bytes,
    // matching FromXmlEvents capture rather than O(D * N).
    let mut deep = String::from("<root");
    for i in 0..40 {
        let _ = fmt::Write::write_fmt(&mut deep, format_args!(" xmlns:p{i}=\"urn:ns:{i}\""));
    }
    deep.push('>');
    for _ in 0..40 {
        deep.push_str("<n>");
    }
    for _ in 0..40 {
        deep.push_str("</n>");
    }
    deep.push_str("</root>");
    let limits = Limits::default().with_depth(64);
    let from_events = <BufferedElement as serialization::FromXmlEvents>::from_events_with_limits(
        &mut StringEventReader::from_str(&deep),
        limits,
    )
    .unwrap();
    let deep_doc = Document::parse(StringEventReader::from_str(&deep)).unwrap();
    let from_dom = BufferedElement::from_xml_element_with_limits(
        deep_doc.document_element().unwrap(),
        limits.with_buffered_bytes(from_events.buffered_bytes()),
    )
    .unwrap();
    assert_eq!(from_dom.buffered_bytes(), from_events.buffered_bytes());
}

#[test]
fn buffered_element_with_many_attributes_rejects_conflicting_root_prefix_binding() {
    use exemel::model::XmlName;
    use exemel::serialization::{FromXmlEvents, ToXmlEvents};
    use std::fmt::Write as _;

    let mut xml = String::from("<v xmlns:p=\"urn:old\" p:a0=\"0\"");
    for index in 1..34 {
        let _ = write!(xml, " a{index}=\"{index}\"");
    }
    xml.push_str("/>");

    let captured = BufferedElement::from_xml_str(&xml).expect("parse captured element");
    let renamed = XmlName {
        local: "root",
        prefix: Some("p"),
        namespace: Some("urn:new"),
    };
    let error = captured
        .to_xml_string(renamed)
        .expect_err("conflicting prefix on >32-attribute element must fail");
    assert_eq!(error.to_string(), "conflicting captured namespace prefix");
}
