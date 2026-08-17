//! Element structure, markup, and XML declaration well-formedness.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::items_after_statements,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, err_kind, events, exemel, start};
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;

#[test]
fn element_with_text_produces_start_text_and_end_events() {
    let evs = events("<a>hi</a>").unwrap();
    assert_eq!(
        evs,
        vec![
            Ev::StartDoc,
            start("a"),
            Ev::Text("hi".into()),
            Ev::End("a".into()),
            Ev::EndDoc,
        ]
    );
}

#[test]
fn empty_element_produces_start_then_end() {
    let evs = events("<a/>").unwrap();
    assert_eq!(
        evs,
        vec![
            Ev::StartDoc,
            Ev::Start {
                name: "a".into(),
                ns: None,
                attrs: Vec::new(),
                empty: true
            },
            Ev::End("a".into()),
            Ev::EndDoc,
        ]
    );
}

#[test]
fn nested_and_sibling_elements_produce_balanced_events() {
    let evs = events("<r><a/><b>x</b></r>").unwrap();
    use Ev::*;
    assert_eq!(
        evs,
        vec![
            StartDoc,
            start("r"),
            Start {
                name: "a".into(),
                ns: None,
                attrs: Vec::new(),
                empty: true
            },
            End("a".into()),
            start("b"),
            Text("x".into()),
            End("b".into()),
            End("r".into()),
            EndDoc,
        ]
    );
}

