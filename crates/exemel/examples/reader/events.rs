//! Read XML and print its element and text events.
//!
//! Run with `cargo run -p exemel --example reader_events`.

use exemel::model::{EventKind, QName};
use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let xml = r#"<greeting lang="en">hello <b>world</b></greeting>"#;
    let mut reader = StringEventReader::from_str(xml);
    let mut lines = Vec::new();
    while let Some(event) = reader.next_event() {
        let line = match event?.kind() {
            EventKind::StartElement { name, .. } => format!(
                "start {}",
                QName {
                    prefix: name.prefix,
                    local: name.local
                }
            ),
            EventKind::EndElement { name, .. } => format!(
                "end   {}",
                QName {
                    prefix: name.prefix,
                    local: name.local
                }
            ),
            EventKind::Text(text) => format!("text  {text:?}"),
            _ => continue,
        };
        println!("{line}");
        lines.push(line);
    }
    assert_eq!(
        lines,
        [
            "start greeting",
            "text  \"hello \"",
            "start b",
            "text  \"world\"",
            "end   b",
            "end   greeting",
        ]
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
