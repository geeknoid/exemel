#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use std::iter;

#[test]
fn dom_and_xsd_batches_accept_owned_and_borrowed_events_and_retain_failures() {
    use exemel::dom::{EventParser, ParserItem, ReadOnlyEventParser};
    use exemel::model::XmlEvent;
    use exemel::stream::WriterOptions;
    use exemel::xsd::SchemaForStreaming;
    use std::cell::Cell;

    let xml = "<r>é😀 &amp; text</r>";
    event_fixture!(events, xml);
    let mut mutable = EventParser::new().unwrap();
    mutable.push_many(&events).unwrap();
    let ParserItem::Complete(mutable) = mutable.finish().unwrap().next_item().unwrap().unwrap()
    else {
        panic!("unexpected request");
    };
    let mut compact = ReadOnlyEventParser::new().unwrap();
    compact.push_many(events.iter().map(reborrow)).unwrap();
    let ParserItem::Complete(compact) = compact.finish().unwrap().next_item().unwrap().unwrap()
    else {
        panic!("unexpected request");
    };
    assert_eq!(
        mutable.to_xml_string().unwrap(),
        compact.to_xml_string().unwrap()
    );
    let schema = SchemaForStreaming::compile(Document::parse(StringEventReader::from_str("<xs:schema xmlns:xs='http://www.w3.org/2001/XMLSchema'><xs:element name='r' type='xs:string'/></xs:schema>")).unwrap()).unwrap().into_result().unwrap();
    let mut validator = schema.validate_events();
    validator.push_many(&events).unwrap();
    assert!(validator.finish().unwrap().is_valid());
    let consumed = Cell::new(0);
    let mut parser = EventParser::new().unwrap();
    let error = parser
        .push_many(
            [events.last().unwrap(), &events[0]]
                .into_iter()
                .inspect(|_| consumed.set(consumed.get() + 1)),
        )
        .unwrap_err();
    assert_eq!(consumed.get(), 1);
    assert_eq!(
        parser
            .push_many(iter::empty::<XmlEvent<'static, 'static>>())
            .unwrap_err(),
        error
    );

    let memory = GlobalPool::new();
    for limit in [1, 2, 7, 65_536] {
        let options = WriterOptions::new()
            .with_write_declaration(false)
            .with_output_chunk_size(size(limit));
        let expected = mutable.to_xml_string().unwrap();
        assert_eq!(
            collect(
                mutable.to_chunks_with_options(options.clone(), &memory),
                limit
            ),
            expected.as_bytes()
        );
        assert_eq!(
            collect(compact.to_chunks_with_options(options, &memory), limit),
            expected.as_bytes()
        );
    }
}

#[test]
fn lazy_batches_preserve_empty_input_cancellation_and_first_failure() {
    use exemel::c14n::CanonicalizationEngine;
    use exemel::model::XmlEvent;
    use exemel::schematron::SchematronForStreaming;
    use exemel::xslt::StylesheetForStreaming;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const SHEET: &str = "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='items/item'/></out></xsl:template><xsl:template match='item'><v a='é&amp;&quot;'><xsl:value-of select='value'/></v></xsl:template></xsl:stylesheet>";

    event_fixture!(events, "<items><item><value>text</value></item></items>");
    let sheet = StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let schema = SchematronForStreaming::compile(Document::parse(StringEventReader::from_str("<schema><pattern><rule context='item'><assert test='@id'>missing</assert></rule></pattern></schema>")).unwrap()).unwrap().into_result().unwrap();
    let engine = CanonicalizationEngine::builder().build();
    let memory = GlobalPool::new();
    macro_rules! lifecycle {
        ($create:expr) => {{
            let mut session = $create;
            assert_eq!(
                session
                    .push_many(std::iter::empty::<XmlEvent<'static, 'static>>())
                    .unwrap()
                    .count(),
                0
            );
            let consumed = AtomicUsize::new(0);
            let input = events
                .iter()
                .chain([events.last().unwrap(), events.last().unwrap()])
                .inspect(|_| {
                    consumed.fetch_add(1, Ordering::Relaxed);
                });
            let error = {
                let mut output = session.push_many(input).unwrap();
                let error = output.by_ref().find_map(Result::err).unwrap();
                assert!(output.next().is_none());
                error
            };
            assert_eq!(consumed.load(Ordering::Relaxed), events.len() + 1);
            assert_eq!(
                session
                    .push_many(std::iter::empty::<XmlEvent<'static, 'static>>())
                    .unwrap_err()
                    .to_string(),
                error.to_string()
            );
            assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
            for forget in [false, true] {
                let mut session = $create;
                let output = session.push_many(events.iter().map(reborrow)).unwrap();
                if forget {
                    std::mem::forget(output);
                } else {
                    drop(output);
                }
                let error = session.push_many(events.iter()).unwrap_err();
                assert!(error.to_string().contains("cancel"), "{error}");
                assert_eq!(session.finish().unwrap_err().to_string(), error.to_string());
            }
        }};
    }
    lifecycle!(sheet.transform_events(&memory).unwrap());
    lifecycle!(schema.validate_events());
    lifecycle!(engine.canonicalize_events(&memory));
}

use crate::batch_output::{collect, size};
use crate::owned_events::{event_fixture, reborrow};
use bytesbuf::mem::GlobalPool;
