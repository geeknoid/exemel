//! Shared inputs and drain helpers for the event-reader contract tests.
#![expect(clippy::unwrap_used, clippy::panic, reason = "test helpers")]

use exemel::Error;
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::EventReader;

pub(crate) const EXTERNAL_INPUTS: &[&str] = &[
    "<!DOCTYPE r SYSTEM 'file:///not-loaded.dtd'><r/>",
    "<!DOCTYPE r SYSTEM 'https://invalid.example/not-loaded.dtd'><r/>",
    "<!DOCTYPE r [<!ENTITY e SYSTEM 'not-loaded.xml'>]><r>&e;</r>",
    "<!DOCTYPE r [<!ENTITY % e SYSTEM 'not-loaded.dtd'>%e;]><r/>",
];

pub(crate) const MALFORMED_INPUTS: &[&str] = &[
    "",
    "<r>",
    "<r><a/></wrong>",
    "<r/><extra/>",
    "<r/>trailing",
    "<r/> <!-- unfinished",
    "<r>&unknown;</r>",
    "<r a='unfinished",
    "<r/>\0",
];

pub(crate) const METADATA_INPUT: &str = "<!DOCTYPE r [
    <!ATTLIST r id ID #IMPLIED color CDATA 'blue'>
    <!NOTATION jpg SYSTEM 'image/jpeg'>
    <!ENTITY logo SYSTEM 'logo.jpg' NDATA jpg>
]><r id='one' xml:space='preserve'><child/></r>";

pub(crate) fn failure<'a>(mut events: impl EventReader<'a>) -> Error {
    for _ in 0..100 {
        match events.next_event().expect("error must be an item") {
            Err(error) => {
                assert!(events.next_event().is_none());
                assert!(events.next_event().is_none());
                return error;
            }
            Ok(event) => assert!(!matches!(event.kind(), XmlEvent::EndDocument)),
        }
    }
    panic!("input did not fail");
}

pub(crate) fn text<'a>(mut events: impl EventReader<'a>) -> String {
    let mut output = String::new();
    while let Some(event) = events.next_event() {
        if let XmlEvent::Text(value) | XmlEvent::CData(value) = event.unwrap().kind() {
            output.push_str(value);
        }
    }
    output
}

pub(crate) fn drain<'a>(mut events: impl EventReader<'a>) -> usize {
    let mut count = 0;
    while let Some(event) = events.next_event() {
        event.unwrap();
        count += 1;
    }
    count
}

pub(crate) fn requesting_resources<'a, R: EventReader<'a>>(mut reader: R) -> R {
    assert!(matches!(
        reader
            .next_event_with_resources(None, &mut |_| {
                panic!("no resource request before the document start")
            })
            .as_ref()
            .map(|event| event.as_ref().unwrap().kind()),
        Some(XmlEvent::StartDocument { .. })
    ));
    reader
}

macro_rules! assert_metadata {
    ($events:expr) => {{
        let events = &mut $events;
        assert_eq!(events.declared_id_attributes().len(), 0);
        assert_eq!(events.attribute_defaults().count(), 0);
        events.for_each_unparsed_entity(&mut |_, _| panic!("no entities before the DTD"));
        let mut child_seen = false;
        while let Some(event) = events.next_event() {
            let child = matches!(event.unwrap().kind(), exemel::model::EventKind::StartElement { name, .. } if name.local == "child");
            if child {
                child_seen = true;
                assert_eq!(events.xml_space(), exemel::model::XmlSpace::Preserve);
                let id = events.declared_id_attributes().into_iter().next().unwrap();
                assert_eq!(id.element(), "r");
                assert_eq!(id.attribute(), "id");
                let default = events.attribute_defaults().next().unwrap();
                assert_eq!(default.attribute(), "color");
                assert_eq!(default.value(), "blue");
                let mut entities = Vec::new();
                events.for_each_unparsed_entity(&mut |name, system_id| {
                    entities.push((name, system_id))
                });
                assert_eq!(entities, [("logo", "logo.jpg")]);
            }
        }
        assert!(child_seen);
    }};
}

pub(crate) use assert_metadata;
