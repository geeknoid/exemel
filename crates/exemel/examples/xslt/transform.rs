//! Apply a stylesheet and report its messages.
//!
//! Run with `cargo run -p exemel --features xslt --example xslt_transform`.

use exemel::dom::Document;
use exemel::dom::DocumentFilter;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;
use exemel::xslt::TransformationItem;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let sheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
      <xsl:template match="/">
        <xsl:message>Creating a greeting</xsl:message>
        <greeting><xsl:value-of select="/doc/name"/></greeting>
      </xsl:template>
    </xsl:stylesheet>"#;
    let sheet = Stylesheet::compile({
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
            DocumentOptions::default().with_filter(DocumentFilter::XSLT),
        );
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                sheet,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }?)?
    .into_result()?;
    let source = Document::parse(StringEventReader::from_str("<doc><name>world</name></doc>"))?;
    let memory = bytesbuf::mem::GlobalPool::new();
    let transform = sheet.transform(&source, &memory);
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
    let out = String::from_utf8(bytes)?;
    assert!(out.ends_with("<greeting>world</greeting>"));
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
