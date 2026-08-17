//! Construct a document tree with nested edit callbacks.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example dom_functional`.

use exemel::dom::Document;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let items = ["a", "b", "c"];

    let mut doc = Document::new()?;
    doc.append_element_with("list", |list| {
        list.set_attribute("count", items.len().to_string())?;
        for item in items {
            list.append_element_with("item", |element| element.set_text(item))?;
        }
        Ok(list)
    })?;

    let xml = doc
        .document_element()
        .ok_or("missing document element")?
        .as_node()
        .to_xml_string()?;
    assert_eq!(
        xml,
        r#"<list count="3"><item>a</item><item>b</item><item>c</item></list>"#
    );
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
