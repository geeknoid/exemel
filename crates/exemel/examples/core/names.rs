//! Borrowed names compare their text, independently of storage and lexical prefixes.
//!
//! Run with `cargo run -p exemel --example core_names`.

use exemel::model::ExpandedName;

fn run() {
    let first = String::from("book");
    let second = String::from("book");
    let a = ExpandedName::local(&first);
    let b = ExpandedName::local(&second);
    assert_eq!(a, b);
    assert_eq!(a.local, "book");

    let n1 = ExpandedName::new(Some("urn:catalog"), "title");
    let n2 = ExpandedName::new(Some("urn:catalog"), "title");
    assert_eq!(n1, n2);
    assert_ne!(n1, ExpandedName::local("title"));

    println!(
        "borrowed names equal: {}; local name is {:?}",
        a == b,
        n1.local
    );
}

fn main() {
    run();
}

#[test]
fn run_succeeds() {
    run();
}
