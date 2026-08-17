//! Narrow, opt-in entry points for benchmarking the crate-private raw tokenizer.
#![expect(
    clippy::missing_panics_doc,
    clippy::panic,
    clippy::unwrap_used,
    reason = "benchmark fixtures intentionally fail fast on invalid input"
)]

use super::super::namespace_reader::NamespaceReader;
use super::super::raw_reader::{RawEvent, RawReader, RawStep};

/// Count raw start-element tokens.
#[must_use]
pub fn raw_start_count(xml: &str) -> usize {
    let mut count = 0;
    for event in RawReader::new(xml) {
        if matches!(event.unwrap(), RawEvent::StartElement { .. }) {
            count += 1;
        }
    }
    count
}

/// Count raw start-element tokens with a selected attribute.
#[must_use]
pub fn raw_start_with_attribute_count(xml: &str, name: &str) -> usize {
    let mut count = 0;
    for event in RawReader::new(xml) {
        if let RawEvent::StartElement { attrs, .. } = event.unwrap()
            && attrs.get(name).is_some()
        {
            count += 1;
        }
    }
    count
}

/// Decode raw attribute values and sum their lengths.
#[must_use]
pub fn raw_attribute_value_bytes(xml: &str, skip_namespace_declarations: bool) -> usize {
    let mut bytes = 0;
    for event in RawReader::new(xml) {
        if let RawEvent::StartElement { attrs, .. } = event.unwrap() {
            for attribute in attrs {
                if skip_namespace_declarations
                    && (attribute.name == "xmlns" || attribute.name.starts_with("xmlns:"))
                {
                    continue;
                }
                bytes += attribute.unescape_value().unwrap().len();
            }
        }
    }
    bytes
}

/// Resolve raw start-element names and sum their namespace URI lengths.
#[must_use]
pub fn resolved_element_uri_bytes(xml: &str) -> usize {
    let mut reader = NamespaceReader::new(xml);
    let mut bytes = 0;
    while let Some(event) = reader.next() {
        if let RawEvent::StartElement { name, .. } = event.unwrap() {
            bytes += reader.resolve_element(name).uri.map_or(0, str::len);
        }
    }
    bytes
}

/// Count raw elements with a resolved namespace URI.
#[must_use]
pub fn resolved_element_count(xml: &str) -> usize {
    let mut reader = NamespaceReader::new(xml);
    let mut count = 0;
    while let Some(event) = reader.next() {
        if let RawEvent::StartElement { name, .. } = event.unwrap() {
            count += usize::from(reader.resolve_element(name).uri.is_some());
        }
    }
    count
}

/// Resolve raw attribute names, decode their values, and sum their lengths.
#[must_use]
pub fn resolved_attribute_uri_and_value_bytes(xml: &str) -> u64 {
    let mut reader = NamespaceReader::new(xml);
    let mut bytes = 0;
    while let Some(event) = reader.next() {
        if let RawEvent::StartElement { attrs, .. } = event.unwrap() {
            for attribute in attrs {
                if attribute.name == "xmlns" || attribute.name.starts_with("xmlns:") {
                    continue;
                }
                bytes += reader
                    .resolve_attribute(attribute.name)
                    .uri
                    .map_or(0, |uri| uri.len() as u64);
                bytes += attribute.unescape_value().unwrap().len() as u64;
            }
        }
    }
    bytes
}

/// Count raw start elements when the input is revealed in chunks.
#[must_use]
pub fn raw_incremental_start_count(xml: &str, chunk_size: usize) -> usize {
    assert!(chunk_size > 0, "chunk size must be nonzero");
    let mut offset = 0;
    let mut fed = chunk_size.min(xml.len());
    let mut count = 0;
    loop {
        let complete = fed >= xml.len();
        while !xml.is_char_boundary(fed) {
            fed += 1;
        }
        let mut reader = RawReader::new(&xml[..fed]);
        reader.rewind(offset);
        match reader.next_step(complete) {
            RawStep::Event(event) => {
                if matches!(event, RawEvent::StartElement { .. }) {
                    count += 1;
                }
                offset = reader.offset();
            }
            RawStep::NeedMore | RawStep::Eof if !complete => {
                fed = (fed + chunk_size).min(xml.len());
            }
            RawStep::Eof | RawStep::Error(_) => break,
            // coverage:off -- RawReader requests more only for incomplete input; complete mode yields an error.
            RawStep::NeedMore => panic!("complete input cannot need more bytes"),
            // coverage:on
        }
    }
    count
}

/// Count checked attributes of a single empty raw element.
#[must_use]
pub fn checked_attribute_count(xml: &str) -> usize {
    match RawReader::new(xml).next() {
        Some(Ok(RawEvent::StartElement {
            attrs, empty: true, ..
        })) => attrs.checked().fold(0, |count, attribute| {
            attribute.unwrap();
            count + 1
        }),
        other => panic!("expected one empty element, got {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        checked_attribute_count, raw_attribute_value_bytes, raw_incremental_start_count,
        raw_start_count, raw_start_with_attribute_count, resolved_attribute_uri_and_value_bytes,
        resolved_element_count, resolved_element_uri_bytes,
    };

    #[test]
    fn benchmark_facade_retains_raw_reader_semantics() {
        let xml =
            r#"<root xmlns="urn:default" xmlns:p="urn:p" id="a&amp;b"><p:child id="x"/></root>"#;
        assert_eq!(raw_start_count(xml), 2);
        assert_eq!(raw_incremental_start_count(xml, 7), 2);
        assert_eq!(raw_start_with_attribute_count(xml, "id"), 2);
        assert_eq!(raw_attribute_value_bytes(xml, true), 4);
        assert_eq!(resolved_element_uri_bytes(xml), 16);
        assert_eq!(resolved_element_count(xml), 2);
        assert_eq!(resolved_attribute_uri_and_value_bytes(xml), 4);
        assert_eq!(checked_attribute_count(r#"<e a="" b="x"/>"#), 2);
    }

    #[test]
    fn incremental_counter_handles_split_utf8_and_invalid_input() {
        assert_eq!(raw_incremental_start_count("<é><x/></é>", 2), 2);
        assert_eq!(raw_incremental_start_count("<r><", 1), 1);
    }

    #[test]
    #[should_panic(expected = "expected one empty element")]
    fn checked_attribute_counter_rejects_nonempty_input() {
        let _ = checked_attribute_count("<r></r>");
    }
}
