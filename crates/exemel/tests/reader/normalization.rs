//! Line-ending and attribute-value normalization.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::support::events::{Ev, events, read_all};
#[cfg(feature = "readwrite-dom")]
use exemel::dom::Document;
#[cfg(feature = "readwrite-dom")]
use exemel::dom::ElementHandle;
use exemel::stream::ReaderOptions;
#[cfg(feature = "readwrite-dom")]
use exemel::stream::adapters::StringEventReader;

#[test]
fn line_endings_are_normalized_in_text() {
    let evs = events("<a>x\r\ny\rz</a>").unwrap();
    assert_eq!(evs[2], Ev::Text("x\ny\nz".into()));
}

#[test]
fn attribute_whitespace_is_normalized() {
    let evs = events("<a x=\"a\tb\nc\"/>").unwrap();
    if let Ev::Start { attrs, .. } = &evs[1] {
        assert_eq!(attrs[0].2, "a b c");
    } else {
        panic!();
    }
}

#[test]
fn decoding_preserves_multibyte_spans_around_every_trigger() {
    // The decode path copies the spans between the characters it must act on in bulk, so the
    // spans must be reproduced byte-exactly and never split a multibyte character. Every trigger
    // is exercised with non-ASCII text on both sides of it, including one whose UTF-8 lead byte
    // (0xE2 for `…`) is the same lead byte the XML 1.1 line-ending scan looks for.
    let evs = events("<a x=\"\u{e9}\ta\u{2026}\nb\u{fc}\r\nc&amp;d\u{e9}\"/>").unwrap();
    let Ev::Start { attrs, .. } = &evs[1] else {
        panic!("expected a start element, got {:?}", evs[1]);
    };
    assert_eq!(attrs[0].2, "\u{e9} a\u{2026} b\u{fc} c&d\u{e9}");

    let evs = events("<a>\u{e9}x\r\ny\u{2026}\rz&lt;w\u{fc}</a>").unwrap();
    assert_eq!(evs[2], Ev::Text("\u{e9}x\ny\u{2026}\nz<w\u{fc}".into()));
}

#[test]
fn line_endings_are_normalized_in_comments_and_cdata() {
    let evs = events("<a><!--x\r\ny--><![CDATA[p\rq]]></a>").unwrap();
    assert!(matches!(&evs[2], Ev::Comment(c) if c == "x\ny"));
    assert!(matches!(&evs[3], Ev::CData(c) if c == "p\nq"));
}

#[test]
fn line_endings_in_pi_and_entity_are_normalized() {
    // PI data line endings are normalized (§2.11).
    let evs = events("<a><?pi x\r\ny?></a>").unwrap();
    assert!(
        evs.iter()
            .any(|e| matches!(e, Ev::Pi(t, d) if t == "pi" && d == "x\ny")),
        "{evs:?}"
    );
    // A literal CR in an entity's replacement text is normalized to LF.
    let evs = events("<!DOCTYPE a [<!ENTITY e \"p\rq\">]><a>&e;</a>").unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, Ev::Text(t) if t == "p\nq")),
        "{evs:?}"
    );
}

#[test]
fn xml11_line_endings_are_normalized() {
    let evs = events("<?xml version=\"1.1\"?><r>x\u{85}y\u{2028}z</r>").unwrap();
    assert_eq!(evs[2], Ev::Text("x\ny\nz".into()));

    let evs = events("<?xml version=\"1.1\"?><r>x\r\u{85}y</r>").unwrap();
    assert_eq!(evs[2], Ev::Text("x\ny".into()));
}

#[test]
fn xml10_preserves_nel_and_ls_literals() {
    let evs = events("<r>x\u{85}y\u{2028}z</r>").unwrap();
    assert_eq!(evs[2], Ev::Text("x\u{85}y\u{2028}z".into()));

    let evs = events("<r>x&amp;\u{85}y\u{2028}z</r>").unwrap();
    assert_eq!(evs[2], Ev::Text("x&\u{85}y\u{2028}z".into()));
}

