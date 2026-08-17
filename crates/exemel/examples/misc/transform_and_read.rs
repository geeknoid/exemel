//! Transform XML, parse the result into a document tree, and read its text.
//!
//! Run with `cargo run -p exemel --features xslt --example transform_and_read`.

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;
use exemel::xslt::TransformationItem;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let stylesheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><out><xsl:for-each select="/items/item"><xsl:value-of select="."/>,</xsl:for-each></out></xsl:template>
    </xsl:stylesheet>"#;

    let stylesheet =
        Stylesheet::compile(Document::parse(StringEventReader::from_str(stylesheet))?)?
            .into_result()?;
    let source = Document::parse(StringEventReader::from_str(
        "<items><item>a</item><item>b</item></items>",
    ))?;
    let memory = bytesbuf::mem::GlobalPool::new();
    let transform = stylesheet.transform(&source, &memory);
    let mut bytes = Vec::new();
    for item in transform {
        match item? {
            TransformationItem::Message(message) => {
                eprintln!("XSLT message: {message}");
            }
            TransformationItem::Document(request) => request.unavailable()?,
            TransformationItem::Output(mut chunk) => {
                chunk.consume_all_slices(|slice| bytes.extend_from_slice(slice));
            }
        }
    }
    let result = String::from_utf8(bytes)?;
    assert_eq!(result, "<?xml version=\"1.0\"?><out>a,b,</out>");

    let doc = Document::parse(StringEventReader::from_str(&result))?;
    let out = doc.document_element().ok_or("missing document element")?;
    assert_eq!(out.as_node().string_value(), "a,b,");

    println!("{result}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
