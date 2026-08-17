//! Read encoded XML from byte chunks, including chunks that split characters.
//!
//! Run with `cargo run -p exemel --example reader_byte_chunks`.

use exemel::model::EventKind;
use exemel::stream::{ByteReader, ReaderItem, ReaderOptions};
use std::error::Error;
use std::iter;

fn text_events(bytes: &[u8]) -> exemel::Result<String> {
    let mut reader = ByteReader::with_options(&ReaderOptions::hardened());
    let mut text = String::new();
    // An empty chunk does not end input. Drain each operation before pushing again.
    for chunk in bytes.chunks(3).chain(iter::once(b"".as_slice())) {
        let mut operation = reader.push(chunk)?;
        while let Some(item) = operation.next_item() {
            match item? {
                ReaderItem::Event(event) => {
                    if let EventKind::Text(value) = event.kind() {
                        text.push_str(value);
                    }
                }
                ReaderItem::Resource(request) => request.unavailable(),
            }
        }
    }
    // Finish rejects incomplete XML and emits any remaining events.
    let mut operation = reader.finish()?;
    while let Some(item) = operation.next_item() {
        match item? {
            ReaderItem::Event(event) => {
                if let EventKind::Text(value) = event.kind() {
                    text.push_str(value);
                }
            }
            ReaderItem::Resource(request) => request.unavailable(),
        }
    }
    Ok(text)
}

fn run() -> Result<(), Box<dyn Error>> {
    let utf8 = "<message>caf\u{e9} \u{1f600}</message>";
    // A byte order mark identifies the UTF-16 byte order.
    let mut utf16 = vec![0xff, 0xfe];
    for unit in utf8.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    let latin1 = b"<?xml version=\"1.0\" encoding=\"ISO-8859-1\"?><message>caf\xe9</message>";
    for (encoding, input, expected) in [
        ("UTF-8", utf8.as_bytes(), "caf\u{e9} \u{1f600}"),
        ("UTF-16LE", utf16.as_slice(), "caf\u{e9} \u{1f600}"),
        ("ISO-8859-1", latin1.as_slice(), "caf\u{e9}"),
    ] {
        let text = text_events(input)?;
        assert_eq!(text, expected);
        println!("{encoding}: {text:?}");
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn finish_rejects_truncated_input() -> exemel::Result<()> {
    let mut reader = ByteReader::with_options(&ReaderOptions::hardened());
    let mut operation = reader.push(b"<message>unfinished")?;
    while let Some(item) = operation.next_item() {
        let _ = item?;
    }
    drop(operation);
    let mut operation = reader.finish()?;
    let mut rejected = false;
    while let Some(item) = operation.next_item() {
        if item.is_err() {
            rejected = true;
        }
    }
    assert!(rejected, "finish must reject an unclosed element");
    Ok(())
}
