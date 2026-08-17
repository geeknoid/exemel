//! Helpers shared by the serialization integration test modules.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

#[cfg(feature = "derive")]
use core::num::NonZero;
use std::collections::VecDeque;

#[cfg(feature = "derive")]
use bytesbuf::mem::testing::FixedBlockMemory;
use core::fmt;
#[cfg(any(feature = "readwrite-dom", all(feature = "dom", feature = "derive")))]
use exemel::ErrorCategory;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
use exemel::model::XmlEvent;
use exemel::model::XmlName;
#[cfg(feature = "derive")]
use exemel::model::{Attributes, EventKind, Namespaces};
#[cfg(feature = "derive")]
use exemel::serialization::Decoder;
#[cfg(feature = "derive")]
use exemel::serialization::ElementState;
#[cfg(feature = "readwrite-dom")]
use exemel::serialization::{Content, FromXmlElement, ToXmlElement};
use exemel::serialization::{Error, FromXmlEvents, Limit, Limits, ToXmlEvents};
use exemel::stream::adapters::EventReader;
use exemel::stream::{ByteReader, ReaderItem};
#[cfg(feature = "std")]
use std::io;

pub(crate) struct ManualEvents(pub(crate) VecDeque<XmlEvent<'static, 'static>>);

#[cfg(feature = "readwrite-dom")]
pub(crate) mod external_tree {
    use exemel::dom::{
        DocumentIdentity, NodeAccessError, NodeHandle, NodeProvider, SourceDocument,
    };
    use exemel::model::{ExpandedName, NodeKind, QName};
    use std::borrow::Cow;

    pub(crate) struct ExternalTree {
        identity: DocumentIdentity,
        child: NodeKind,
        entry: bool,
        orphan: bool,
        mismatched_parent: bool,
    }

    impl ExternalTree {
        fn count(&self) -> usize {
            3 + usize::from(self.entry)
        }

