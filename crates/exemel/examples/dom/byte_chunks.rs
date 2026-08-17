//! Build a mutable document tree from byte chunks.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example dom_byte_chunks`.

use exemel::dom::{ByteParser, Document, DocumentOptions, ParserItem};
use exemel::stream::ReaderOptions;
use std::error::Error;
use std::iter;

fn parse_chunks(bytes: &[u8]) -> Result<Document, Box<dyn Error>> {
    let options = DocumentOptions::from(ReaderOptions::hardened());
    let mut parser = ByteParser::with_options(&options)?;
    for chunk in bytes.chunks(5).chain(iter::once(b"".as_slice())) {
        let mut operation = parser.push(chunk)?;
        while let Some(item) = operation.next_item() {
            match item? {
                ParserItem::Resource(request) => request.unavailable(),
                #[cfg(feature = "xinclude")]
                ParserItem::Include(request) => request.unavailable()?,
                _ => return Err("unexpected parser item before finish".into()),
            }
        }
    }
    // Finish rejects incomplete input before it returns the document.
    let mut operation = parser.finish()?;
    let mut document = None;
    while let Some(item) = operation.next_item() {
        match item? {
            ParserItem::Complete(complete) => document = Some(complete),
            ParserItem::Resource(request) => request.unavailable(),
            #[cfg(feature = "xinclude")]
            ParserItem::Include(request) => request.unavailable()?,
            _ => return Err("unexpected parser item".into()),
        }
    }
    document.ok_or_else(|| "the parser did not return a document".into())
}

fn run() -> Result<(), Box<dyn Error>> {
    let source = "<catalog><book>Rust</book><book>XML</book></catalog>";
    let document = parse_chunks(source.as_bytes())?;
    let xml = document.to_xml_string()?;
    assert!(xml.ends_with(source));
    println!("{xml}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
