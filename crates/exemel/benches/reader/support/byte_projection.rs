use core::mem;
use exemel::dom::Document;
use exemel::model::XmlEvent;
use exemel::model::{EventKind, NodeKind};
use exemel::serialization::{Context, ElementState, FromXmlEvents, PublicState};

#[derive(Debug, Default, PartialEq, Eq)]
pub(in super::super) struct ByteProjection {
    elements: usize,
    attributes: usize,
    text_bytes: usize,
    names_and_attributes: u64,
    text: u64,
}

impl ByteProjection {
    fn hash(target: &mut u64, value: &str) {
        for byte in value.bytes() {
            *target = target
                .wrapping_mul(1_099_511_628_211)
                .wrapping_add(u64::from(byte));
        }
    }

    fn name(&mut self, namespace: Option<&str>, local: &str) {
        Self::hash(&mut self.names_and_attributes, namespace.unwrap_or(""));
        Self::hash(&mut self.names_and_attributes, "\0");
        Self::hash(&mut self.names_and_attributes, local);
        Self::hash(&mut self.names_and_attributes, "\0");
    }

    pub(in super::super) fn observe(&mut self, kind: EventKind<'_>) {
        match kind {
            EventKind::StartElement {
                name, attributes, ..
            } => {
                self.elements += 1;
                self.name(name.namespace, name.local);
                for attribute in attributes {
                    self.attributes += 1;
                    self.name(attribute.name.namespace, attribute.name.local);
                    Self::hash(&mut self.names_and_attributes, attribute.value);
                    Self::hash(&mut self.names_and_attributes, "\0");
                }
            }
            EventKind::Text(text) | EventKind::CData(text) => {
                self.text_bytes += text.len();
                Self::hash(&mut self.text, text);
            }
            EventKind::StartDocument { .. }
            | EventKind::EndDocument
            | EventKind::EndElement { .. } => {}
            other => panic!("unexpected corpus event: {other:?}"),
        }
    }

    pub(in super::super) fn document(document: &Document) -> Self {
        let mut result = Self::default();
        let mut pending = vec![document.document_element().unwrap().as_node()];
        while let Some(node) = pending.pop() {
            match node.kind() {
                NodeKind::Element => {
                    result.elements += 1;
                    result.name(node.namespace_uri(), node.local_name().unwrap());
                    for attribute in node.as_element().unwrap().attributes() {
                        result.attributes += 1;
                        result.name(attribute.namespace_uri(), attribute.local_name());
                        Self::hash(&mut result.names_and_attributes, &attribute.value());
                        Self::hash(&mut result.names_and_attributes, "\0");
                    }
                }
                NodeKind::Text | NodeKind::CData => {
                    let text = node.node_text().unwrap();
                    result.text_bytes += text.len();
                    Self::hash(&mut result.text, &text);
                }
                other => panic!("unexpected corpus node: {other:?}"),
            }
            let start = pending.len();
            pending.extend(node.children());
            pending[start..].reverse();
        }
        result
    }
}

impl FromXmlEvents for ByteProjection {
    fn element_state() -> impl ElementState<Self> {
        let mut depth = 0;
        let mut result = Self::default();
        PublicState::new(move |event: &XmlEvent<'_, '_>, _: &mut Context| {
            match event.kind() {
                EventKind::StartElement { .. } => depth += 1,
                EventKind::EndElement { .. } => depth -= 1,
                _ => {}
            }
            result.observe(event.kind());
            Ok((depth == 0).then(|| mem::take(&mut result)))
        })
    }
}