        fn name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
            let position = self.identity.resolve(node, self.count())?;
            Ok(match position {
                1 => Some("v"),
                2 if self.entry => Some("entry"),
                3 if self.mismatched_parent => Some("wrong"),
                _ => None,
            })
        }
    }

    macro_rules! empty_link {
        ($($method:ident),* $(,)?) => {$(
            fn $method(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
                self.identity.resolve(node, self.count())?;
                Ok(None)
            }
        )*};
    }

    impl NodeProvider for ExternalTree {
        fn visit_nodes(&self, visitor: &mut dyn FnMut(NodeHandle)) {
            for position in 0..u32::try_from(self.count()).unwrap() {
                visitor(self.identity.handle(position).unwrap());
            }
        }
        fn root_handle(&self) -> NodeHandle {
            self.identity.handle(0).unwrap()
        }
        fn kind(&self, node: NodeHandle) -> Result<NodeKind, NodeAccessError> {
            let position = self.identity.resolve(node, self.count())?;
            Ok(if position == 0 {
                NodeKind::Document
            } else if position == self.count() - 1 {
                self.child
            } else {
                NodeKind::Element
            })
        }
        fn parent(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            let position = self.identity.resolve(node, self.count())?;
            if self.orphan && position == self.count() - 1 {
                return Ok(None);
            }
            if self.mismatched_parent && position == 2 {
                return self.identity.handle(3).map(Some);
            }
            if self.mismatched_parent && position == 3 {
                return self.identity.handle(0).map(Some);
            }
            position
                .checked_sub(1)
                .map(|p| self.identity.handle(u32::try_from(p).unwrap()))
                .transpose()
        }
        fn first_child(&self, node: NodeHandle) -> Result<Option<NodeHandle>, NodeAccessError> {
            let position = self.identity.resolve(node, self.count())?;
            if self.mismatched_parent && position == 2 {
                return Ok(None);
            }
            if position + 1 < self.count() {
                self.identity
                    .handle(u32::try_from(position + 1).unwrap())
                    .map(Some)
            } else {
                Ok(None)
            }
        }
        empty_link!(
            next_sibling,
            prev_sibling,
            first_attribute,
            next_attribute,
            first_namespace,
            next_namespace
        );
        fn expanded_name(
            &self,
            node: NodeHandle,
        ) -> Result<Option<ExpandedName<'_>>, NodeAccessError> {
            Ok(self.name(node)?.map(ExpandedName::local))
        }
        fn qname(&self, node: NodeHandle) -> Result<Option<QName<'_>>, NodeAccessError> {
            Ok(self.name(node)?.map(QName::local))
        }
        fn string_value(&self, node: NodeHandle) -> Result<Cow<'_, str>, NodeAccessError> {
            self.identity.resolve(node, self.count())?;
            Ok(Cow::Borrowed(""))
        }
        fn pi_target(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
            self.identity.resolve(node, self.count())?;
            Ok(None)
        }
        fn namespace_node_name(&self, node: NodeHandle) -> Result<Option<&str>, NodeAccessError> {
            self.identity.resolve(node, self.count())?;
            Ok(None)
        }
        fn namespace_binding(
            &self,
            node: NodeHandle,
        ) -> Result<Option<(Option<&str>, &str)>, NodeAccessError> {
            self.identity.resolve(node, self.count())?;
            Ok(None)
        }
    }

    pub(crate) fn with_child(child: NodeKind, entry: bool) -> SourceDocument<ExternalTree> {
        SourceDocument::new(ExternalTree {
            identity: DocumentIdentity::new().unwrap(),
            child,
            entry,
            orphan: false,
            mismatched_parent: false,
        })
        .unwrap()
    }

    /// A tree whose last child is reachable from its parent but reports no parent itself.
    pub(crate) fn with_orphan_child(child: NodeKind) -> SourceDocument<ExternalTree> {
        SourceDocument::new(ExternalTree {
            identity: DocumentIdentity::new().unwrap(),
            child,
            entry: false,
            orphan: true,
            mismatched_parent: false,
        })
        .unwrap()
    }

    pub(crate) fn with_mismatched_closing_parent() -> SourceDocument<ExternalTree> {
        SourceDocument::new(ExternalTree {
            identity: DocumentIdentity::new().unwrap(),
            child: NodeKind::Element,
            entry: true,
            orphan: false,
            mismatched_parent: true,
        })
        .unwrap()
    }
}

impl EventReader<'static> for ManualEvents {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'static>>> {
        self.0.pop_front().map(Ok)
    }
}

#[cfg(feature = "derive")]
use exemel::stream::{EventWriter, ReaderItems};

pub(crate) fn decode<T: FromXmlEvents>(xml: &str, limits: &Limits) -> Result<T, Error> {
    let mut reader = ByteReader::new();
    let mut decoder = T::decoder_with_limits(*limits);
    for chunk in xml.as_bytes().chunks(1) {
        let mut items = reader.push(chunk)?;
        while let Some(item) = items.next_item() {
            match item? {
                ReaderItem::Event(event) => {
                    if decoder.push(&event).is_err() {
                        return decoder.finish();
                    }
                }
                ReaderItem::Resource(_) => panic!("unexpected resource request"),
            }
        }
    }
    let mut items = reader.finish()?;
    while let Some(item) = items.next_item() {
        match item? {
            ReaderItem::Event(event) => {
                if decoder.push(&event).is_err() {
                    return decoder.finish();
                }
            }
            ReaderItem::Resource(_) => panic!("unexpected resource request"),
        }
    }
    decoder.finish()
}

pub(crate) fn event_copy<T: FromXmlEvents + ToXmlEvents>(value: &T) -> T {
    event_value(value)
}

pub(crate) fn event_value<T: FromXmlEvents>(value: &(impl ToXmlEvents + ?Sized)) -> T {
    let mut encoder = value.encoder(XmlName::new("v"));
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    decoder.finish().unwrap()
}

pub(crate) fn check<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + PartialEq + fmt::Debug,
{
    assert_eq!(&event_copy(value), value);
}

