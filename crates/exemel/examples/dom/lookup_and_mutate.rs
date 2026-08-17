//! Look up an element by its declared ID, mutate it, and serialize the result.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example dom_lookup_and_mutate`.

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    // `xml:id` attributes feed the document's ID index without needing a DTD.
    let mut doc = Document::parse(StringEventReader::from_str(
        "<catalog><book xml:id=\"b1\">Alpha</book><book xml:id=\"b2\">Beta</book></catalog>",
    ))?;

    let retained = doc.element_by_id_handle("b1").ok_or("book b1 is missing")?;
    let mut book = doc.edit_element(retained)?;
    assert_eq!(book.as_ref().as_node().string_value(), "Alpha");

    book.set_attribute("rating", "5")?;
    assert_eq!(book.as_ref().attribute("rating").as_deref(), Some("5"));

    let serialized = book.as_ref().as_node().to_xml_string()?;
    assert!(serialized.contains("rating=\"5\""));
    println!("{serialized}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
