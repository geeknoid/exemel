//! The documents that the streaming-reader benchmarks and their heap measurements share.
//!
//! The Callgrind rows in the `reader` target and the allocation rows in `reader_stream_memory`
//! must describe the same bytes, so both build their inputs here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::corpus;
use std::fs;
use std::process;

/// The documents that the byte-reader benchmarks push through the production decoder.
#[derive(Clone, Copy)]
pub(crate) enum StreamDocument {
    Attributes,
    Forwarding,
    Wide,
    Deep,
    Text,
    Namespaces,
}

#[derive(Clone, Copy)]
pub(crate) enum StreamEncoding {
    Utf8,
    Utf16Le,
    Latin1,
}

pub(crate) const CHUNK_4K: usize = 4 * 1024;
pub(crate) const CHUNK_64K: usize = 64 * 1024;
pub(crate) const ONE_SLICE: usize = usize::MAX;

/// Attribute-heavy elements (many attributes per start tag → the attribute-scan/dedup path).
pub(crate) fn attribute_document() -> String {
    let mut s = String::from("<root>");
    for i in 0..500 {
        s.push_str(&format!(
            r#"<item id="{i}" a="1" b="2" c="3" d="4" e="5" f="6" g="7" h="8" title="row {i}">x</item>"#
        ));
    }
    s.push_str("</root>");
    s
}

/// Every record carries enough attributes and namespace declarations to exercise both sink
/// conversion buffers. Repeating the declarations per item makes allocation growth visible.
pub(crate) fn forwarding_document(records: usize) -> String {
    let mut xml = String::from("<root>");
    for _ in 0..records {
        xml.push_str(
            r#"<item xmlns:p="urn:p" xmlns:q="urn:q" id="same" a="1" b="2" c="3" d="4" p:code="same" q:kind="k">value</item>"#,
        );
    }
    xml.push_str("</root>");
    xml
}

/// The `wide` corpus document with two recoverable errors in every record: a stray end tag that
/// recover mode drops, and an unclosed `price` element that the enclosing end tag closes.
pub(crate) fn recover_document() -> String {
    corpus::default_document(corpus::Shape::Wide)
        .replace("</name>", "</name></wrong>")
        .replace("</price></item>", "</item>")
}

pub(crate) fn stream_text(document: StreamDocument) -> String {
    match document {
        StreamDocument::Attributes => attribute_document(),
        StreamDocument::Forwarding => forwarding_document(1_000),
        StreamDocument::Wide => corpus::default_document(corpus::Shape::Wide),
        StreamDocument::Deep => corpus::default_document(corpus::Shape::Deep),
        StreamDocument::Text => corpus::default_document(corpus::Shape::Text),
        StreamDocument::Namespaces => corpus::default_document(corpus::Shape::Namespaces),
    }
}

/// Declare ISO-8859-1 and turn about one character in ten into a Latin-1 character above U+007F.
///
/// Only text content and attribute values change, never names, markup, or entity references.
pub(crate) fn latin1_text(ascii: &str) -> String {
    const HIGH: [char; 8] = ['é', 'ü', 'ö', 'à', 'ç', 'ñ', 'ß', 'ø'];
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?>");
    let mut total = out.len();
    let mut high = 0;
    let mut in_tag = false;
    let mut quote = None;
    let mut in_reference = false;
    for ch in ascii.chars() {
        let content = match (in_tag, quote) {
            (false, _) => !in_reference && ch != '<' && ch != '&',
            (true, Some(open)) => !in_reference && ch != open && ch != '&',
            (true, None) => false,
        };
        match ch {
            '<' if quote.is_none() => in_tag = true,
            '>' if quote.is_none() => in_tag = false,
            '"' | '\'' if in_tag => {
                quote = match quote {
                    None => Some(ch),
                    Some(open) if open == ch => None,
                    other => other,
                };
            }
            '&' => in_reference = true,
            ';' => in_reference = false,
            _ => {}
        }
        total += 1;
        if content && ch.is_ascii_alphanumeric() && high * 10 < total {
            out.push(HIGH[usize::from(ch as u8) % HIGH.len()]);
            high += 1;
        } else {
            out.push(ch);
        }
    }
    out
}

/// The text a correct decoder produces from [`encoded`] for the same arguments.
pub(crate) fn decoded_text(document: StreamDocument, encoding: StreamEncoding) -> String {
    let text = stream_text(document);
    match encoding {
        StreamEncoding::Utf8 | StreamEncoding::Utf16Le => text,
        StreamEncoding::Latin1 => latin1_text(&text),
    }
}

pub(crate) fn encoded(document: StreamDocument, encoding: StreamEncoding) -> Vec<u8> {
    let text = decoded_text(document, encoding);
    match encoding {
        StreamEncoding::Utf8 => text.into_bytes(),
        StreamEncoding::Utf16Le => {
            let mut bytes = vec![0xFF, 0xFE];
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes
        }
        StreamEncoding::Latin1 => text
            .chars()
            .map(|ch| u8::try_from(u32::from(ch)).unwrap())
            .collect(),
    }
}

/// A wide-shape corpus file of about `size` bytes, written once per process.
pub(crate) fn wide_file(size: usize) -> PathBuf {
    static FILES: Mutex<BTreeMap<usize, PathBuf>> = Mutex::new(BTreeMap::new());
    FILES
        .lock()
        .unwrap()
        .entry(size)
        .or_insert_with(|| {
            let directory = Path::new(env!("CARGO_TARGET_TMPDIR"));
            let path = directory.join(format!("reader-wide-{size}.xml"));
            let staging = directory.join(format!("reader-wide-{size}.{}.tmp", process::id()));
            fs::write(&staging, corpus::document(corpus::Shape::Wide, size)).unwrap();
            fs::rename(&staging, &path).unwrap();
            path
        })
        .clone()
}
