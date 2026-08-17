//! Character data in any context, written through any output path, either fails to write or reads
//! back unchanged.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "property-test assertions"
)]

use crate::support::append;
use bolero::check;
use bytesbuf::mem::GlobalPool;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ReadOnlyDocument;
use exemel::model::{
    Attribute, Declaration, DoctypeInfo, EventKind, NamespaceBinding, XmlEvent, XmlName, XmlText,
};
use exemel::stream::adapters::{BytesWriter, IoEventWriter, StringEventReader};
use exemel::stream::{EventWriter, WriterOptions};

/// Pieces of a generated value, weighted toward the characters that literal-only markup, line-end
/// normalization, or XML 1.1 treat specially.
const PIECES: &[&str] = &[
    "a", "é", "😀", " ", "\t", "\n", "\r", "\r\n", "\u{85}", "\u{2028}", "\u{80}", "\u{9f}",
    "\u{1}", "\u{7f}", "\u{0}", "\u{fffe}", "]]>", "]", ">", "--", "-", "?>", "?", "&", "<", "\"",
    "'",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Context {
    Text,
    Attribute,
    CData,
    Comment,
    Pi,
    NamespaceUri,
    SystemId,
}

const CONTEXTS: [Context; 7] = [
    Context::Text,
    Context::Attribute,
    Context::CData,
    Context::Comment,
    Context::Pi,
    Context::NamespaceUri,
    Context::SystemId,
];

#[derive(Debug)]
struct Case {
    xml11: bool,
    context: Context,
    value: String,
}

impl Case {
    fn from_seed(seed: &[u8]) -> Self {
        let (head, rest) = seed.split_first().unwrap_or((&0, &[]));
        Self {
            xml11: head & 1 == 1,
            context: CONTEXTS[usize::from(head >> 1) % CONTEXTS.len()],
            value: rest
                .iter()
                .take(12)
                .map(|&byte| PIECES[usize::from(byte) % PIECES.len()])
                .collect(),
        }
    }

    const fn version(&self) -> &'static str {
        if self.xml11 { "1.1" } else { "1.0" }
    }

    /// Whether every path must accept the value, so that rejecting everything cannot pass.
    fn plain(&self) -> bool {
        !self.value.is_empty() && self.value.chars().all(|c| matches!(c, 'a' | 'é' | '😀'))
    }

    /// The value a reader reports. A reader drops the whitespace that separates a PI target from
    /// its data.
    fn expected(&self) -> &str {
        if self.context == Context::Pi {
            self.value.trim_start_matches([' ', '\t', '\n', '\r'])
        } else {
            &self.value
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum EventPath {
    Chunked,
    Bytes,
    Io,
}

fn write_events(case: &Case, path: EventPath) -> exemel::Result<String> {
    let declaration = Declaration {
        version: Some(case.version().into()),
        ..Default::default()
    };
    let value = case.value.as_str();
    let attributes = [Attribute {
        name: XmlName::new("v"),
        value,
    }];
    let namespaces = [NamespaceBinding {
        prefix: Some("p"),
        uri: value,
    }];
    let root = XmlName::new("r");
    let start = match case.context {
        Context::Attribute => XmlEvent::start_element(root).with_attributes(&attributes)?,
        Context::NamespaceUri => XmlEvent::start_element(root).with_namespaces(&namespaces)?,
        _ => XmlEvent::start_element(root),
    };
    let mut events = vec![XmlEvent::new(EventKind::StartDocument {
        declaration: Some(&declaration),
    })];
    if case.context == Context::SystemId {
        events.push(XmlEvent::new(EventKind::Doctype(DoctypeInfo {
            name: XmlText::from("r"),
            public_id: None,
            system_id: Some(XmlText::from(value)),
        })));
    }
    events.push(start);
    match case.context {
        Context::Text => events.push(XmlEvent::text(value)),
        Context::CData => events.push(XmlEvent::new(EventKind::CData(value))),
        Context::Comment => events.push(XmlEvent::new(EventKind::Comment(value))),
        Context::Pi => events.push(XmlEvent::new(EventKind::ProcessingInstruction {
            target: "pi",
            data: value,
        })),
        Context::Attribute | Context::NamespaceUri | Context::SystemId => {}
    }
    events.push(XmlEvent::end_element(root));
    events.push(XmlEvent::new(EventKind::EndDocument));

    let memory = GlobalPool::new();
    let options = WriterOptions::new();
    let output = match path {
        EventPath::Chunked => {
            let mut writer = EventWriter::with_options(options, &memory);
            let mut output = Vec::new();
            for event in &events {
                for chunk in writer.push(event)? {
                    append(&mut output, chunk?);
                }
            }
            if let Some(tail) = writer.finish()? {
                append(&mut output, tail);
            }
            output
        }
        EventPath::Bytes => {
            let mut writer = BytesWriter::with_options(options, &memory);
            for event in &events {
                writer.push(event)?;
            }
            return writer.finish_string();
        }
        EventPath::Io => {
            let mut writer = IoEventWriter::with_options(Vec::new(), options, &memory);
            for event in &events {
                writer.push(event)?;
            }
            writer.finish()?;
            writer.into_inner().unwrap()
        }
    };
    Ok(String::from_utf8(output).unwrap())
}

#[cfg(feature = "readwrite-dom")]
fn build_document(case: &Case) -> exemel::Result<Document> {
    let template = format!("<?xml version=\"{}\"?><r/>", case.version());
    let mut document = Document::parse(StringEventReader::from_str(&template))?;
    let root = document.document_element_handle().unwrap();
    let value = case.value.as_str();
    match case.context {
        Context::Text => {
            let child = document.create_text(value)?.into_handle();
            document.edit_element(root)?.append_child(child)?;
        }
        Context::CData => {
            let child = document.create_cdata(value)?.into_handle();
            document.edit_element(root)?.append_child(child)?;
        }
        Context::Comment => {
            let child = document.create_comment(value)?.into_handle();
            document.edit_element(root)?.append_child(child)?;
        }
        Context::Pi => {
            let child = document.create_pi("pi", value)?.into_handle();
            document.edit_element(root)?.append_child(child)?;
        }
        Context::Attribute => {
            document.edit_element(root)?.set_attribute("v", value)?;
        }
        Context::NamespaceUri => {
            document
                .edit_element(root)?
                .append_element_ns(Some(value), Some("p"), "e")?;
        }
        Context::SystemId => unreachable!("the DOM paths skip DOCTYPE system ids"),
    }
    Ok(document)
}

/// The outputs of the DOM serializers, each named.
#[cfg(feature = "readwrite-dom")]
fn write_documents(case: &Case) -> Vec<(&'static str, exemel::Result<String>)> {
    if case.context == Context::SystemId {
        return Vec::new();
    }
    let document = match build_document(case) {
        Ok(document) => document,
        Err(error) => return vec![("Document construction", Err(error))],
    };
    Vec::from([
        ("Document", document.to_xml_string()),
        (
            "NodeRef",
            document
                .document_element()
                .unwrap()
                .as_node()
                .to_xml_string(),
        ),
        #[cfg(feature = "readonly-dom")]
        (
            "ReadOnlyDocument",
            ReadOnlyDocument::from_document(&document)
                .and_then(|document| document.to_xml_string()),
        ),
    ])
}

#[cfg(not(feature = "readwrite-dom"))]
fn write_documents(_: &Case) -> Vec<(&'static str, exemel::Result<String>)> {
    Vec::new()
}

/// The value that `xml` holds in `context`, as a reader reports it.
fn read_back(xml: &str, context: Context) -> Option<String> {
    let mut reader = StringEventReader::from_str(xml);
    let (mut depth, mut characters, mut found) = (0_usize, String::new(), None);
    while let Some(event) = reader.next_event() {
        let event = event.unwrap_or_else(|error| panic!("written output must parse: {error}"));
        match (event.kind(), context) {
            (
                EventKind::StartElement {
                    attributes,
                    namespaces,
                    ..
                },
                _,
            ) => {
                depth += 1;
                if context == Context::Attribute {
                    found = attributes.get(None, "v").map(String::from);
                }
                if context == Context::NamespaceUri
                    && let Some(binding) = namespaces
                        .iter()
                        .find(|binding| binding.prefix == Some("p"))
                {
                    found = Some(binding.uri.to_owned());
                }
            }
            (EventKind::EndElement { .. }, _) => depth -= 1,
            (EventKind::Text(part) | EventKind::CData(part), Context::Text | Context::CData)
                if depth > 0 =>
            {
                characters.push_str(part);
            }
            (EventKind::Comment(text), Context::Comment) => found = Some(text.to_owned()),
            (EventKind::ProcessingInstruction { data, .. }, Context::Pi) => {
                found = Some(data.to_owned());
            }
            (EventKind::Doctype(info), Context::SystemId) => {
                found = info.system_id.map(XmlText::into_string);
            }
            _ => {}
        }
    }
    if matches!(context, Context::Text | Context::CData) {
        return Some(characters);
    }
    found
}

/// Assert that every output path either rejects `case` or writes output that reads back as the
/// written value.
fn check_case(case: &Case) {
    let chunked = write_events(case, EventPath::Chunked);
    let mut outputs = vec![("EventWriter", chunked)];
    for (name, path) in [
        ("BytesWriter", EventPath::Bytes),
        ("IoEventWriter", EventPath::Io),
    ] {
        let output = write_events(case, path);
        assert_eq!(
            output.is_ok(),
            outputs[0].1.is_ok(),
            "{name} and EventWriter disagree on {case:?}: {output:?}"
        );
        outputs.push((name, output));
    }
    outputs.extend(write_documents(case));
    for (name, output) in outputs {
        let xml = match output {
            Ok(xml) => xml,
            Err(error) => {
                assert!(!case.plain(), "{name} rejected {case:?}: {error}");
                continue;
            }
        };
        assert_eq!(
            read_back(&xml, case.context).as_deref(),
            Some(case.expected()),
            "{name} changed {case:?} in {xml:?}"
        );
    }
}

#[test]
fn character_data_is_rejected_or_reads_back_unchanged_through_every_output_path() {
    check!()
        .with_type::<Vec<u8>>()
        .for_each(|seed: &Vec<u8>| check_case(&Case::from_seed(seed)));
}

#[test]
fn characters_that_need_references_are_rejected_or_read_back_in_every_context() {
    for xml11 in [false, true] {
        for context in CONTEXTS {
            for value in [
                "a",
                "a\rb",
                "\r",
                "a\u{85}b",
                "a\u{2028}b",
                "a\u{80}b",
                "a\u{1}b",
                "]]\r>",
                "\r]]>\u{85}",
            ] {
                check_case(&Case {
                    xml11,
                    context,
                    value: value.to_owned(),
                });
            }
        }
    }
}

#[cfg(feature = "readwrite-dom")]
#[test]
fn parsed_cdata_followed_by_character_references_reads_back_unchanged() {
    for (xml, expected) in [
        ("<r><![CDATA[a]]>&#13;</r>", "a\r"),
        ("<r><![CDATA[a]]>&#13;&#10;<![CDATA[]]>&#13;</r>", "a\r\n\r"),
        (
            "<?xml version=\"1.1\"?><r><![CDATA[a]]>&#x85;&#x2028;&#x80;&#13;</r>",
            "a\u{85}\u{2028}\u{80}\r",
        ),
    ] {
        let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
        let outputs = [
            ("Document", document.to_xml_string().unwrap()),
            #[cfg(feature = "readonly-dom")]
            (
                "ReadOnlyDocument",
                ReadOnlyDocument::parse(StringEventReader::from_str(xml))
                    .unwrap()
                    .to_xml_string()
                    .unwrap(),
            ),
        ];
        for (name, output) in outputs {
            assert_eq!(
                read_back(&output, Context::CData).as_deref(),
                Some(expected),
                "{name}: {xml} -> {output}"
            );
        }
    }
}
