//! Fragment mode, shared by every writer.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::support::fragments;
use bytesbuf::mem::GlobalPool;
use exemel::model::{DoctypeInfo, EventKind, XmlEvent, XmlName, XmlText};
use exemel::stream::EventWriter;
use exemel::stream::adapters::{BytesWriter, IoEventWriter};

fn element() -> (XmlEvent<'static, 'static>, XmlEvent<'static, 'static>) {
    let name = XmlName::new("r");
    (
        XmlEvent::new(EventKind::StartElement {
            name,
            attributes: (&[][..]).into(),
            namespaces: (&[][..]).into(),
            empty: true,
        }),
        XmlEvent::end_element(name),
    )
}

#[test]
fn all_writers_share_balanced_fragment_rules_and_output() {
    let memory = GlobalPool::new();
    let (start, end) = element();
    let (second_start, second_end) = element();
    let events = [
        XmlEvent::text("before & "),
        XmlEvent::new(EventKind::Comment("comment")),
        start,
        XmlEvent::new(EventKind::CData("<raw>")),
        XmlEvent::new(EventKind::ProcessingInstruction {
            target: "pi",
            data: "data",
        }),
        end,
        second_start,
        second_end,
        XmlEvent::text("after"),
    ];
    let options = fragments();
    let mut bytes = BytesWriter::with_options(options.clone(), &memory);
    let mut io = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
    let mut chunks = EventWriter::with_options(options.clone(), &memory);
    let mut output = Vec::new();
    for event in &events {
        bytes.push(event).unwrap();
        io.push(event).unwrap();
        for chunk in chunks.push(event).unwrap() {
            chunk
                .unwrap()
                .consume_all_slices(|slice| output.extend_from_slice(slice));
        }
    }
    if let Some(mut chunk) = chunks.finish().unwrap() {
        chunk.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    io.finish().unwrap();
    let expected = b"before &amp; <!--comment--><r><![CDATA[<raw>]]><?pi data?></r><r></r>after";
    assert_eq!(output, expected);
    assert_eq!(bytes.finish_bytes().unwrap().to_vec(), expected);
    assert_eq!(io.into_inner().unwrap(), expected);

    assert!(
        EventWriter::with_options(options.clone(), &memory)
            .finish()
            .unwrap()
            .is_none()
    );
    assert!(
        BytesWriter::with_options(options.clone(), &memory)
            .finish_bytes()
            .unwrap()
            .is_empty()
    );
    let mut io = IoEventWriter::with_options(Vec::new(), options, &memory);
    io.finish().unwrap();
    io.finish().unwrap();
    assert_eq!(io.into_inner().unwrap(), [] as [u8; 0]);
}

#[test]
fn rejects_boundaries_unbalanced_elements_and_entity_references() {
    let memory = GlobalPool::new();
    let (start, end) = element();
    let doctype = XmlEvent::new(EventKind::Doctype(DoctypeInfo {
        name: XmlText::from("r"),
        public_id: None,
        system_id: None,
    }));
    for events in [
        vec![XmlEvent::new(EventKind::StartDocument {
            declaration: None,
        })],
        vec![XmlEvent::new(EventKind::EndDocument)],
        vec![XmlEvent::new(EventKind::EntityReference("amp"))],
        vec![doctype],
        vec![end],
        vec![start],
    ] {
        let options = fragments();
        let mut bytes = BytesWriter::with_options(options.clone(), &memory);
        let mut io = IoEventWriter::with_options(Vec::new(), options.clone(), &memory);
        let mut chunks = EventWriter::with_options(options, &memory);
        let mut expected = None;
        for event in &events {
            let a = bytes.push(event);
            let b = io.push(event);
            let c = chunks
                .push(event)
                .unwrap()
                .collect::<exemel::Result<Vec<_>>>();
            assert_eq!(a.as_ref().err(), b.as_ref().err());
            assert_eq!(a.as_ref().err(), c.as_ref().err());
            expected = a.err();
        }
        let a = bytes.finish_bytes().unwrap_err();
        assert_eq!(io.finish().unwrap_err(), a);
        assert_eq!(chunks.finish().unwrap_err(), a);
        if let Some(expected) = expected {
            assert_eq!(a, expected);
        }
    }
}
