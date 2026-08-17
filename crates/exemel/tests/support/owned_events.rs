//! Owned fixture storage for tests that deliberately retain or replay event batches.
#![expect(
    dead_code,
    clippy::unwrap_used,
    reason = "shared fixtures also compile in no_std library unit tests"
)]
#![allow(
    unused_imports,
    unused_macros,
    redundant_imports,
    reason = "several targets compile this module, and not every target triggers the lint"
)]

use exemel::model::{
    Attribute, Attributes, Declaration, DoctypeInfo, EventKind, EventOrigin, NamespaceBinding,
    Namespaces, XmlEvent, XmlName, XmlText,
};
use exemel::stream::adapters::StringEventReader;
use std::{borrow::ToOwned, string::String, vec::Vec};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Name {
    local: String,
    namespace: Option<String>,
    prefix: Option<String>,
}

impl Name {
    fn capture(name: XmlName<'_>) -> Self {
        Self {
            local: name.local.into(),
            namespace: name.namespace.map(Into::into),
            prefix: name.prefix.map(Into::into),
        }
    }

    fn view(&self) -> XmlName<'_> {
        XmlName {
            local: &self.local,
            namespace: self.namespace.as_deref(),
            prefix: self.prefix.as_deref(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    StartDocument(Option<Declaration>),
    StartElement {
        name: Name,
        attributes: Vec<(Name, String)>,
        namespaces: Vec<(Option<String>, String)>,
        empty: bool,
    },
    EndElement(Name),
    Text(String),
    EntityReference(String),
    CData(String),
    Comment(String),
    ProcessingInstruction(String, String),
    Doctype(DoctypeInfo<'static>),
    EndDocument,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OwnedEvent {
    kind: Kind,
    origin: Option<String>,
}

impl OwnedEvent {
    pub(crate) fn capture(event: &XmlEvent<'_, '_>) -> Self {
        let kind = match event.kind() {
            EventKind::StartDocument { declaration } => Kind::StartDocument(declaration.cloned()),
            EventKind::StartElement {
                name,
                attributes,
                namespaces,
                empty,
            } => Kind::StartElement {
                name: Name::capture(name),
                attributes: attributes
                    .iter()
                    .map(|attribute| (Name::capture(attribute.name), attribute.value.into()))
                    .collect(),
                namespaces: namespaces
                    .iter()
                    .map(|binding| (binding.prefix.map(Into::into), binding.uri.into()))
                    .collect(),
                empty,
            },
            EventKind::EndElement { name } => Kind::EndElement(Name::capture(name)),
            EventKind::Text(value) => Kind::Text(value.into()),
            EventKind::EntityReference(value) => Kind::EntityReference(value.into()),
            EventKind::CData(value) => Kind::CData(value.into()),
            EventKind::Comment(value) => Kind::Comment(value.into()),
            EventKind::ProcessingInstruction { target, data } => {
                Kind::ProcessingInstruction(target.into(), data.into())
            }
            EventKind::Doctype(info) => Kind::Doctype(DoctypeInfo {
                name: XmlText::from(info.name.as_str().to_owned()),
                public_id: info
                    .public_id
                    .map(|value| XmlText::from(value.as_str().to_owned())),
                system_id: info
                    .system_id
                    .map(|value| XmlText::from(value.as_str().to_owned())),
            }),
            EventKind::EndDocument => Kind::EndDocument,
        };
        Self {
            kind,
            origin: event.event_origin().map(|origin| origin.base_uri().into()),
        }
    }

    fn attributes(&self) -> Vec<Attribute<'_>> {
        match &self.kind {
            Kind::StartElement { attributes, .. } => attributes
                .iter()
                .map(|(name, value)| Attribute {
                    name: name.view(),
                    value,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn namespaces(&self) -> Vec<NamespaceBinding<'_>> {
        match &self.kind {
            Kind::StartElement { namespaces, .. } => namespaces
                .iter()
                .map(|(prefix, uri)| NamespaceBinding {
                    prefix: prefix.as_deref(),
                    uri,
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn view<'a>(
        &'a self,
        attributes: &'a [Attribute<'a>],
        namespaces: &'a [NamespaceBinding<'a>],
    ) -> XmlEvent<'a, 'a> {
        let kind = match &self.kind {
            Kind::StartDocument(declaration) => EventKind::StartDocument {
                declaration: declaration.as_ref(),
            },
            Kind::StartElement { name, empty, .. } => EventKind::StartElement {
                name: name.view(),
                attributes: Attributes::new(attributes),
                namespaces: Namespaces::new(namespaces),
                empty: *empty,
            },
            Kind::EndElement(name) => EventKind::EndElement { name: name.view() },
            Kind::Text(value) => EventKind::Text(value),
            Kind::EntityReference(value) => EventKind::EntityReference(value),
            Kind::CData(value) => EventKind::CData(value),
            Kind::Comment(value) => EventKind::Comment(value),
            Kind::ProcessingInstruction(target, data) => {
                EventKind::ProcessingInstruction { target, data }
            }
            Kind::Doctype(info) => EventKind::Doctype(DoctypeInfo {
                name: XmlText::from(info.name.as_str()),
                public_id: info
                    .public_id
                    .as_ref()
                    .map(|value| XmlText::from(value.as_str())),
                system_id: info
                    .system_id
                    .as_ref()
                    .map(|value| XmlText::from(value.as_str())),
            }),
            Kind::EndDocument => EventKind::EndDocument,
        };
        XmlEvent::new(kind).with_origin(self.origin.as_deref().map(EventOrigin::new))
    }

    pub(crate) fn with_event<R>(&self, consume: impl FnOnce(&XmlEvent<'_, '_>) -> R) -> R {
        consume(&self.view(&self.attributes(), &self.namespaces()))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct OwnedEvents(pub(crate) Vec<OwnedEvent>);

impl OwnedEvents {
    pub(crate) fn parse(xml: &str) -> Self {
        let mut reader = StringEventReader::from_str(xml);
        let mut events = Vec::new();
        while let Some(event) = reader.next_event() {
            events.push(OwnedEvent::capture(&event.unwrap()));
        }
        Self(events)
    }

    pub(crate) fn with_events<R>(&self, consume: impl FnOnce(&[XmlEvent<'_, '_>]) -> R) -> R {
        let attributes: Vec<_> = self.0.iter().map(OwnedEvent::attributes).collect();
        let namespaces: Vec<_> = self.0.iter().map(OwnedEvent::namespaces).collect();
        let events: Vec<_> = self
            .0
            .iter()
            .zip(&attributes)
            .zip(&namespaces)
            .map(|((event, attributes), namespaces)| event.view(attributes, namespaces))
            .collect();
        consume(&events)
    }

    pub(crate) fn prepare(&self) -> PreparedEvents<'_> {
        PreparedEvents {
            source: &self.0,
            attributes: self.0.iter().map(OwnedEvent::attributes).collect(),
            namespaces: self.0.iter().map(OwnedEvent::namespaces).collect(),
        }
    }
}

pub(crate) struct PreparedEvents<'a> {
    source: &'a [OwnedEvent],
    attributes: Vec<Vec<Attribute<'a>>>,
    namespaces: Vec<Vec<NamespaceBinding<'a>>>,
}

impl PreparedEvents<'_> {
    pub(crate) fn events(&self) -> Vec<XmlEvent<'_, '_>> {
        self.source
            .iter()
            .zip(&self.attributes)
            .zip(&self.namespaces)
            .map(|((event, attributes), namespaces)| event.view(attributes, namespaces))
            .collect()
    }
}

pub(crate) fn reborrow<'a>(event: &'a XmlEvent<'_, '_>) -> XmlEvent<'a, 'a> {
    XmlEvent::new(event.kind()).with_origin(event.event_origin())
}

macro_rules! event_fixture {
    ($events:ident, $xml:expr $(,)?) => {
        let fixture = $crate::owned_events::OwnedEvents::parse($xml);
        let prepared = fixture.prepare();
        let $events = prepared.events();
    };
}
pub(crate) use event_fixture;
