//! Build a document tree and print its XML.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example dom_build`.

use exemel::dom::Document;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let mut doc = Document::new()?;
    let list = doc.create_element("list")?.into_handle().as_node();
    doc.edit(doc.root_handle())?.append_child(list)?;
    for item in ["a", "b", "c"] {
        let el = doc.create_element("item")?.into_handle().as_node();
        let text = doc.create_text(item)?.into_handle();
        doc.edit(el)?.append_child(text)?;
        doc.edit(list)?.append_child(el)?;
    }
    let xml = doc.resolve(list)?.to_xml_string()?;
    assert_eq!(
        xml,
        "<list><item>a</item><item>b</item><item>c</item></list>"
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
