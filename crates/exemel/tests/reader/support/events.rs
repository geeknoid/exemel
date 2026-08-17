//! Event collection and error-kind helpers shared by the reader test files.
#![expect(clippy::panic, reason = "test helpers")]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use core::result;
use exemel::Result;
use exemel::model::{EventKind as XmlEvent, QName, XmlEvent as Event, XmlName};
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};

/// Collect all events, resolving names to strings for easy assertions.
pub(crate) fn events(xml: &str) -> Result<Vec<Ev>> {
    let mut r = StringEventReader::from_str(xml);
    let mut out = Vec::new();
    while let Some(ev) = r.next_event() {
        let ev = ev?;
        out.push(Ev::from(&ev));
    }
    Ok(out)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ev {
    StartDoc,
    Start {
        name: String,
        ns: Option<String>,
        attrs: Vec<(String, Option<String>, String)>,
        empty: bool,
    },
    End(String),
    Text(String),
    EntityRef(String),
    CData(String),
    Comment(String),
    Pi(String, String),
    Doctype(String),
    EndDoc,
}

impl Ev {
    pub(crate) fn from(ev: &Event<'_, '_>) -> Self {
        match ev.kind() {
            XmlEvent::StartDocument { .. } => Self::StartDoc,
            XmlEvent::EndDocument => Self::EndDoc,
            XmlEvent::StartElement {
                name,
                attributes,
                empty,
                ..
            } => Self::Start {
                name: display_name(name),
                ns: name.namespace.map(Into::into),
                attrs: attributes
                    .iter()
                    .map(|a| {
                        (
                            display_name(a.name),
                            a.name.namespace.map(Into::into),
                            a.value.into(),
                        )
                    })
                    .collect(),
                empty,
            },
            XmlEvent::EndElement { name, .. } => Self::End(display_name(name)),
            XmlEvent::Text(t) => Self::Text(t.into()),
            XmlEvent::EntityReference(t) => Self::EntityRef(t.into()),
            XmlEvent::CData(t) => Self::CData(t.into()),
            XmlEvent::Comment(t) => Self::Comment(t.into()),
            XmlEvent::ProcessingInstruction { target, data } => {
                Self::Pi(target.into(), data.into())
            }
            XmlEvent::Doctype(d) => Self::Doctype(d.name.as_str().into()),
        }
    }
}

pub(crate) fn display_name(name: XmlName<'_>) -> String {
    QName {
        prefix: name.prefix,
        local: name.local,
    }
    .to_string()
}

pub(crate) fn start(name: &str) -> Ev {
    Ev::Start {
        name: name.into(),
        ns: None,
        attrs: Vec::new(),
        empty: false,
    }
}

pub(crate) fn err_kind(xml: &str) -> ErrorKind {
    let mut r = StringEventReader::from_str(xml);
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return ErrorKind::from(&e),
            None => panic!("expected an error for {xml:?}"),
        }
    }
}

pub(crate) fn err_kind_opts(xml: &str, opts: ReaderOptions) -> ErrorKind {
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return ErrorKind::from(&e),
            None => panic!("expected an error for {xml:?}"),
        }
    }
}

pub(crate) fn validate(xml: &str) -> Result<()> {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    while let Some(ev) = r.next_event() {
        ev?;
    }
    Ok(())
}

pub(crate) fn read_all(xml: &str, opts: ReaderOptions) -> Result<Vec<Ev>> {
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    let mut out = Vec::new();
    while let Some(ev) = r.next_event() {
        out.push(Ev::from(&ev?));
    }
    Ok(out)
}

pub(crate) fn err_kind_resolver(xml: &str, opts: ReaderOptions, text: &'static str) -> ErrorKind {
    let mut r = ResourceReader::new(xml, &opts, |_, _| Some(text.into()));
    loop {
        match r.next_event() {
            Some(Ok(_)) => {}
            Some(Err(e)) => return ErrorKind::from(&e),
            None => panic!("expected an error for {xml:?}"),
        }
    }
}

/// exemel's verdict: `Ok(())` if the document is well-formed, else the first error's kind.
pub(crate) fn exemel(xml: &str) -> result::Result<(), ErrorKind> {
    let mut r = StringEventReader::from_str(xml);
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            return Err(ErrorKind::from(&e));
        }
    }
    Ok(())
}
