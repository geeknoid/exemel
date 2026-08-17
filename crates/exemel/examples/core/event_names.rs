//! Copy names from borrowed XML events into a collection of distinct names.
//!
//! Run with `cargo run -p exemel --example core_event_names`.

use exemel::model::EventKind;
use std::collections::BTreeSet;

use exemel::stream::adapters::StringEventReader;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let mut reader = StringEventReader::from_str("<book><author/><title/><book/></book>");
    let mut distinct = BTreeSet::new();
    while let Some(event) = reader.next_event() {
        if let EventKind::StartElement { name, .. } = event?.kind() {
            println!("{:>8}", name.local);
            distinct.insert(name.local.to_owned());
        }
    }
    println!("distinct names: {}", distinct.len());
    assert_eq!(distinct.len(), 3);
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
