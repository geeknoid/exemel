//! Parse XML, query its books, and write canonical XML.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,c14n,xpath --example pipeline`.

use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<catalog><book id="2">B</book><book id="1">A</book></catalog>"#,
    ))?;
    let mut books = Vec::new();
    for node in XPath::compile("//book")?.select_nodes(doc.root().as_node())? {
        let node = doc.resolve(node)?;
        let book = format!(
            "book {}: {}",
            node.as_element()
                .ok_or("the query selected a non-element node")?
                .attribute("id")
                .as_deref()
                .ok_or("book has no id")?,
            node.string_value()
        );
        println!("{book}");
        books.push(book);
    }
    // The query returns the books in document order.
    assert_eq!(books, ["book 2: B", "book 1: A"]);
    let memory = bytesbuf::mem::GlobalPool::new();
    let engine = CanonicalizationEngine::builder().build();
    let mut output = Vec::new();
    for chunk in engine.canonicalize(&doc, &memory) {
        chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
    }
    let canonical = String::from_utf8(output)?;
    assert_eq!(
        canonical,
        r#"<catalog><book id="2">B</book><book id="1">A</book></catalog>"#
    );
    println!("canonical: {canonical}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
