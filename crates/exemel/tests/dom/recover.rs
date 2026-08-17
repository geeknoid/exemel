#![expect(clippy::unwrap_used, reason = "test code")]
//! Tests for lenient error-recovery parsing through `ReaderOptions::recover`.

use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use exemel::dom::Document;
use exemel::dom::DocumentLoadOptions;
use exemel::dom::DocumentOptions;
use exemel::model::NodeKind;
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;

fn recover(input: &str) -> String {
    let doc = {
        let load_options: &DocumentLoadOptions = &DocumentLoadOptions::from(DocumentOptions::from(
            ReaderOptions::default().with_recover(true),
        ));
        Document::parse_with_options(
            StringEventReader::from_str_with_options(
                input,
                load_options.document_options().reader_options(),
            ),
            load_options,
            None,
        )
    }
    .unwrap();
    // Serialize every top-level element (recovery may yield more than one).
    doc.cursor_children(doc.root_handle().as_node())
        .filter(|&c| doc.kind(c) == NodeKind::Element)
        .map(|c| doc.resolve(c).unwrap().to_xml_string().unwrap())
        .collect::<String>()
}

#[test]
fn strict_mode_rejects_mismatched_tags() {
    Document::parse(StringEventReader::from_str("<a><b></a>")).unwrap_err();
    Document::parse(StringEventReader::from_str("<a>")).unwrap_err();
    Document::parse(StringEventReader::from_str("<a/><b/>")).unwrap_err();
}

#[test]
fn auto_closes_on_mismatched_end_tag_naming_an_ancestor() {
    // </a> closes the still-open <b> then <a>.
    assert_eq!(recover("<a><b></a>"), "<a><b></b></a>");
}

#[test]
fn auto_closes_unclosed_elements_at_eof() {
    assert_eq!(recover("<a><b><c>"), "<a><b><c></c></b></a>");
}

#[test]
fn drops_a_stray_end_tag_matching_nothing() {
    assert_eq!(recover("<a></x>text</a>"), "<a>text</a>");
}

#[test]
fn accepts_multiple_sibling_roots() {
    assert_eq!(recover("<a/><b/><c/>"), "<a></a><b></b><c></c>");
}

#[test]
fn recovers_deeply_unbalanced_nesting() {
    // </a> closes d, c, b, a.
    assert_eq!(recover("<a><b><c><d></a>"), "<a><b><c><d></d></c></b></a>");
}

#[test]
fn drops_character_data_outside_the_root() {
    assert_eq!(recover("junk<a>keep</a>tail"), "<a>keep</a>");
}

#[test]
fn empty_or_rootless_input_yields_no_elements() {
    assert_eq!(recover(""), "");
    assert_eq!(recover("   \n  "), "");
    assert_eq!(recover("just some text"), "");
}

#[test]
fn well_formed_input_is_unchanged_under_recover() {
    assert_eq!(
        recover(r#"<a x="1"><b>hi</b><!-- c --></a>"#),
        r#"<a x="1"><b>hi</b><!-- c --></a>"#
    );
}

#[test]
fn recovers_interleaved_close_then_continues() {
    // </a> auto-closes b and a; the following <c> is a new sibling root (accepted in recover).
    assert_eq!(recover("<a><b></a><c>ok</c>"), "<a><b></b></a><c>ok</c>");
}

// ---- Extended recovery: malformed tags, bad attributes, illegal characters ----

#[test]
fn recovers_unquoted_attribute_value() {
    // libxml2-spirit: an unquoted value is read up to whitespace or the tag close.
    assert_eq!(recover(r"<a b=1 c=2>x</a>"), r#"<a b="1" c="2">x</a>"#);
}

#[test]
fn recovers_valueless_attribute_as_empty() {
    assert_eq!(recover(r"<a b>x</a>"), r#"<a b="">x</a>"#);
    assert_eq!(recover(r"<a b=>x</a>"), r#"<a b="">x</a>"#);
}

#[test]
fn recovers_missing_whitespace_between_attributes() {
    assert_eq!(recover(r#"<a b="1"c="2"/>"#), r#"<a b="1" c="2"></a>"#);
}

#[test]
fn recovers_duplicate_attribute_keeps_first() {
    assert_eq!(recover(r#"<a b="1" b="2">x</a>"#), r#"<a b="1">x</a>"#);
}

#[test]
fn recovers_malformed_end_tag_junk() {
    // Junk between the end-tag name and '>' is skipped.
    assert_eq!(recover("<a>hi</a foo>"), "<a>hi</a>");
}

#[test]
fn recovers_bogus_markup_declaration() {
    // An unrecognized `<!...>` construct is dropped.
    assert_eq!(recover("<a><!bogus>hi</a>"), "<a>hi</a>");
}

#[test]
fn rejects_illegal_control_characters_even_in_recover_mode() {
    let options = ReaderOptions::default().with_recover(true);
    for xml in [
        "<r>\u{1b}[31m</r>",
        "<a>x\u{000C}y</a>",
        "<a>x\u{0}y</a>",
        "<a b='\u{7}'/>",
    ] {
        let load_options = DocumentLoadOptions::from(DocumentOptions::from(options));
        let error = Document::parse_with_options(
            StringEventReader::from_str_with_options(xml, &options),
            &load_options,
            None,
        )
        .unwrap_err();
        assert!(error.is_well_formedness(), "{xml:?}: {error}");
    }
}

#[test]
fn extended_recovery_leaves_strict_mode_rejecting() {
    for bad in [
        r"<a b=1>x</a>",
        r"<a b>x</a>",
        r#"<a b="1"c="2"/>"#,
        r#"<a b="1" b="2">x</a>"#,
        "<a>hi</a foo>",
        "<a><!bogus>hi</a>",
    ] {
        Document::parse(StringEventReader::from_str(bad)).unwrap_err();
    }
}
