//! Evaluate `XPath` functions that return text, numbers, and selected nodes.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,xpath --example xpath_functions`.

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::XPath;
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        "<r><a>5</a><a>7</a><a>3</a></r>",
    ))?;

    let number = |expr: &str| -> Result<f64, Box<dyn Error>> {
        Ok(XPath::compile(expr)?
            .evaluate(doc.root().as_node())?
            .to_number(&doc))
    };
    let string = |expr: &str| {
        XPath::compile(expr).and_then(|query| query.evaluate_string(doc.root().as_node()))
    };

    // String functions.
    assert_eq!(string("concat('a', 'b', 'c')")?, "abc");
    assert_eq!(string("substring('hello', 2, 3)")?, "ell");
    assert_eq!(number("string-length('hello')")?, 5.0);

    // Number / node-set functions.
    assert_eq!(number("sum(/r/a)")?, 15.0);
    assert_eq!(number("count(//a)")?, 3.0);
    assert_eq!(string("/r/a[2]")?, "7");

    println!(
        "sum={}, count={}",
        number("sum(/r/a)")?,
        number("count(//a)")?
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