#[test]
fn declaration_is_parsed() {
    let mut r = StringEventReader::from_str(r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#);
    let event = r.next_event().unwrap().unwrap();
    if let XmlEvent::StartDocument {
        declaration: Some(d),
    } = event.kind()
    {
        assert_eq!(d.version.as_deref(), Some("1.0"));
        assert_eq!(d.encoding.as_deref(), Some("UTF-8"));
    } else {
        panic!("expected declaration");
    }
}

#[test]
fn cdata_is_verbatim() {
    let evs = events("<a><![CDATA[<not&parsed>]]></a>").unwrap();
    assert_eq!(evs[2], Ev::CData("<not&parsed>".into()));
}

#[test]
fn comments_and_pis_produce_their_events() {
    let evs = events("<a><!-- c --><?pi data?></a>").unwrap();
    assert_eq!(evs[2], Ev::Comment(" c ".into()));
    assert_eq!(evs[3], Ev::Pi("pi".into(), "data".into()));
}

#[test]
fn mismatched_end_tag_is_rejected() {
    assert_eq!(err_kind("<a></b>"), ErrorKind::MismatchedEndTag);
}

#[test]
fn unclosed_element_reports_unexpected_eof() {
    assert_eq!(err_kind("<a>"), ErrorKind::UnexpectedEof);
}

#[test]
fn second_root_element_is_rejected() {
    assert_eq!(err_kind("<a/><b/>"), ErrorKind::NotSingleRoot);
}

#[test]
fn text_before_root_is_error() {
    assert_eq!(err_kind("junk<a/>"), ErrorKind::WellFormedness);
}

#[test]
fn whitespace_around_root_is_ok() {
    let evs = events("  <a/>\n  ").unwrap();
    assert_eq!(evs.first(), Some(&Ev::StartDoc));
    assert_eq!(evs.last(), Some(&Ev::EndDoc));
}

#[test]
fn malformed_markup_reports_specific_error_kinds() {
    assert_eq!(err_kind("<a><![CDATA[x"), ErrorKind::UnexpectedEof);
    assert_eq!(err_kind("<!-- c -- d -->x"), ErrorKind::MalformedTag);
    assert_eq!(err_kind("<a><?xml v?></a>"), ErrorKind::MalformedTag);
    assert_eq!(err_kind("<a b/>"), ErrorKind::MalformedTag);
    assert_eq!(err_kind("<a b=c/>"), ErrorKind::MalformedTag);
    assert_eq!(err_kind("<a b='1'c='2'/>"), ErrorKind::MalformedTag);
    assert_eq!(err_kind("<a><![CDATA[x]]></a>x"), ErrorKind::WellFormedness);
    assert_eq!(err_kind("<2a/>"), ErrorKind::InvalidName);
    assert_eq!(err_kind("<a>&x"), ErrorKind::InvalidEntityReference);
    assert_eq!(err_kind("<a/>garbage"), ErrorKind::WellFormedness);
}

#[test]
fn pi_data_and_empty_cdata_are_preserved() {
    let evs = events("<a><?target  the data ?></a>").unwrap();
    assert_eq!(evs[2], Ev::Pi("target".into(), "the data ".into()));
    assert!(events("<a><![CDATA[]]></a>").is_ok());
}

#[test]
fn comments_and_pis_are_allowed_outside_root() {
    assert!(events("<!--before--><a/><?pi x?>").is_ok());
}

#[test]
fn unknown_content_markup_and_end_tag_junk_are_malformed() {
    // Unknown `<!` markup inside content.
    assert_eq!(err_kind("<a><!x/></a>"), ErrorKind::MalformedTag);
    // Parameter-entity reference inside the internal subset.
    assert!(events("<!DOCTYPE a [%pe;]><a/>").is_ok());
    // End tag with trailing junk before `>`.
    assert_eq!(err_kind("<a></a x>"), ErrorKind::MalformedTag);
    // Empty element with a namespace declaration (scope pop on synthetic end).
    let evs = events(r#"<a xmlns:p="urn:p"/>"#).unwrap();
    assert!(matches!(evs.last(), Some(Ev::EndDoc)));
}

#[test]
fn declaration_with_unquoted_value_is_invalid() {
    assert_eq!(
        err_kind("<?xml version=1.0?><a/>"),
        ErrorKind::InvalidXmlDeclaration
    );
}

#[test]
fn unrecognized_xml_space_is_accepted_and_malformed_declarations_are_rejected() {
    // A value other than default/preserve is a *recoverable* error per XML 1.0 §2.10 (not a
    // well-formedness violation), so a non-validating reader accepts it (matching libxml2/expat).
    let mut r = StringEventReader::from_str(r#"<r xml:space="bogus"/>"#);
    while let Some(ev) = r.next_event() {
        ev.expect("xml:space with an unrecognized value must parse");
    }
    // Missing whitespace before a pseudo-attribute, and an empty declaration body.
    assert_eq!(
        err_kind(r#"<?xml version="1.0"encoding="utf-8"?><r/>"#),
        ErrorKind::InvalidXmlDeclaration
    );
    assert_eq!(err_kind("<?xml?><r/>"), ErrorKind::InvalidXmlDeclaration);
    assert_eq!(
        err_kind(r#"<?xml version="1.0" standalone="maybe"?><r/>"#),
        ErrorKind::InvalidXmlDeclaration
    );
}

#[test]
fn end_tag_names_must_match_prefix_and_local_part() {
    // Exercises the no-alloc end-tag/open-tag name comparison for prefixed and unprefixed
    // names, including mismatches on local part and on prefix.
    assert!(events(r#"<p:a xmlns:p="urn:x"><p:b/></p:a>"#).is_ok());
    assert!(events("<a><b/></a>").is_ok());
    // Mismatched local part.
    assert!(events(r#"<p:a xmlns:p="urn:x"></p:z>"#).is_err());
    // Mismatched prefix.
    assert!(events(r#"<p:a xmlns:p="urn:x" xmlns:q="urn:x"></q:a>"#).is_err());
    // Unprefixed close of a prefixed element.
    assert!(events(r#"<p:a xmlns:p="urn:x"></a>"#).is_err());
}

#[test]
fn cdata_terminator_in_text_and_double_hyphen_in_comment_are_rejected() {
    // `]]>` may not appear in character data (only as a CDATA terminator), and `--` may not appear
    // inside a comment; a comment whose content merely ends in `-` before the delimiter is fine.
    assert!(exemel("<a><![CDATA[x]]>y]]></a>").is_err());
    assert!(exemel("<a><!-- a--b --></a>").is_err());
    assert_eq!(exemel("<a><!-- a- --></a>"), Ok(()));
}
