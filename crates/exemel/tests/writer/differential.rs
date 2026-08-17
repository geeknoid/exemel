#![expect(clippy::unwrap_used, reason = "differential-test harness")]
//! Differential writer tests against `roxmltree` as an independent XML oracle.

use crate::xml_infoset::{Content, expanded_name, infoset as roxml_skeleton};
use bolero::check;
use exemel::stream::adapters::StringEventReader;
use exemel::{
    model::Attribute as XmlAttribute, model::EventKind, model::NamespaceBinding, model::XmlEvent,
    model::XmlName,
};
use exemel::{stream::WriterOptions, stream::adapters::IoEventWriter};
use exemel_test_corpus::generate::xml_document;

fn serialize_with_writer(xml: &str) -> String {
    let mut reader = StringEventReader::from_str(xml);
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut writer = IoEventWriter::with_options(
        Vec::new(),
        WriterOptions::default()
            .with_indent(None)
            .with_write_declaration(false),
        &memory,
    );
    while let Some(event) = reader.next_event() {
        writer.push(&event.unwrap()).unwrap();
    }
    writer.finish().unwrap();
    String::from_utf8(writer.into_inner().unwrap()).unwrap()
}

fn wrap_fragment(fragment: &str) -> String {
    let mut wrapped = String::from("<fragment>");
    wrapped.push_str(fragment);
    wrapped.push_str("</fragment>");
    wrapped
}

fn fragment_value(data: &[u8]) -> String {
    const CHARS: &[u8] = b" abcXYZ012&<>\"'\t\n";
    let len = data.len().min(16);
    data.iter()
        .take(len)
        .map(|byte| char::from(CHARS[usize::from(*byte) % CHARS.len()]))
        .collect()
}

#[test]
fn generated_document_serialization_matches_roxmltree_oracle() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let xml = xml_document(data);
        let serialized = serialize_with_writer(&xml);

        let expected = roxml_skeleton(&xml);
        let actual = roxml_skeleton(&serialized);
        assert_eq!(
            actual, expected,
            "writer changed XML content for:\n{xml}\nserialized as:\n{serialized}"
        );

        let once = serialize_with_writer(&serialized);
        let twice = serialize_with_writer(&once);
        assert_eq!(
            once, twice,
            "writer serialization was not a reader/writer fixpoint for:\n{serialized}"
        );
    });
}

#[test]
fn streaming_fragment_serialization_matches_roxmltree_oracle() {
    check!().with_type::<Vec<u8>>().for_each(|data: &Vec<u8>| {
        let value = fragment_value(data);
        let first = XmlName {
            prefix: Some("p"),
            namespace: Some("urn:p"),
            local: "first",
        };
        let second = XmlName::new("second");
        let attr = XmlName {
            prefix: Some("p"),
            namespace: Some("urn:p"),
            local: "a",
        };
        let plain = XmlName::new("plain");

        let memory = bytesbuf::mem::GlobalPool::new();
        let mut writer = IoEventWriter::with_options(
            Vec::new(),
            WriterOptions::default()
                .with_fragments(true)
                .with_indent(None)
                .with_write_declaration(false),
            &memory,
        );
        let first_attributes = [XmlAttribute {
            name: attr,
            value: &value,
        }];
        let namespaces = [NamespaceBinding {
            prefix: Some("p"),
            uri: "urn:p",
        }];
        let second_attributes = [XmlAttribute {
            name: plain,
            value: &value,
        }];
        for event in [
            XmlEvent::start_element(first)
                .with_attributes(&first_attributes)
                .unwrap()
                .with_namespaces(&namespaces)
                .unwrap(),
            XmlEvent::text(&value),
            XmlEvent::new(EventKind::Comment("writer comment")),
            XmlEvent::end_element(first),
            XmlEvent::new(EventKind::ProcessingInstruction {
                target: "check",
                data: "writer data",
            }),
            XmlEvent::start_element(second)
                .with_attributes(&second_attributes)
                .unwrap(),
            XmlEvent::text(&value),
            XmlEvent::end_element(second),
        ] {
            writer.push(&event).unwrap();
        }
        let serialized = String::from_utf8({
            writer.finish().unwrap();
            writer.into_inner().unwrap()
        })
        .unwrap();

        let actual = roxml_skeleton(&wrap_fragment(&serialized));
        let mut expected = vec![
            Content::Start(0, expanded_name(None, "fragment"), Vec::new()),
            Content::Start(
                1,
                expanded_name(Some("urn:p"), "first"),
                vec![(expanded_name(Some("urn:p"), "a"), value.clone())],
            ),
        ];
        if !value.is_empty() {
            expected.push(Content::Text(2, value.clone()));
        }
        expected.extend([
            Content::Comment(2, "writer comment".into()),
            Content::End(1),
            Content::Instruction(1, "check".into(), Some("writer data".into())),
            Content::Start(
                1,
                expanded_name(None, "second"),
                vec![(expanded_name(None, "plain"), value.clone())],
            ),
        ]);
        if !value.is_empty() {
            expected.push(Content::Text(2, value));
        }
        expected.extend([Content::End(1), Content::End(0)]);
        assert_eq!(
            actual, expected,
            "streaming writer emitted a structurally different fragment:\n{serialized}"
        );
    });
}
