//! Test valid and invalid XML against an XSD schema.
//!
//! Run with `cargo run -p exemel --features xsd --example xsd_validate`.

use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::CompilationError;
use exemel::xsd::Schema;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="order">
        <xs:complexType>
          <xs:sequence>
            <xs:element name="id" type="xs:positiveInteger"/>
            <xs:element name="line" type="xs:string" maxOccurs="unbounded"/>
          </xs:sequence>
          <xs:attribute name="currency" use="required">
            <xs:simpleType>
              <xs:restriction base="xs:string">
                <xs:enumeration value="USD"/>
                <xs:enumeration value="EUR"/>
              </xs:restriction>
            </xs:simpleType>
          </xs:attribute>
        </xs:complexType>
      </xs:element>
    </xs:schema>"#;

    let valid = r#"<order currency="USD"><id>7</id><line>a</line><line>b</line></order>"#;
    let invalid = r#"<order currency="GBP"><id>0</id></order>"#;

    let step = ReadOnlyDocument::parse(StringEventReader::from_str(schema))
        .map_err(CompilationError::from)
        .and_then(Schema::compile)?;
    let CompilationStep::Complete(schema) = step else {
        return Err("the example schema requested an external document".into());
    };
    let valid = ReadOnlyDocument::parse(StringEventReader::from_str(valid))?;
    let invalid = ReadOnlyDocument::parse(StringEventReader::from_str(invalid))?;
    schema
        .validate(&valid)?
        .into_result()
        .map_err(|errors| format!("the valid instance failed: {errors:?}"))?;
    println!("valid instance -> valid");
    match schema.validate(&invalid)?.into_result() {
        Ok(()) => Err("the invalid instance passed validation".into()),
        Err(errors) => {
            println!("invalid instance -> {} problem(s):", errors.len());
            for error in &errors {
                println!("  - {error}");
            }
            Ok(())
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
