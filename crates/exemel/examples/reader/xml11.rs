//! Read an XML 1.1 character reference that XML 1.0 rejects.
//!
//! Run with `cargo run -p exemel --no-default-features --example reader_xml11`.

use exemel::model::EventKind;
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn text_events(xml: &str) -> exemel::Result<String> {
    let mut reader = StringEventReader::from_str(xml);
    let mut text = String::new();
    while let Some(event) = reader.next_event() {
        if let EventKind::Text(value) = event?.kind() {
            text.push_str(value);
        }
    }
    Ok(text)
}

fn run() -> Result<(), Box<dyn Error>> {
    // XML 1.1 permits U+0001 as a reference, but not as a literal character.
    let text = text_events("<?xml version=\"1.1\"?><message>&#x1;</message>")?;
    assert_eq!(text, "\u{1}");
    // Debug formatting prevents the control character from reaching the terminal unchanged.
    println!("XML 1.1 text: {text:?}");
    match text_events("<?xml version=\"1.0\"?><message>&#x1;</message>") {
        Ok(_) => Err("XML 1.0 accepted a forbidden character reference".into()),
        Err(error) => {
            println!("XML 1.0 rejected the reference: {error}");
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
