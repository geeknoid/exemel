//! Infer a draft XSD schema from XML and test compatible documents against it.
//!
//! Run with `cargo run -p exemel --features xsd --example xsd_infer`.

use exemel::compile::CompilationStep;
use exemel::dom::ReadOnlyDocument as Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{Schema, infer};
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let source = Document::parse(StringEventReader::from_str(
        r#"<catalog><book price="10">Rust</book><book price="20">XML</book></catalog>"#,
    ))?;
    // Inference observes one document. Review the draft before using it as a contract.
    // This inference API requires a root element without a namespace.
    let draft = infer(&source)?;
    println!("{draft}");
    let CompilationStep::Complete(schema) =
        Schema::compile(Document::parse(StringEventReader::from_str(&draft))?)?
    else {
        return Err("the inferred schema requested an external document".into());
    };
    let compatible = Document::parse(StringEventReader::from_str(
        r#"<catalog><book price="30">XPath</book><book price="40">XSLT</book></catalog>"#,
    ))?;
    for document in [&source, &compatible] {
        schema
            .validate(document)?
            .into_result()
            .map_err(|errors| format!("the instance failed validation: {errors:?}"))?;
    }
    println!("both documents match the draft schema");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
