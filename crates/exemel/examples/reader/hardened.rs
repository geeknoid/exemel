//! Reject document type declarations and external resources with the hardened reader.
//!
//! Run with `cargo run -p exemel --example reader_hardened`.

use exemel::Error;
use exemel::{stream::ReaderOptions, stream::adapters::StringEventReader};
use std::error;

fn parse_all(mut reader: StringEventReader<'_>) -> Result<usize, Error> {
    let mut events = 0;
    while let Some(ev) = reader.next_event() {
        ev?;
        events += 1;
    }
    Ok(events)
}

fn run() -> Result<(), Box<dyn error::Error>> {
    let hostile = "<!DOCTYPE doc [<!ENTITY x \"expanded\">]><doc>&x;</doc>";

    // The hardened reader rejects every DOCTYPE.
    let Err(err) = parse_all(StringEventReader::from_str_with_options(
        hostile,
        &ReaderOptions::hardened(),
    )) else {
        return Err("the hardened reader accepted a DOCTYPE".into());
    };
    assert!(err.is_dtd_prohibited());

    // The same reader configuration accepts XML without a DOCTYPE.
    let count = parse_all(StringEventReader::from_str_with_options(
        "<doc>safe</doc>",
        &ReaderOptions::hardened(),
    ))?;
    assert_eq!(count, 5);

    println!("hardened reader rejected the DTD with {err:?}, parsed the safe document");
    Ok(())
}

fn main() -> Result<(), Box<dyn error::Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn error::Error>> {
    run()
}
