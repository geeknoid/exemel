//! Record and custom event reader for record-decoding contracts.
use core::mem;
use exemel::model::{EventKind, XmlEvent};

use exemel::serialization::PublicState;
use exemel::serialization::{Context, ElementState, Error as MappingError, FromXmlEvents};
use exemel::stream::adapters::{EventReader, StringEventReader};
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Record(pub(crate) String);

impl FromXmlEvents for Record {
    const ROOT_LOCAL: Option<&'static str> = Some("record");
    fn element_state() -> impl ElementState<Self> {
        let mut text = String::new();
        let mut depth = 0;
        PublicState::new(move |event: &XmlEvent<'_, '_>, _: &mut Context| {
            match event.kind() {
                EventKind::StartElement { .. } => depth += 1,
                EventKind::EndElement { .. } => {
                    depth -= 1;
                    if depth == 0 {
                        if text.is_empty() {
                            return Err(MappingError::MissingField("value".into()));
                        }
                        return Ok(Some(Self(mem::take(&mut text))));
                    }
                }
                EventKind::Text(value) | EventKind::CData(value) => text.push_str(value),
                _ => {}
            }
            Ok(None)
        })
    }
}

pub(crate) struct Custom<'a> {
    reader: StringEventReader<'a>,
    calls: usize,
}

impl<'a> Custom<'a> {
    pub(crate) fn new(input: &'a str) -> Self {
        Self {
            reader: StringEventReader::from_str(input),
            calls: 0,
        }
    }
}

impl<'a> EventReader<'a> for Custom<'a> {
    fn next_event(&mut self) -> Option<exemel::Result<XmlEvent<'_, 'a>>> {
        self.calls += 1;
        self.reader.next_event()
    }
}
