//! Write an element with an attribute and a numeric text value.
//!
//! Run with `cargo run -p exemel --example writer_attributes`.

use exemel::model::{Attribute, EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::IoEventWriter;
use std::error::Error;
use std::io;

fn measurement() -> Result<String, Box<dyn Error>> {
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut w = IoEventWriter::new(Vec::new(), &memory);
    let name = XmlName::new("measurement");
    let attributes = [Attribute {
        name: XmlName::new("unit"),
        value: "ms",
    }];
    // Document writers require both document boundaries.
    // The default configuration emits an XML declaration.
    w.push(&XmlEvent::new(EventKind::StartDocument {
        declaration: None,
    }))?;
    w.push(&XmlEvent::start_element(name).with_attributes(&attributes)?)?;
    let value = 42_u64.to_string();
    w.push(&XmlEvent::text(&value))?;
    w.push(&XmlEvent::end_element(name))?;
    w.push(&XmlEvent::new(EventKind::EndDocument))?;

    w.finish()?;
    Ok(String::from_utf8(w.into_inner().map_err(|_writer| {
        io::Error::other("writer did not finish")
    })?)?)
}

fn run() -> Result<(), Box<dyn Error>> {
    let out = measurement()?;
    assert_eq!(
        out,
        r#"<?xml version="1.0"?><measurement unit="ms">42</measurement>"#
    );
    println!("{out}");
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
fn writes_a_complete_document_with_attributes() -> Result<(), Box<dyn Error>> {
    assert_eq!(
        measurement()?,
        r#"<?xml version="1.0"?><measurement unit="ms">42</measurement>"#
    );
    Ok(())
}
