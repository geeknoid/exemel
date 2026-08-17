//! Indent XML that contains only element children.
//!
//! Run with `cargo run -p exemel --example writer_pretty`.

use exemel::model::{EventKind, XmlEvent, XmlName};
use exemel::{stream::WriterOptions, stream::adapters::IoEventWriter};
use std::error::Error;
use std::io;

fn run() -> Result<(), Box<dyn Error>> {
    let options = WriterOptions::default().with_indent(Some("  ".into()));
    let memory = bytesbuf::mem::GlobalPool::new();
    let mut w = IoEventWriter::with_options(Vec::new(), options, &memory);
    let list = XmlName::new("list");
    let item_name = XmlName::new("item");
    w.push(&XmlEvent::new(EventKind::StartDocument {
        declaration: None,
    }))?;
    w.push(&XmlEvent::start_element(list))?;
    for item in ["a", "b"] {
        w.push(&XmlEvent::start_element(item_name))?;
        w.push(&XmlEvent::text(item))?;
        w.push(&XmlEvent::end_element(item_name))?;
    }
    w.push(&XmlEvent::end_element(list))?;
    w.push(&XmlEvent::new(EventKind::EndDocument))?;

    let out = String::from_utf8({
        w.finish()?;
        w.into_inner()
            .map_err(|writer| io::Error::other(format!("writer did not finish: {writer:?}")))?
    })?;
    // Indentation adds whitespace. Do not enable it when that whitespace changes the meaning.
    assert!(out.contains("\n  <item>a</item>"), "out: {out:?}");
    assert!(out.contains("<item>b</item>"));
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
