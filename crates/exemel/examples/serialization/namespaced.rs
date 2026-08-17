//! Write and read a struct with an XML attribute and a namespaced child element.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example serialization_namespaced`.

use exemel::{
    model,
    serialization::{FromXmlElement, ToXmlElement},
};
use std::error::Error;

#[derive(ToXmlElement, FromXmlElement, Debug, PartialEq)]
struct Item {
    #[xml(attribute)]
    id: u32,
    #[xml(namespace = "urn:catalog", prefix = "c")]
    name: String,
}

fn run() -> Result<(), Box<dyn Error>> {
    let item = Item {
        id: 7,
        name: "gadget".into(),
    };

    let xml = item.to_xml_element_string(model::XmlName::new("item"))?;
    assert!(xml.contains(r#"id="7""#));
    assert!(xml.contains(r#"xmlns:c="urn:catalog""#));
    assert!(xml.contains("<c:name"));

    let back = Item::from_xml(&xml)?;
    assert_eq!(back, item);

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
