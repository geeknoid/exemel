//! Read an element's local name and namespace URI independently of its prefix.
//!
//! Run with `cargo run -p exemel --example reader_namespaces`.

use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let mut reader =
        StringEventReader::from_str(r#"<r xmlns:p="urn:example"><p:item>hi</p:item></r>"#);

    let mut item_namespace = None;
    while let Some(ev) = reader.next_event() {
        let ev = ev?;
        if let EventKind::StartElement { name, .. } = ev.kind()
            && name.local == "item"
            && name.namespace == Some("urn:example")
        {
            item_namespace = name.namespace.map(str::to_owned);
        }
    }

    // The `p:item` element resolves to the `urn:example` namespace.
    assert_eq!(item_namespace.as_deref(), Some("urn:example"));
    println!("p:item is in namespace {item_namespace:?}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
