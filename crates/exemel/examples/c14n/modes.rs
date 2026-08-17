//! Canonicalize a subtree with each supported algorithm, with and without comments.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,c14n --example c14n_modes`.

use exemel::c14n::{CanonicalizationEngine, CanonicalizationMode};
use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root xmlns:p="urn:p" xmlns:unused="urn:unused" xml:id="owner"><p:item b="2" a="1"><!--note--><empty/></p:item></root>"#,
    ))?;
    let item = doc
        .document_element()
        .ok_or("missing root")?
        .as_node()
        .child_elements()
        .next()
        .ok_or("missing item")?;

    let memory = bytesbuf::mem::GlobalPool::new();
    for (mode, start) in [
        (
            CanonicalizationMode::InclusiveXml10,
            r#"<p:item xmlns:p="urn:p" xmlns:unused="urn:unused" a="1" b="2" xml:id="owner">"#,
        ),
        (
            CanonicalizationMode::InclusiveXml11,
            r#"<p:item xmlns:p="urn:p" xmlns:unused="urn:unused" a="1" b="2">"#,
        ),
        (
            CanonicalizationMode::Exclusive,
            r#"<p:item xmlns:p="urn:p" a="1" b="2">"#,
        ),
    ] {
        for comments in [false, true] {
            let engine = CanonicalizationEngine::builder()
                .mode(mode)
                .comments(comments)
                .build();
            let mut output = Vec::new();
            for chunk in engine.canonicalize_subtree(item.as_node(), &memory) {
                chunk?.consume_all_slices(|slice| output.extend_from_slice(slice));
            }
            let canonical = String::from_utf8(output)?;
            let comment = if comments { "<!--note-->" } else { "" };
            assert_eq!(
                canonical,
                format!("{start}{comment}<empty></empty></p:item>")
            );
            println!("{mode:?}, comments={comments}: {canonical}");
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
