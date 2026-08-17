//! Bind a variable and a namespace when querying XML.
//!
//! Run with `cargo run -p exemel --features readwrite-dom,xpath --example xpath_variables`.

use exemel::dom::Document;
use exemel::stream::adapters::StringEventReader;
use exemel::xpath::{Context, Value, XPath};
use std::error::Error;

fn run() -> Result<(), Box<dyn Error>> {
    let doc = Document::parse(StringEventReader::from_str(
        "<r xmlns='urn:example'><a>1</a><a>2</a><a>3</a></r>",
    ))?;

    // Bind $threshold and select the elements whose value exceeds it.
    let ctx = Context::new()
        .with_namespace("e", "urn:example")
        .with_variable("threshold", Value::Num(1.5));
    let selected = XPath::compile("/e:r/e:a[. > $threshold]")?;
    let count = match selected.evaluate_with(doc.root().as_node(), &ctx)? {
        Value::Nodes(nodes) => nodes.len(),
        _ => return Err("the query did not return a node set".into()),
    };
    assert_eq!(count, 2); // <a>2</a> and <a>3</a>

    println!("{count} elements exceed the threshold");
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    run()
}

#[test]
fn run_succeeds() -> Result<(), Box<dyn Error>> {
    run()
}
