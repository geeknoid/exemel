//! Canonicalize a document and write the result to standard output.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,c14n --example c14n_canon`.

use exemel::c14n::CanonicalizationEngine;
use std::io;

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;
use std::io::Write;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<?xml version="1.0"?><doc z="1" a="2"><empty/></doc>"#,
    ))?;
    let memory = bytesbuf::mem::GlobalPool::new();
    let engine = CanonicalizationEngine::builder().build();
    let mut canonical = Vec::new();
    for chunk in engine.canonicalize(&doc, &memory) {
        let mut chunk = chunk?;
        while !chunk.is_empty() {
            canonical.write_all(chunk.first_slice())?;
            let count = chunk.first_slice().len();
            chunk.advance(count);
        }
    }
    // Canonical XML drops the declaration, sorts attributes, and expands empty elements.
    assert_eq!(canonical, br#"<doc a="2" z="1"><empty></empty></doc>"#);
    let mut output = io::stdout().lock();
    output.write_all(&canonical)?;
    writeln!(output)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
