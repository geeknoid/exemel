#![expect(clippy::unwrap_used, reason = "test code")]
//! Conversions of the public `Value` type.

use crate::support::{doc, root};
use exemel::dom::NavigatorExt;
use exemel::xpath::{Value, XPath};

#[test]
fn public_value_conversions_cover_all_variants() {
    let d = doc("<r><a>123</a></r>");
    let a = XPath::compile("/r/a")
        .unwrap()
        .select_nodes(NavigatorExt::node(&d, root(&d)).expect("retained source node"))
        .unwrap()
        .remove(0);
    assert!(Value::Nodes(vec![a]).to_boolean());
    assert!(!Value::Nodes(Vec::new()).to_boolean());
    assert!(Value::Num(1.0).to_boolean());
    assert!(!Value::Num(0.0).to_boolean());
    assert!(!Value::Num(f64::NAN).to_boolean());
    assert!(Value::Str("x".into()).to_boolean());
    assert!(!Value::Str(String::new()).to_boolean());
    assert_eq!(Value::Bool(true).to_number(&d), 1.0);
    assert_eq!(Value::Bool(false).to_number(&d), 0.0);
    assert_eq!(Value::Str(" 4.5 ".into()).to_number(&d), 4.5);
    assert_eq!(Value::Nodes(vec![a]).to_number(&d), 123.0);
    assert_eq!(Value::Bool(true).into_string(&d), "true");
    assert_eq!(Value::Bool(false).into_string(&d), "false");
    assert_eq!(Value::Nodes(Vec::new()).into_string(&d), "");
    assert_eq!(Value::Bool(true).to_string_value(&d), "true");
    assert_eq!(Value::Bool(false).to_string_value(&d), "false");
    assert_eq!(Value::Num(3.25).to_string_value(&d), "3.25");
    assert_eq!(Value::Nodes(vec![a]).to_string_value(&d), "123");
    assert_eq!(Value::Nodes(Vec::new()).to_string_value(&d), "");
}

#[test]
fn public_value_conversions_cover_sequences_and_rtfs() {
    let d = doc("<r/>");
    assert!(Value::Seq(vec![Value::Bool(true)]).to_boolean());
    assert!(!Value::Seq(Vec::new()).to_boolean());
    assert!(Value::Rtf(String::new(), None).to_boolean());
    assert_eq!(Value::Seq(vec![Value::Str("7".into())]).to_number(&d), 7.0);
    assert!(Value::Seq(Vec::new()).to_number(&d).is_nan());
    assert_eq!(
        Value::Seq(vec![
            Value::Str("first".into()),
            Value::Str("second".into())
        ])
        .into_string(&d),
        "first"
    );
    assert_eq!(Value::Seq(Vec::new()).into_string(&d), "");
    assert_eq!(Value::Seq(vec![Value::Num(9.0)]).to_string_value(&d), "9");
    assert_eq!(Value::Seq(Vec::new()).to_string_value(&d), "");
    assert!(Value::Rtf("fragment".into(), None).to_number(&d).is_nan());
    assert_eq!(
        Value::Rtf("fragment".into(), None).into_string(&d),
        "fragment"
    );
}