/// With references kept as events, attribute values skip reference expansion and whitespace
/// normalization (§3.3.3) but not line-end normalization (§2.11), which applies to all input.
#[test]
fn raw_attribute_values_normalize_line_ends_only() {
    let raw = ReaderOptions::default().with_entity_references_as_events(true);
    let value = |xml: &str| {
        read_all(xml, raw)
            .unwrap()
            .into_iter()
            .find_map(|ev| match ev {
                Ev::Start { mut attrs, .. } => Some(attrs.remove(0).2),
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(
        value("<r a=\"p\tq\r\nr\rs\r\r\nt &amp; &#13; u\u{85}v\u{2028}w\"/>"),
        "p\tq\nr\ns\n\nt &amp; &#13; u\u{85}v\u{2028}w"
    );
    assert_eq!(
        value(
            "<?xml version=\"1.1\"?><r a=\"a\r\nb\rc\u{85}d\r\u{85}e\u{2028}f\tg &amp; &#x85;\"/>"
        ),
        "a\nb\nc\nd\ne\nf\tg &amp; &#x85;"
    );
}

#[test]
fn xml11_line_endings_are_whitespace_in_dtd_declarations() {
    let xml = "<?xml version=\"1.1\"?><!DOCTYPE r [<!ELEMENT\u{85}r\u{85}EMPTY>]><r/>";
    assert!(events(xml).is_ok());
}

#[test]
fn entity_replacement_whitespace_is_normalized_in_attributes() {
    let evs = events("<!DOCTYPE r [<!ENTITY e \"a\nb\tc\rd\">]><r a=\"&e;\"/>").unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, Ev::Start { attrs, .. } if attrs.iter().any(|(n, _, v)| n == "a" && v == "a b c d"))),
        "{evs:?}"
    );
}

#[test]
fn character_reference_whitespace_through_entity_normalizes_but_direct_is_preserved() {
    // A character reference in an entity's literal value becomes a literal character in the
    // replacement text (§4.5), so attribute-value normalization (§3.3.3) folds it to a space
    // when the entity is used in an attribute (W3C rmt-034/035).
    let evs = events("<!DOCTYPE r [<!ENTITY e \"a&#xA;b&#9;c\">]><r a=\"&e;\"/>").unwrap();
    assert!(
        evs.iter().any(|e| matches!(
            e,
            Ev::Start { attrs, .. }
                if attrs.iter().any(|(n, _, v)| n == "a" && v == "a b c")
        )),
        "{evs:?}"
    );
    // A character reference *directly* in the attribute literal is exempt from that folding and
    // keeps its character (W3C rmt-e2e-20).
    let direct = events("<r a=\"a&#xA;b&#9;c\"/>").unwrap();
    assert!(
        direct.iter().any(|e| matches!(
            e,
            Ev::Start { attrs, .. }
                if attrs.iter().any(|(n, _, v)| n == "a" && v == "a\nb\tc")
        )),
        "{direct:?}"
    );
}

#[test]
fn tokenized_default_attributes_are_collapsed() {
    let evs = events(r#"<!DOCTYPE r [<!ATTLIST r a NMTOKENS " a   b ">]><r/>"#).unwrap();
    assert!(
        evs.iter().any(|e| matches!(e, Ev::Start { attrs, .. } if attrs.iter().any(|(n, _, v)| n == "a" && v == "a b"))),
        "{evs:?}"
    );
}

#[test]
#[cfg(feature = "readwrite-dom")]
fn xml11_documents_normalize_nel() {
    let Ok(doc) = Document::parse(StringEventReader::from_str(
        "<?xml version=\"1.1\"?><a>X\u{85}Y</a>",
    )) else {
        panic!("a 1.1 document containing a literal NEL should parse");
    };
    let Some(root) = doc.document_element_handle().map(ElementHandle::as_node) else {
        panic!("the parsed document should have a root element");
    };
    assert_eq!(doc.resolve(root).unwrap().string_value(), "X\nY");
}

#[test]
fn xml11_allows_nel_and_lsep_whitespace_in_prolog_and_epilog() {
    // XML 1.1 §2.11 normalizes literal NEL (U+0085), CR+NEL, and LSEP (U+2028) to LF
    // before grammar matching, so they are valid Misc whitespace in prolog and epilog.
    let xml11 = "<?xml version=\"1.1\"?>\u{85}\r\u{85}\u{2028}<r/>\u{85}\r\u{85}\u{2028}";
    let evs = events(xml11).unwrap();
    assert!(
        evs.iter()
            .any(|e| matches!(e, Ev::Start { name, .. } if name == "r"))
    );

    // XML 1.0 must still reject literal NEL and LSEP in prolog and epilog.
    for bad10 in [
        "<?xml version=\"1.0\"?>\u{85}<r/>",
        "<?xml version=\"1.0\"?>\u{2028}<r/>",
        "<?xml version=\"1.0\"?><r/>\u{85}",
        "<?xml version=\"1.0\"?><r/>\u{2028}",
    ] {
        assert!(events(bad10).is_err(), "XML 1.0 must reject {bad10:?}");
    }
}
