//! Resolve element namespaces with the streaming reader.
//!
//! Run with `cargo run -p exemel --example reader_raw_namespaces`.

use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let xml = r#"<soap:Envelope xmlns:soap="http://schemas.xmlsoap.org/soap/envelope/"
                                xmlns="urn:example:body">
        <soap:Header/>
        <soap:Body>
            <getPrice xml:lang="en"><item>A-100</item></getPrice>
        </soap:Body>
    </soap:Envelope>"#;

    let mut reader = StringEventReader::from_str(xml);
    let mut namespaces = Vec::new();
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement {
            name, attributes, ..
        } = event?.kind()
        {
            println!(
                "{:<12} -> {}",
                name.local,
                name.namespace.unwrap_or("(none)")
            );
            namespaces.push((name.local.to_owned(), name.namespace.map(str::to_owned)));
            if name.local == "getPrice" {
                assert_eq!(
                    attributes.get(Some("http://www.w3.org/XML/1998/namespace"), "lang"),
                    Some("en")
                );
            }
        }
    }

    // The default namespace applies to unprefixed elements, not unprefixed attributes.
    assert_eq!(
        namespaces,
        [
            ("Envelope", "http://schemas.xmlsoap.org/soap/envelope/"),
            ("Header", "http://schemas.xmlsoap.org/soap/envelope/"),
            ("Body", "http://schemas.xmlsoap.org/soap/envelope/"),
            ("getPrice", "urn:example:body"),
            ("item", "urn:example:body"),
        ]
        .map(|(name, uri)| (name.to_owned(), Some(uri.to_owned())))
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
