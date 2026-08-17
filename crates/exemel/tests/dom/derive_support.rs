//! Helpers that generated XML derives call.
#![expect(clippy::unwrap_used, reason = "test code")]

use std::borrow::Cow;

use exemel::ErrorCategory;
use exemel::dom::NodeRef;
use exemel::dom::derive_support::{direct_text_cow, error_for_node, esc_attr, parse_document};
use exemel::model::NodeKind;

#[test]
fn parse_document_keeps_a_public_doctype_and_rejects_malformed_input() {
    let doc = parse_document(r#"<!DOCTYPE r PUBLIC "pub" "sys"><r/>"#).unwrap();
    assert_eq!(
        doc.to_xml_string().unwrap(),
        "\n<!DOCTYPE r PUBLIC \"pub\" \"sys\"><r></r>"
    );
    assert_eq!(
        parse_document("<r>").unwrap_err().category(),
        ErrorCategory::InvalidInput
    );
}

#[test]
fn direct_text_stays_borrowed_past_an_empty_run_and_unnamed_nodes_add_no_name() {
    let doc = parse_document("<r>a<!--c--><![CDATA[]]></r>").unwrap();
    let root = doc.document_element().unwrap();
    let kinds: Vec<_> = root.as_node().children().map(NodeRef::kind).collect();
    assert_eq!(kinds, [NodeKind::Text, NodeKind::Comment, NodeKind::CData]);
    assert!(matches!(direct_text_cow(root), Cow::Borrowed("a")));
    let text = root.as_node().first_child().unwrap();
    assert_eq!(error_for_node("unexpected", text), "unexpected");
}

#[test]
fn esc_attr_escapes_long_strings_with_an_early_special_character() {
    let input = format!("ab\"cd{}", "x".repeat(64));
    let expected = format!("ab&quot;cd{}", "x".repeat(64));
    let mut out = String::new();
    esc_attr(&input, &mut out);
    assert_eq!(out, expected);
}
