//! Build a compact read-only document directly from bytes and query it with `XPath`.
//!
//! Run with `cargo run -p exemel --features readonly-dom,xpath --example dom_read_only`.

use exemel::dom::{DocumentOptions, ParserItem, ReadOnlyByteParser, ReadOnlyDocument};
use exemel::stream::ReaderOptions;
use exemel::xpath::XPath;
use std::error::Error;

fn parse_chunks(bytes: &[u8]) -> Result<ReadOnlyDocument, Box<dyn Error>> {
    let options = DocumentOptions::from(ReaderOptions::hardened());
    // Keep inclusion loading disabled to avoid building a mutable tree first.
    let mut parser = ReadOnlyByteParser::with_options(&options)?;
    for chunk in bytes.chunks(5) {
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
    let document = parse_chunks(b"<catalog><book>Rust</book><book>XML</book></catalog>")?;
    let query = XPath::compile("/catalog/book")?;
    let books = query.select_nodes(document.root().as_node())?;
    assert_eq!(books.len(), 2);
    println!("selected {} books from the read-only document", books.len());
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
