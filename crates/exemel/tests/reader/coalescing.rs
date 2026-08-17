//! Optional coalescing of adjacent character data, CDATA, and entity text.
#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, err_kind_opts, read_all};
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};

#[test]
fn character_data_coalescing_is_optional() {
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let mut r = StringEventReader::from_str_with_options("<r>a<![CDATA[b]]>c</r>", &opts);
    let mut text = Vec::new();
    while let Some(ev) = r.next_event() {
        match ev.unwrap().kind() {
            XmlEvent::Text(t) => text.push(("text", t.to_string())),
            XmlEvent::CData(t) => text.push(("cdata", t.to_string())),
            _ => {}
        }
    }
    assert_eq!(text, vec![("text", "abc".into())]);
}

#[test]
fn cdata_outside_root_is_rejected_even_when_coalescing() {
    // A CDATA section is content and must not appear outside the root element, regardless
    // of the `coalesce_character_data` option.
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let mut r = StringEventReader::from_str_with_options("<![CDATA[x]]><r/>", &opts);
    let mut saw_err = false;
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            saw_err = true;
            break;
        }
    }
    assert!(saw_err, "CDATA before the root element must be rejected");
}

#[test]
fn coalesced_text_mixes_cdata_entities_and_text() {
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let evs = read_all("<a>x&amp;y<![CDATA[<z>]]>w</a>", opts).unwrap();
    assert!(
        evs.iter()
            .any(|e| matches!(e, Ev::Text(t) if t == "x&y<z>w")),
        "{evs:?}"
    );
    // Coalesced text ending at EOF-less close and pure-whitespace runs.
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    assert!(read_all("<a> <![CDATA[ ]]> </a>", opts).is_ok());
}

#[test]
fn coalesced_cdata_first_child_folds_into_text() {
    // With coalescing on, a CDATA section that is the first child is folded into text.
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let evs = read_all("<a><![CDATA[<z>]]>tail</a>", opts).unwrap();
    assert!(
        evs.iter()
            .any(|e| matches!(e, Ev::Text(t) if t == "<z>tail")),
        "{evs:?}"
    );
}

#[test]
fn general_entity_markup_is_reparsed() {
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let evs = read_all(r#"<!DOCTYPE r [<!ENTITY e "<b/>">]><r>a&e;c</r>"#, opts).unwrap();
    assert!(
        evs.windows(4).any(|w| {
            matches!(
                w,
                [Ev::Text(a), Ev::Start { name, .. }, Ev::End(end), Ev::Text(c)]
                    if a == "a" && name == "b" && end == "b" && c == "c"
            )
        }),
        "{evs:?}"
    );
}

#[test]
fn element_content_is_validated() {
    let opts = ReaderOptions::default()
        .with_coalesce_character_data(true)
        .with_dtd(DtdPolicy::Validate);
    assert_eq!(
        err_kind_opts("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r>x</r>", opts),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind_opts(
            r#"<!DOCTYPE r [<!ELEMENT r EMPTY><!ENTITY e "x">]><r>&e;</r>"#,
            opts
        ),
        ErrorKind::WellFormedness
    );
}

#[test]
fn entity_markup_is_reparsed_and_cdata_is_validated() {
    let opts = ReaderOptions::default().with_coalesce_character_data(true);
    let evs = read_all(
        "<!DOCTYPE r [<!ENTITY e \"<![CDATA[c]]>\">]><r>&e;</r>",
        opts,
    )
    .unwrap();
    assert!(evs.contains(&Ev::Text("c".into())));
    let evs = read_all("<!DOCTYPE r [<!ENTITY e \"txt\">]><r>&e;</r>", opts).unwrap();
    assert!(evs.contains(&Ev::Text("txt".into())));
    let evs = read_all("<!DOCTYPE r [<!ENTITY e \"<b/>\">]><r>&e;</r>", opts).unwrap();
    assert!(
        evs.iter()
            .any(|ev| matches!(ev, Ev::Start { name, .. } if name == "b"))
    );
    assert_eq!(
        err_kind_opts("<r>&;</r>", opts),
        ErrorKind::InvalidEntityReference
    );

    let evs = read_all(
        "<!DOCTYPE r [<!ENTITY e \"<b/>after\">]><r>before&e;</r>",
        opts,
    )
    .unwrap();
    assert!(evs.contains(&Ev::Text("before".into())));
    assert!(
        evs.iter()
            .any(|ev| matches!(ev, Ev::Start { name, .. } if name == "b"))
    );

    let validate = ReaderOptions::default()
        .with_dtd(DtdPolicy::Validate)
        .with_coalesce_character_data(true);
    assert_eq!(
        err_kind_opts(
            "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r><![CDATA[x]]></r>",
            validate
        ),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind_opts(
            "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY><!ENTITY e \"<![CDATA[x]]>\">]><r>&e;</r>",
            validate
        ),
        ErrorKind::WellFormedness
    );
}

#[test]
fn trailing_entity_text_coalesces_with_following_character_data_and_cdata() {
    // Trailing text/CDATA from an entity containing markup coalesces with following
    // text and CDATA, while non-coalescing keeps them separate.
    let xml = "<!DOCTYPE r [<!ENTITY e \"<b/>tail\">]><r>head&e;more<![CDATA[end]]></r>";
    let coalesced = read_all(
        xml,
        ReaderOptions::default().with_coalesce_character_data(true),
    )
    .unwrap();
    let texts: Vec<&str> = coalesced
        .iter()
        .filter_map(|ev| match ev {
            Ev::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["head", "tailmoreend"], "{coalesced:?}");

    let separate = read_all(xml, ReaderOptions::default()).unwrap();
    let separate_chunks: Vec<&str> = separate
        .iter()
        .filter_map(|ev| match ev {
            Ev::Text(t) | Ev::CData(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        separate_chunks,
        vec!["head", "tail", "more", "end"],
        "{separate:?}"
    );
}
