use core::fmt::Write as _;

use exemel::model::EventKind;
use exemel::{
    stream::adapters::StringEventReader,
    stream::{DtdPolicy, ReaderOptions},
};

const DEFAULT_BENCH_ELEMENT_COUNT: usize = 100;
const DEFAULT_BENCH_DECL_COUNT: usize = 64;

/// A fixed-size DTD/body pair with `default_count` applicable default attributes per element.
pub(in super::super) fn reader_default_count_document(default_count: usize) -> String {
    assert!(default_count <= DEFAULT_BENCH_DECL_COUNT);
    let mut xml = String::from("<!DOCTYPE root [\n");
    for i in 0..DEFAULT_BENCH_DECL_COUNT {
        let element = if i < default_count { "item" } else { "skip" };
        let _ = writeln!(xml, "<!ATTLIST {element} a{i:02} CDATA \"v\">");
    }
    xml.push_str("]><root>");
    for _ in 0..DEFAULT_BENCH_ELEMENT_COUNT {
        xml.push_str("<item/>");
    }
    xml.push_str("</root>");
    xml
}

/// Parse a DTD-default fixture and consume every applied attribute.
pub(in super::super) fn reader_apply_defaults(xml: &str) -> usize {
    let mut reader = StringEventReader::from_str_with_options(
        xml,
        &ReaderOptions::default().with_dtd(DtdPolicy::Parse),
    );
    let mut attributes = 0;
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement {
            attributes: attrs, ..
        } = event.unwrap().kind()
        {
            attributes += attrs.len();
        }
    }
    attributes
}

/// A validating entity-expansion fixture with controlled open-stack depth and reference count.
pub(in super::super) fn reader_entity_state_document(depth: usize, references: usize) -> String {
    let mut xml = String::from(
        "<!DOCTYPE root [\
         <!ELEMENT root ANY>\
         <!ELEMENT n ANY>\
         <!ELEMENT leaf EMPTY>\
         <!ENTITY e \"<leaf/>\">\
         ]><root>",
    );
    for _ in 0..depth {
        xml.push_str("<n xmlns:p=\"urn:p\">");
    }
    for _ in 0..references {
        xml.push_str("&e;");
    }
    for _ in 0..depth {
        xml.push_str("</n>");
    }
    xml.push_str("</root>");
    xml
}

/// Parse a validating entity-expansion fixture and consume every produced element.
pub(in super::super) fn reader_parse_entity_state(xml: &str) -> usize {
    let mut reader = StringEventReader::from_str_with_options(
        xml,
        &ReaderOptions::default()
            .with_dtd(DtdPolicy::Validate)
            .with_max_depth(256),
    );
    let mut elements = 0;
    while let Some(event) = reader.next_event() {
        if matches!(event.unwrap().kind(), EventKind::StartElement { .. }) {
            elements += 1;
        }
    }
    elements
}