#[cfg(feature = "readwrite-dom")]
pub(crate) fn all<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + FromXmlElement + ToXmlElement + PartialEq + fmt::Debug,
{
    check(value);
    let xml = value.to_xml_element_string(XmlName::new("v")).unwrap();
    assert_eq!(&T::from_xml(&xml).unwrap(), value, "{xml}");
    assert_eq!(&decode::<T>(&xml, &Limits::default()).unwrap(), value);
    let mut doc = Document::new().unwrap();
    value
        .append_xml_element(&mut doc.root_mut().into_node(), XmlName::new("v"))
        .unwrap();
    assert_eq!(
        &T::from_xml_element(doc.document_element().unwrap()).unwrap(),
        value
    );
}

#[cfg(not(feature = "readwrite-dom"))]
pub(crate) fn all<T>(value: &T)
where
    T: FromXmlEvents + ToXmlEvents + PartialEq + fmt::Debug,
{
    check(value);
}

#[cfg(not(feature = "readwrite-dom"))]
pub(crate) fn fails<T: FromXmlEvents>(xml: &str) {
    assert!(decode::<T>(xml, &Limits::default()).is_err(), "{xml}");
}

#[cfg(feature = "readwrite-dom")]
pub(crate) fn fails<T: FromXmlEvents + FromXmlElement>(xml: &str) {
    assert!(decode::<T>(xml, &Limits::default()).is_err(), "{xml}");
    assert!(T::from_xml(xml).is_err(), "{xml}");
}

pub(crate) fn output_error(value: &impl ToXmlEvents, limits: &Limits) -> Error {
    let mut encoder = value.encoder_with_limits(XmlName::new("v"), *limits);
    loop {
        match encoder.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("expected output error"),
            Err(error) => return error,
        }
    }
}

pub(crate) fn assert_limit(error: &Error, expected: Limit) {
    assert!(
        matches!(error.cause(), Error::LimitExceeded { limit, .. } if *limit == expected),
        "{error}"
    );
}

#[cfg(any(feature = "readwrite-dom", all(feature = "dom", feature = "derive")))]
pub(crate) fn assert_limit_with_maximum(error: &Error, expected: Limit, maximum: usize) {
    assert!(
        matches!(error.cause(), Error::LimitExceeded { limit, maximum: actual } if *limit == expected && *actual == maximum),
        "{error}"
    );
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[cfg(all(feature = "readwrite-dom", feature = "derive"))]
pub(crate) fn round_trip<T>(value: &T)
where
    T: FromXmlElement + ToXmlElement + FromXmlEvents + ToXmlEvents + fmt::Debug + PartialEq,
{
    let xml = value.to_xml_element_string(XmlName::new("value")).unwrap();
    assert_eq!(T::from_xml(&xml).unwrap(), *value);
    assert_eq!(decode::<T>(&xml, &Limits::default()).unwrap(), *value);
    let doc = value.to_xml_document(XmlName::new("value")).unwrap();
    assert_eq!(
        T::from_xml_element(doc.document_element().unwrap()).unwrap(),
        *value
    );
    let mut encoder = value.encoder(XmlName::new("value"));
    let mut decoder = T::decoder();
    while let Some(frame) = encoder.next_event().unwrap() {
        decoder.push(&frame).unwrap();
    }
    assert_eq!(decoder.finish().unwrap(), *value);
}

#[cfg(all(feature = "readwrite-dom", feature = "derive"))]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
pub(crate) struct Order {
    pub(crate) items: Vec<Item>,
}

#[cfg(all(feature = "readwrite-dom", feature = "derive"))]
#[derive(Debug, PartialEq, FromXmlElement, ToXmlElement, FromXmlEvents, ToXmlEvents)]
pub(crate) struct Item {
    pub(crate) quantity: u32,
}

#[cfg(feature = "derive")]
pub(crate) fn feed<B: AsRef<[u8]>, T: FromXmlEvents, S: ElementState<T>>(
    items: &mut ReaderItems<'_, B>,
    decoder: &mut Decoder<T, S>,
) {
    while let Some(item) = items.next_item() {
        match item.unwrap() {
            ReaderItem::Event(event) => decoder.push(&event).unwrap(),
            ReaderItem::Resource(_) => panic!("unexpected resource request"),
        }
    }
}

#[cfg(feature = "derive")]
pub(crate) fn encode(value: &impl ToXmlEvents, name: XmlName<'_>) -> Vec<u8> {
    let memory = FixedBlockMemory::new(NonZero::new(7).unwrap());
    let mut writer = EventWriter::new(&memory);
    let mut encoder = value.encoder(name);
    let mut bytes = Vec::new();
    let mut end_count = 0;
    while let Some(frame) = encoder.next_event().unwrap() {
        end_count += usize::from(matches!(frame.kind(), EventKind::EndDocument));
        for chunk in writer.push(&frame).unwrap() {
            chunk
                .unwrap()
                .consume_all_slices(|slice| bytes.extend_from_slice(slice));
        }
    }
    assert_eq!(end_count, 1);
    assert!(encoder.next_event().unwrap().is_none());
    if let Some(mut chunk) = writer.finish().unwrap() {
        chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
    }
    bytes
}

#[cfg(feature = "derive")]
pub(crate) fn start(local: &str) -> EventKind<'_> {
    EventKind::StartElement {
        name: XmlName::new(local),
        attributes: Attributes::new(&[]),
        namespaces: Namespaces::new(&[]),
        empty: false,
    }
}

