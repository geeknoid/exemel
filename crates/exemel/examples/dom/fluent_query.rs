//! Select in-stock items, sort their prices, and sum quantities.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example dom_fluent_query`.

use exemel::{dom::Document, stream::adapters::StringEventReader};
use std::error::Error;

#[derive(Debug)]
struct StockSummary {
    in_stock: Vec<(String, f64)>,
    total_qty: u32,
}

fn summarize(xml: &str) -> Result<StockSummary, Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(xml))?;
    let root = doc.document_element().ok_or("missing catalog element")?;
    let mut summary = StockSummary {
        in_stock: Vec::new(),
        total_qty: 0,
    };
    for item in root.as_node().child_elements_named("item") {
        let qty = item
            .attribute_as::<u32>("qty")
            .ok_or("item has no quantity")??;
        let name = item
            .as_node()
            .child_elements_named("name")
            .next()
            .ok_or("item has no name")?;
        let price = item
            .as_node()
            .child_elements_named("price")
            .next()
            .ok_or("item has no price")?;
        let price = price.as_node().value_as::<f64>()?;
        if !price.is_finite() || price < 0.0 {
            return Err("price must be finite and nonnegative".into());
        }
        summary.total_qty = summary
            .total_qty
            .checked_add(qty)
            .ok_or("total quantity exceeds u32")?;
        if qty > 0 {
            summary
                .in_stock
                .push((name.as_node().string_value().into_owned(), price));
        }
    }
    summary.in_stock.sort_by(|a, b| a.1.total_cmp(&b.1));
    Ok(summary)
}

fn run() -> Result<(), Box<dyn Error>> {
    let summary = summarize(
        "<catalog>\
           <item id='1' qty='5'><name>Widget</name><price>9.99</price></item>\
           <item id='2' qty='0'><name>Gadget</name><price>19.50</price></item>\
           <item id='3' qty='8'><name>Gizmo</name><price>4.25</price></item>\
         </catalog>",
    )?;
    println!("In-stock items, cheapest first:");
    for (name, price) in &summary.in_stock {
        println!("  {name:<8} {price:>6.2}");
    }
    println!("Total quantity in catalog: {}", summary.total_qty);
    assert_eq!(
        summary.in_stock,
        vec![("Gizmo".to_string(), 4.25), ("Widget".to_string(), 9.99)]
    );
    assert_eq!(summary.total_qty, 13);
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
fn invalid_numbers_are_not_silently_defaulted() {
    for xml in [
        "<catalog><item qty='bad'><name>A</name><price>1</price></item></catalog>",
        "<catalog><item qty='1'><name>A</name><price>bad</price></item></catalog>",
        "<catalog><item qty='1'><name>A</name><price>NaN</price></item></catalog>",
        "<catalog><item><name>A</name><price>1</price></item></catalog>",
    ] {
        summarize(xml).expect_err("invalid item data must fail");
    }
}
