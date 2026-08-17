#![expect(clippy::panic, clippy::unwrap_used, reason = "test code")]
use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::model::{Attributes, EventKind, NamespaceBinding, Namespaces, XmlEvent, XmlName};
use exemel::schematron::SchematronForStreaming;
use exemel::stream::adapters::StringEventReader;

fn compile(xml: &str) -> SchematronForStreaming {
    let CompilationStep::Complete(schema) = SchematronForStreaming::compile(
        ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap(),
    )
    .unwrap() else {
        panic!("unexpected schema document request");
    };
    schema
}

fn feed(
    xml: &str,
    mut push: impl FnMut(&XmlEvent<'_, '_>) -> exemel::Result<()>,
) -> exemel::Result<()> {
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        let event = event?;
        if let EventKind::Text(text) = event.kind() {
            for ch in text.chars() {
                let value = ch.to_string();
                push(&XmlEvent::text(&value))?;
            }
        } else {
            push(&event)?;
        }
    }
    Ok(())
}

#[test]
fn checked_event_session_matches_navigator_and_reader_validation() {
    let source = r#"<schema><ns prefix="p" uri="urn:input"/>
      <pattern><rule context="p:item">
        <assert test="@ok = 'yes'">missing</assert>
        <report test="@note">note</report>
      </rule></pattern></schema>"#;
    let checked = compile(source);
    let schema = crate::support::compile_schema(source, |_| None).unwrap();
    for xml in [
        r#"<p:r xmlns:p="urn:input"><p:item/><p:item ok="yes"/><p:item note="yes"/></p:r>"#,
        r#"<p:item xmlns:p="urn:input" ok="yes"/>"#,
    ] {
        let expected = schema
            .collect_validation(&ReadOnlyDocument::parse(StringEventReader::from_str(xml)).unwrap())
            .unwrap();
        let mut events = checked.collected_events();
        feed(xml, |event| events.push(event)).unwrap();
        assert_eq!(events.finish().unwrap(), expected);
        let mut bytes = checked.collected_bytes();
        for chunk in xml.as_bytes().chunks(1) {
            bytes.push(chunk).unwrap();
        }
        assert_eq!(bytes.finish().unwrap(), expected);
        assert_eq!(
            checked
                .collect_reader(&mut StringEventReader::from_str(xml))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn event_envelopes_fail_terminally_and_require_end_document() {
    let checked = compile(
        "<schema><pattern><rule context='r'><assert test='true()'>ok</assert></rule></pattern></schema>",
    );
    let start = EventKind::StartDocument { declaration: None };
    let open = EventKind::StartElement {
        name: XmlName::new("r"),
        attributes: Attributes::new(&[]),
        namespaces: Namespaces::new(&[]),
        empty: false,
    };
    let close = EventKind::EndElement {
        name: XmlName::new("r"),
    };
    let mismatch = EventKind::EndElement {
        name: XmlName::new("wrong"),
    };
    for sequence in [
        vec![open.clone()],
        vec![start.clone(), start.clone()],
        vec![start.clone(), EventKind::EndDocument],
        vec![start.clone(), open.clone(), EventKind::EndDocument],
        vec![start.clone(), open.clone(), mismatch],
        vec![start.clone(), open.clone(), close.clone(), open.clone()],
        vec![
            start.clone(),
            open.clone(),
            close.clone(),
            EventKind::EndDocument,
            close.clone(),
        ],
        vec![
            start.clone(),
            open.clone(),
            EventKind::EntityReference("unresolved"),
        ],
        vec![start.clone(), EventKind::CData("outside")],
        vec![start.clone(), EventKind::Text("\u{a0}")],
    ] {
        let mut events = checked.collected_events();
        let failure = sequence
            .iter()
            .find_map(|event| events.push(&XmlEvent::new(event.clone())).err())
            .unwrap()
            .to_string();
        assert_eq!(
            events
                .push(&XmlEvent::new(start.clone()))
                .unwrap_err()
                .to_string(),
            failure
        );
        assert_eq!(events.finish().unwrap_err().to_string(), failure);
    }
    for sequence in [
        vec![],
        vec![start.clone(), open.clone()],
        vec![start, open, close],
    ] {
        let mut events = checked.collected_events();
        for event in &sequence {
            events.push(&XmlEvent::new(event.clone())).unwrap();
        }
        events.finish().unwrap_err();
    }
}

#[test]
fn event_names_can_use_independent_string_storage_between_start_and_end() {
    let checked = compile(
        r#"<schema><ns prefix="s" uri="urn:input"/>
      <pattern><rule context="s:r"><report test="true()">found</report></rule></pattern></schema>"#,
    );
    let open_local = String::from("r");
    let close_local = String::from("r");
    let open_uri = String::from("urn:input");
    let close_uri = String::from("urn:input");
    assert_ne!(open_local.as_ptr(), close_local.as_ptr());
    let bindings = [NamespaceBinding {
        prefix: Some("p"),
        uri: &open_uri,
    }];
    let open = XmlEvent::start_element(XmlName {
        prefix: Some("p"),
        local: &open_local,
        namespace: Some(&open_uri),
    })
    .with_namespaces(&bindings)
    .unwrap();
    let close = XmlEvent::end_element(XmlName {
        prefix: Some("p"),
        local: &close_local,
        namespace: Some(&close_uri),
    });
    let sequence = [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        open,
        close,
        XmlEvent::new(EventKind::EndDocument),
    ];
    let mut events = checked.collected_events();
    for event in &sequence {
        events.push(event).unwrap();
    }
    assert_eq!(events.finish().unwrap().messages().count(), 1);
}

#[test]
fn encoded_bytes_decode_split_utf16_boms_multibyte_and_legacy_values() {
    let checked = compile(
        r#"<schema><pattern><rule context="r">
      <assert test="@value = 'café' or @value = 'café😀'">encoding</assert>
    </rule></pattern></schema>"#,
    );
    let mut inputs = vec![
        b"\xef\xbb\xbf<r value='caf\xc3\xa9\xf0\x9f\x98\x80'/>".to_vec(),
        b"<?xml version='1.0' encoding='windows-1252'?><r value='caf\xe9'/>".to_vec(),
        b"<?xml version='1.0' encoding='ISO-8859-1'?><r value='caf\xe9'/>".to_vec(),
    ];
    for little in [true, false] {
        let mut encoded = if little {
            vec![0xff, 0xfe]
        } else {
            vec![0xfe, 0xff]
        };
        for unit in "<?xml version='1.0' encoding='UTF-16'?><r value='café😀'/>".encode_utf16() {
            encoded.extend(if little {
                unit.to_le_bytes()
            } else {
                unit.to_be_bytes()
            });
        }
        inputs.push(encoded);
    }
    for input in inputs {
        for size in [1, 2, 7, input.len()] {
            let mut streaming = checked.collected_bytes();
            for chunk in input.chunks(size) {
                streaming.push(chunk).unwrap();
                streaming.push([]).unwrap();
            }
            assert!(streaming.finish().unwrap().is_valid());
        }
    }
}

#[test]
fn byte_input_limits_and_truncation_fail_terminally() {
    use exemel::stream::{DtdPolicy, ReaderOptions};
    let checked = compile(
        "<schema><pattern><rule context='r'><assert test='true()'>ok</assert></rule></pattern></schema>",
    );
    for input in [
        b"".as_slice(),
        b"<r>",
        b"<r>text</r",
        b"<r>\xc3",
        b"\xff\xfe<\0r\0>\0x",
        b"<r/><r/>",
        b"<r></wrong>",
    ] {
        let mut streaming = checked.collected_bytes();
        assert!(
            streaming
                .push(input)
                .and_then(|()| streaming.finish())
                .is_err(),
            "{input:?}"
        );
    }
    for (options, input) in [
        (
            ReaderOptions::default().with_max_document_size(8),
            b"<r>too long</r>".as_slice(),
        ),
        (
            ReaderOptions::default().with_max_depth(1),
            b"<r><r/></r>".as_slice(),
        ),
        (
            ReaderOptions::default().with_dtd(DtdPolicy::Prohibit),
            b"<!DOCTYPE r><r/>".as_slice(),
        ),
    ] {
        let mut streaming = checked.collected_bytes_with_options(&options);
        let failure = streaming.push(input).unwrap_err().to_string();
        assert_eq!(streaming.push(b"<r/>").unwrap_err().to_string(), failure);
        assert_eq!(streaming.finish().unwrap_err().to_string(), failure);
    }
}

use crate::schematron_collected::{CollectStreamingValidation, CollectValidation};