#[cfg(feature = "derive")]
pub(crate) fn end(local: &str) -> EventKind<'_> {
    EventKind::EndElement {
        name: XmlName::new(local),
    }
}

#[cfg(feature = "derive")]
#[derive(Debug, PartialEq, FromXmlEvents, ToXmlEvents)]
#[xml(rename = "not-child")]
pub(crate) struct Child {
    #[xml(text)]
    pub(crate) text: String,
}

#[cfg(feature = "derive")]
#[derive(FromXmlEvents, ToXmlEvents, Debug, PartialEq)]
#[xml(rename = "root", namespace = "urn:root")]
pub(crate) struct Namespaced {
    pub(crate) child: Child,
    #[xml(attribute, namespace = "urn:id", prefix = "i")]
    pub(crate) id: u32,
    #[xml(namespace = "urn:leaf", prefix = "p")]
    pub(crate) leaf: Option<String>,
}

#[cfg(feature = "std")]
#[derive(Debug)]
pub(crate) struct UnreachableIo;

#[cfg(feature = "std")]
impl io::Read for UnreachableIo {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("invalid configuration read the input")
    }
}

#[cfg(feature = "std")]
impl io::Write for UnreachableIo {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        panic!("invalid configuration wrote output")
    }
    fn flush(&mut self) -> io::Result<()> {
        panic!("invalid configuration flushed output")
    }
}

#[cfg(feature = "readwrite-dom")]
pub(crate) fn invalid_misc() -> Vec<Content<u32>> {
    let mut items = Vec::new();
    for text in ["bad--comment", "tail-", "\0", "a\rb", "a\r\nb"] {
        items.push(Content::Comment(text.into()));
    }
    for text in ["]]>", "\0", "a\rb", "a\r\nb"] {
        items.push(Content::CData(text.into()));
    }
    for (target, data) in [
        ("xml", ""),
        ("XmL", ""),
        ("1target", ""),
        ("p:x", ""),
        ("", ""),
        ("ok", "?>"),
        ("ok", "\0"),
        ("ok", "a\rb"),
        ("ok", "a\r\nb"),
        ("ok", " leading"),
        ("ok", "\tleading"),
        ("ok", "\nleading"),
    ] {
        items.push(Content::ProcessingInstruction {
            target: target.into(),
            data: data.into(),
        });
    }
    items
}

pub(crate) mod record_reader;
