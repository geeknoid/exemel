//! Borrow XML field text when possible and own decoded text when necessary.
//!
//! Run with `cargo run -p exemel --example serialization_borrowed`.

use std::borrow::Cow;

use exemel::serialization::FromXmlEventsBorrowed;
use std::error::Error;

#[derive(Debug, FromXmlEventsBorrowed)]
struct Message<'a> {
    #[xml(attribute, borrow)]
    id: &'a str,
    // Cow stores either a borrowed string or an owned string.
    #[xml(text, borrow)]
    text: Cow<'a, str>,
}

fn run() -> Result<(), Box<dyn Error>> {
    // Keep the input alive for as long as the borrowed fields need it.
    let input = String::from(r#"<message id="plain">hello</message>"#);
    let plain = Message::from_xml_str_borrowed(&input)?;
    assert_eq!(plain.id, "plain");
    assert_eq!(plain.text, "hello");
    assert!(matches!(plain.text, Cow::Borrowed(_)));
    println!("{plain:?}");

    // Decoding &amp; needs new storage. Use Cow instead of &str for such text.
    let escaped = Message::from_xml_str_borrowed(r#"<message id="escaped">A &amp; B</message>"#)?;
    assert_eq!(escaped.text, "A & B");
    assert!(matches!(escaped.text, Cow::Owned(_)));
    println!("{escaped:?}");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
