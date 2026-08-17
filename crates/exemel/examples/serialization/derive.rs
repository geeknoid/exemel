//! Write a Rust struct as XML and read it back with derive macros.
//!
//! Run with `cargo run -p exemel --features readwrite-dom --example serialization_derive`.

use exemel::{
    model,
    serialization::{FromXmlElement, ToXmlElement},
};
use std::error::Error;

#[derive(ToXmlElement, FromXmlElement, Debug, PartialEq)]
struct Book {
    title: String,
    year: u32,
    tag: Vec<String>,
}

fn run() -> Result<(), Box<dyn Error>> {
    let book = Book {
        title: "Rust".into(),
        year: 2015,
        tag: vec!["lang".into(), "systems".into()],
    };
    let xml = book.to_xml_element_string(model::XmlName::new("book"))?;
    println!("{xml}");
    let back = Book::from_xml(&xml)?;
    assert_eq!(back, book);
    println!("{back:?}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
