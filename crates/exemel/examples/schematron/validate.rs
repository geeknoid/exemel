//! Apply Schematron rules and print failed assertions and reports.
//!
//! Run with `cargo run -p exemel --features schematron --example schematron_validate`.

use exemel::compile::CompilationStep;
#[cfg(feature = "std")]
use exemel::schematron::SchematronForStreaming;
use exemel::schematron::{Schematron, ValidationItem, ValidationReport};
use exemel::{dom::ReadOnlyDocument as Document, stream::adapters::StringEventReader};
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron">
      <pattern>
        <rule context="order">
          <assert test="@id">An order must have an id attribute.</assert>
          <assert test="count(line) &gt;= 1">An order must have at least one line, but has <value-of select="count(line)"/>.</assert>
        </rule>
        <rule context="line">
          <report test="@qty = 0" role="warning">Line <name/> has zero quantity.</report>
        </rule>
      </pattern>
    </schema>"#;

    let CompilationStep::Complete(schematron) =
        Schematron::compile(Document::parse(StringEventReader::from_str(schema))?)?
    else {
        return Err("the schema requested an external document".into());
    };

    for (xml, expected_valid) in [
        (r#"<order id="1"><line qty="2"/></order>"#, true),
        (r#"<order><line qty="0"/></order>"#, false),
    ] {
        let doc = Document::parse(StringEventReader::from_str(xml))?;
        let mut messages = Vec::new();
        for item in schematron.validate(&doc) {
            match item? {
                ValidationItem::Message(message) => messages.push(message),
                ValidationItem::Document(request) => request.unavailable()?,
            }
        }
        let report: ValidationReport = messages.into_iter().collect();
        assert_eq!(report.is_valid(), expected_valid);
        println!("{xml}");
        println!("  valid: {}", report.is_valid());
        for message in report.messages() {
            println!("  - [{:?}] {}", message.kind(), message.text());
        }
    }
    #[cfg(feature = "std")]
    validate_chunks()?;
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}

#[cfg(feature = "std")]
fn validate_chunks() -> Result<(), Box<dyn Error>> {
    // Drain each push and finish operation so truncated input cannot pass unnoticed.
    let schema = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern><rule context="order"><assert test="@id">missing id</assert></rule></pattern></schema>"#;
    let CompilationStep::Complete(checked) =
        SchematronForStreaming::compile(Document::parse(StringEventReader::from_str(schema))?)?
    else {
        return Err("the streaming schema requested an external document".into());
    };
    let mut validation = checked.byte_validator();
    let mut messages = Vec::new();
    for chunk in b"<order/>".chunks(2) {
        messages.extend(
            validation
                .push(chunk)?
                .collect::<exemel::Result<Vec<_>>>()?,
        );
    }
    messages.extend(validation.finish()?.collect::<exemel::Result<Vec<_>>>()?);
    let report: ValidationReport = messages.into_iter().collect();
    assert!(!report.is_valid());
    println!("byte-stream valid: {}", report.is_valid());
    Ok(())
}
