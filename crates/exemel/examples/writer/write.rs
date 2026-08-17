//! Write a small XML document to standard output.
//!
//! Run with `cargo run -p exemel --example writer_write`.

use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::stream::adapters::IoEventWriter;
use std::error::Error;
use std::io;

fn run() -> Result<(), Box<dyn Error>> {
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut w = IoEventWriter::new(Vec::new(), &memory);
    let name = XmlName::new("hello");
    for event in [
        XmlEvent::new(EventKind::StartDocument { declaration: None }),
        XmlEvent::start_element(name),
        XmlEvent::text("world"),
        XmlEvent::end_element(name),
        XmlEvent::new(EventKind::EndDocument),
    ] {
        w.push(&event)?;
    }
    let xml = String::from_utf8({
        w.finish()?;
        w.into_inner()
            .map_err(|_writer| io::Error::other("writer did not finish"))?
    })?;
    assert_eq!(xml, r#"<?xml version="1.0"?><hello>world</hello>"#);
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
