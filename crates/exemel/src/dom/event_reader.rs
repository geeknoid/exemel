//! Shared structural checks for constructing documents from pull events.

use super::event_structure::EventStructure;
use crate::stream::adapters::EventReader;
use crate::{Interner, Result, XmlEvent};

pub(super) fn drive_document_events<'a, R: EventReader<'a> + ?Sized>(
    reader: &mut R,
    mut consume: impl FnMut(
        &XmlEvent<'_>,
        &Interner,
        Option<crate::model::EventOrigin<'_>>,
    ) -> Result<()>,
) -> Result<()> {
    let mut structure = EventStructure::default();
    let mut names = None;
    while let Some(event) = reader.next_event() {
        let event = event?;
        let origin = event.event_origin();
        let normalized =
        // #[gamma::skip(try.propagate_to_unwrap, tag = "outofmem", reason = "normalize initializes its private Interner with Interner::new() (u32::MAX names / 4 GiB byte ceiling); triggering a try_intern Err through this caller exhausts memory.")]
        crate::normalized_event::normalize(&event, &mut names)?;
        let (event, interner) = normalized.parts();
        structure.push(event, interner)?;
        consume(event, interner, origin)?;
    }
    structure.finish()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, clippy::panic, reason = "test code")]

    use super::*;
    use crate::{DoctypeInfo, Error, ExpandedName, Position, QName, XmlText};
    use alloc::string::ToString;
    use alloc::vec;

    struct Events {
        events: vec::IntoIter<XmlEvent<'static>>,
        interner: Interner,
    }

    impl EventReader<'static> for Events {
        fn next_event(&mut self) -> Option<Result<crate::model::XmlEvent<'_, 'static>>> {
            self.events
                .next()
                .map(|event| Ok(crate::model::XmlEvent::from_raw(event, &self.interner)))
        }
    }

    #[test]
    fn structural_reader_rejects_invalid_event_sequences() {
        let mut interner = Interner::new();
        let local = interner.intern("root");
        let name = QName::local(local);
        let expanded = ExpandedName::new(None, local);
        let begin = XmlEvent::StartElement {
            name,
            expanded,
            attributes: vec![],
            namespaces: vec![],
            empty: false,
        };
        let end = XmlEvent::EndElement { name, expanded };
        let start_doc = XmlEvent::StartDocument { declaration: None };
        let doctype = XmlEvent::Doctype(DoctypeInfo {
            name: XmlText::from("root"),
            public_id: None,
            system_id: None,
        });
        let cases = [
            (
                vec![start_doc.clone(), start_doc.clone()],
                "start of document",
            ),
            (vec![XmlEvent::EndDocument], "end of document"),
            (
                vec![
                    start_doc.clone(),
                    begin.clone(),
                    end.clone(),
                    XmlEvent::EndDocument,
                    begin.clone(),
                ],
                "event after end of document",
            ),
            (
                vec![begin.clone(), end.clone(), begin.clone()],
                "single root",
            ),
            (vec![end.clone()], "mismatched end element"),
            (vec![doctype.clone(), doctype.clone()], "doctype"),
            (vec![begin.clone(), doctype.clone()], "doctype"),
            (
                vec![XmlEvent::Text(XmlText::from("unexpected"))],
                "single root",
            ),
            (
                vec![XmlEvent::CData(XmlText::from("unexpected"))],
                "single root",
            ),
            (
                vec![XmlEvent::EntityReference(XmlText::from("missing"))],
                "single root",
            ),
            (vec![start_doc.clone(), begin.clone()], "end of input"),
            (vec![begin.clone()], "end of input"),
            (vec![start_doc, XmlEvent::EndDocument], "end of document"),
            (vec![], "single root"),
        ];
        for (events, message) in cases {
            let mut reader = Events {
                events: events.into_iter(),
                interner: interner.clone(),
            };
            let error = drive_document_events(&mut reader, |_, _, _| Ok(())).unwrap_err();
            assert!(
                error.to_string().contains(message),
                "{error} did not contain {message}"
            );
        }
    }

    #[test]
    fn structural_reader_accepts_prolog_whitespace_and_forwards_events_in_order() {
        let mut interner = Interner::new();
        let local = interner.intern("root");
        let name = QName::local(local);
        let expanded = ExpandedName::new(None, local);
        let mut reader = Events {
            events: vec![
                XmlEvent::StartDocument { declaration: None },
                XmlEvent::Text(XmlText::from("\n  ")),
                XmlEvent::StartElement {
                    name,
                    expanded,
                    attributes: vec![],
                    namespaces: vec![],
                    empty: false,
                },
                XmlEvent::Text(XmlText::from("content")),
                XmlEvent::EndElement { name, expanded },
                XmlEvent::EndDocument,
            ]
            .into_iter(),
            interner,
        };
        let mut kinds = vec![];
        drive_document_events(&mut reader, |event, symbols, _| {
            assert_eq!(symbols.resolve(local), "root");
            kinds.push(match event {
                XmlEvent::StartDocument { .. } => "start",
                XmlEvent::EndDocument => "end",
                XmlEvent::StartElement { .. } => "open",
                XmlEvent::EndElement { .. } => "close",
                XmlEvent::Text(text) if text.as_str().trim().is_empty() => "whitespace",
                XmlEvent::Text(_) => "text",
                _ => panic!("unexpected event"),
            });
            Ok(())
        })
        .unwrap();
        assert_eq!(
            kinds,
            ["start", "whitespace", "open", "text", "close", "end"]
        );
    }

    #[test]
    fn structural_reader_propagates_reader_and_consumer_errors() {
        struct BrokenReader;
        impl EventReader<'static> for BrokenReader {
            fn next_event(&mut self) -> Option<Result<crate::model::XmlEvent<'_, 'static>>> {
                Some(Err(
                    Error::well_formedness(Position::START).with_context("source rejected event")
                ))
            }
        }

        let mut reader = Events {
            events: vec![XmlEvent::StartDocument { declaration: None }].into_iter(),
            interner: Interner::new(),
        };
        let err = drive_document_events(&mut reader, |_, _, _| {
            Err(Error::well_formedness(Position::START).with_context("consumer rejected event"))
        })
        .unwrap_err();
        assert!(err.to_string().contains("consumer rejected event"));

        let err = drive_document_events(&mut BrokenReader, |_, _, _| Ok(())).unwrap_err();
        assert!(err.to_string().contains("source rejected event"));
    }
}
