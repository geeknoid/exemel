//! Look up nodes with `xsl:key` and order them with `xsl:sort`.
//!
//! Run with `cargo run -p exemel --features xslt --example xslt_keys_and_sort`.

use exemel::dom::Document;
use exemel::dom::DocumentFilter;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::stream::adapters::StringEventReader;
use exemel::xslt::Stylesheet;
use exemel::xslt::TransformationItem;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let stylesheet = r#"<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:key name="byCat" match="book" use="@cat"/>
        <xsl:template match="/">
            <out><xsl:for-each select="/lib/book"><xsl:sort select="@year" data-type="number"/><xsl:value-of select="title"/>;</xsl:for-each>|<xsl:value-of select="key('byCat', 'fiction')/title"/></out>
        </xsl:template>
    </xsl:stylesheet>"#;

    let source = r#"<lib>
        <book cat="fiction" year="2005"><title>Beta</title></book>
        <book cat="tech" year="1999"><title>Alpha</title></book>
    </lib>"#;

    let stylesheet = Stylesheet::compile({
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(
            DocumentOptions::default().with_filter(DocumentFilter::XSLT),
        );
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                stylesheet,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }?)?
    .into_result()?;
    let source = Document::parse(StringEventReader::from_str(source))?;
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
    let out = String::from_utf8(bytes)?;
    // The output lists books by year, then names the first fiction book.
    assert_eq!(out, "<?xml version=\"1.0\"?><out>Alpha;Beta;|Beta</out>");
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
