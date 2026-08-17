//! Expand `XInclude` references and recover a tree from unbalanced XML.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,xinclude --example dom_xinclude_and_recover`.

use std::collections::HashMap;

use exemel::dom::ElementHandle;
use exemel::dom::{Document, DocumentLoadOptions, DocumentOptions, XIncludeOptions};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let parts: HashMap<&str, &str> = HashMap::from([(
        "chapter1.xml",
        "<chapter n=\"1\"><title>Intro</title></chapter>",
    )]);
    let main = r#"<book xmlns:xi="http://www.w3.org/2001/XInclude">
        <xi:include href="chapter1.xml"/>
        <xi:include href="appendix.xml"><xi:fallback><note>TBD</note></xi:fallback></xi:include>
    </book>"#;

    let mut doc = Document::parse(StringEventReader::from_str(main))?;
    let mut session = doc.xinclude_session(&XIncludeOptions::default());
    for request in session.by_ref() {
        let request = request?;
        match parts.get(request.location()) {
            Some(xml) => request.provide_xml(xml)?,
            None => request.unavailable()?,
        }
    }
    session.finish()?;
    println!(
        "{}",
        doc.resolve(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .ok_or("missing document element")?
        )?
        .to_xml_string()?
    );

    // If the original structure matters, use strict parsing.
    // Recovery closes unbalanced tags and can change the tree.
    let Err(error) = Document::parse(StringEventReader::from_str("<a><b><c></a>")) else {
        return Err("strict parsing accepted unbalanced tags".into());
    };
    eprintln!("strict parsing rejected the input: {error}");
    let options = DocumentLoadOptions::from(DocumentOptions::from(
        ReaderOptions::default().with_recover(true),
    ));
    let recovered = {
        let load_options: &DocumentLoadOptions = &options;
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                "<a><b><c></a>",
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }?;
    println!(
        "{}",
        recovered
            .resolve(
                recovered
                    .document_element_handle()
                    .map(ElementHandle::as_node)
                    .ok_or("missing recovered document element")?
            )?
            .to_xml_string()?
    );
    assert_eq!(
        recovered
            .document_element()
            .ok_or("missing root")?
            .as_node()
            .to_xml_string()?,
        "<a><b><c></c></b></a>"
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
