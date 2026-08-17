#![expect(clippy::unwrap_used, clippy::panic, reason = "test assertions")]

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;

#[test]
fn bytes_and_documents_match_with_tiny_output_limits() {
    use exemel::xslt::{Stylesheet, StylesheetForStreaming, TransformationOptions};
    use std::sync::atomic::{AtomicUsize, Ordering};
    const SHEET: &str = "<xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'><xsl:output method='xml' omit-xml-declaration='yes'/><xsl:template match='/'><out><xsl:apply-templates select='items/item'/></out></xsl:template><xsl:template match='item'><v a='é&amp;&quot;'><xsl:value-of select='value'/></v></xsl:template></xsl:stylesheet>";

    let xml =
        "<items><item><value>é😀&amp;&lt;</value></item><item><value>more</value></item></items>";
    event_fixture!(events, xml);
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let stream = StylesheetForStreaming::compile(
        Document::parse(StringEventReader::from_str(SHEET)).unwrap(),
    )
    .unwrap()
    .into_result()
    .unwrap();
    let sheet = Stylesheet::compile(Document::parse(StringEventReader::from_str(SHEET)).unwrap())
        .unwrap()
        .into_result()
        .unwrap();
    let memory = GlobalPool::new();
    let expected = transformed(sheet.transform(&doc, &memory), 65_536);
    for limit in [1, 2, 3, 7, 65_536] {
        let options = TransformationOptions::new().with_output_chunk_size(size(limit));
        assert_eq!(
            transformed(sheet.transform_with_options(&doc, options, &memory), limit),
            expected
        );
        let mut session = stream
            .transform_events(&memory)
            .unwrap()
            .with_output_chunk_size(size(limit));
        let consumed = AtomicUsize::new(0);
        let items = session
            .push_many(events.iter().inspect(|_| {
                consumed.fetch_add(1, Ordering::Relaxed);
            }))
            .unwrap();
        assert_eq!(consumed.load(Ordering::Relaxed), 0);
        assert_eq!(transformed(items, limit), expected);
        session.finish().unwrap();
        let mut session = stream
            .transform_bytes(&memory)
            .unwrap()
            .with_output_chunk_size(size(limit));
        let mut actual = transformed(session.push(xml.as_bytes()).unwrap(), limit);
        actual.extend(transformed(session.finish().unwrap(), limit));
        assert_eq!(actual, expected);
    }
}

use crate::batch_output::{collect, size};
use crate::owned_events::event_fixture;
use bytesbuf::mem::GlobalPool;

fn transformed(
    items: impl IntoIterator<Item = exemel::Result<TransformationItem>>,
    limit: usize,
) -> Vec<u8> {
    collect(
        items.into_iter().map(|item| {
            item.map(|item| match item {
                TransformationItem::Output(bytes) => bytes,
                other => panic!("unexpected item: {other:?}"),
            })
        }),
        limit,
    )
}

use exemel::xslt::TransformationItem;
