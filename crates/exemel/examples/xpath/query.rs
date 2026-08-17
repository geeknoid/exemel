//! Run an `XPath` query and print the selected nodes.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,xpath --example xpath_query`.

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        "<books><book>A</book><book>B</book></books>",
    ))?;
    let xp = XPath::compile("//book")?;
    let mut books = Vec::new();
    for node in xp.select_nodes(doc.root().as_node())? {
        let book = doc.resolve(node)?.string_value().to_string();
        println!("book: {book}");
        books.push(book);
    }
    assert_eq!(books, ["A", "B"]);
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
