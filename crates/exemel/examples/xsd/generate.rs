//! Generate Rust structs from an XSD schema and print them.
//!
//! Run with `cargo run -p exemel --features xsd --example xsd_generate`.

use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="order">
        <xs:complexType><xs:sequence>
          <xs:element name="id" type="xs:int"/>
          <xs:element name="line" type="xs:string" maxOccurs="unbounded"/>
        </xs:sequence></xs:complexType>
      </xs:element>
    </xs:schema>"#;
    let document = ReadOnlyDocument::parse(StringEventReader::from_str(schema))?;
    let generated = xsd::generate(&document)?;
    for issue in &generated.issues {
        eprintln!("{:?} at {}: {}", issue.kind, issue.path, issue.reason);
    }
    assert!(
        generated.source.contains("pub struct Order"),
        "{}",
        generated.source
    );
    println!("{}", generated.source);
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
