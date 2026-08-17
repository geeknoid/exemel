//! Resolve external identifiers through an OASIS XML catalog.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,catalog --example dom_catalog`.

use exemel::Catalog;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let catalog = Catalog::parse(
        r#"<catalog xmlns="urn:oasis:names:tc:entity:xmlns:xml:catalog">
             <public publicId="-//W3C//DTD XHTML 1.0 Strict//EN" uri="dtd/xhtml1-strict.dtd"/>
             <rewriteSystem systemIdStartString="http://example.com/schemas/" rewritePrefix="/local/schemas/"/>
             <uri name="urn:example:doc" uri="local-doc.xml"/>
           </catalog>"#,
        |_| Ok(None),
    )?;

    let public = catalog.resolve_public("-//W3C//DTD XHTML 1.0 Strict//EN");
    let system = catalog.resolve_system("http://example.com/schemas/order.xsd");
    let uri = catalog.resolve_uri("urn:example:doc");
    assert_eq!(public.as_deref(), Some("dtd/xhtml1-strict.dtd"));
    assert_eq!(system.as_deref(), Some("/local/schemas/order.xsd"));
    assert_eq!(uri.as_deref(), Some("local-doc.xml"));
    println!("public -> {public:?}");
    println!("system -> {system:?}");
    println!("uri    -> {uri:?}");

    // The catalog selects a URI. The caller decides how to load its contents.
    let load = |uri: &str| -> Option<String> { Some(format!("<!-- contents of {uri} -->")) };
    if let Some(location) = public {
        println!("loaded -> {:?}", load(&location));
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
