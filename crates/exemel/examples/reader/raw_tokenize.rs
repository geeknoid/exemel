//! Read selected fields from XML without constructing a DOM.
//!
//! Run with `cargo run -p exemel --example reader_raw_tokenize`.

use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn count_in_stock(xml: &str) -> Result<u32, Box<dyn Error>> {
    let mut in_stock = 0_u32;
    let mut reader = StringEventReader::from_str(xml);
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement {
            name, attributes, ..
        } = event?.kind()
            && name.local == "item"
            && name.namespace.is_none()
        {
            let id = attributes.get(None, "id").ok_or("item has no id")?;
            let qty: u32 = attributes
                .get(None, "qty")
                .ok_or("item has no quantity")?
                .parse()?;
            println!("item {id}: qty {qty}");
            if qty > 0 {
                in_stock += 1;
            }
        }
    }
    Ok(in_stock)
}

fn run() -> Result<(), Box<dyn Error>> {
    let xml = r#"<catalog>
        <item id="1" qty="5" note="ignore me"><name>Widget</name></item>
        <item id="2" qty="0" note="ignore me"><name>Gadget</name></item>
    </catalog>"#;
    let count = count_in_stock(xml)?;
    assert_eq!(count, 1);
    println!("in stock: {count}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn malformed_quantity_is_an_error() {
    let error = count_in_stock("<catalog><item id='1' qty='bad'/></catalog>")
        .expect_err("malformed quantities must fail");
    assert!(error.downcast_ref::<std::num::ParseIntError>().is_some());
}
