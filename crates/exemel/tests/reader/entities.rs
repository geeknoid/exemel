//! Character references and general entity declaration, expansion, and reporting.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use crate::support::events::{
    Ev, err_kind, err_kind_opts, err_kind_resolver, events, exemel, read_all,
};
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};

#[test]
fn predefined_and_character_references_are_expanded() {
    let evs = events("<a>&lt;&amp;&#65;&#x42;</a>").unwrap();
    assert_eq!(evs[2], Ev::Text("<&AB".into()));
}

#[test]
fn internal_entity_declared_in_doctype_is_expanded() {
    let xml = r#"<!DOCTYPE a [<!ENTITY ver "1.0">]><a>&ver;</a>"#;
    let evs = events(xml).unwrap();
    assert!(evs.iter().any(|e| *e == Ev::Text("1.0".into())));
}

#[test]
fn entity_with_amp_reference_in_attribute_is_literal_data() {
    // A general-entity reference (`&amp;`) inside an entity's replacement text is *bypassed* by
    // §4.5, so it legally re-expands to a literal `&` data character when the entity is used in an
    // attribute value (XSD IRI TypeLibrary regexes embed `&amp;` from RFC 3986 sub-delims).
    let xml = r#"<!DOCTYPE a [<!ENTITY sub "[!$&amp;'()]">]><a x="&sub;"/>"#;
    let evs = events(xml).unwrap();
    let start = evs.iter().find(|e| matches!(e, Ev::Start { .. })).unwrap();
    if let Ev::Start { attrs, .. } = start {
        assert_eq!(attrs[0], ("x".into(), None, "[!$&'()]".into()));
    } else {
        panic!("expected start");
    }
    // But a *character* reference (`&#38;`) is baked to a literal `&` by §4.5, which is then an
    // illegal markup delimiter when re-parsed in the attribute value — not well-formed
    // (xmlconf not-wf-sa-115).
    let bad = r#"<!DOCTYPE a [<!ENTITY e "&#38;">]><a x="&e;"/>"#;
    assert!(events(bad).is_err());
    // A `&lt;` reference in the replacement text yields a `<` in the attribute value, forbidden by
    // the "No < in Attribute Values" well-formedness constraint.
    let lt = r#"<!DOCTYPE a [<!ENTITY e "&lt;">]><a x="&e;"/>"#;
    assert!(events(lt).is_err());
}

#[test]
fn external_and_parameter_entity_declarations_are_accepted() {
    let xml = r#"<!DOCTYPE a [<!ENTITY ext SYSTEM "x.ent"><!ENTITY % pe "z"><!ENTITY good "ok">]><a>&good;</a>"#;
    let evs = events(xml).unwrap();
    assert!(evs.iter().any(|e| matches!(e, Ev::Text(t) if t == "ok")));
}

#[test]
fn character_references_are_decoded_and_invalid_ones_rejected() {
    assert_eq!(
        events("<a>&#65;&#x42;&#x1F600;</a>").unwrap()[2],
        Ev::Text("AB\u{1F600}".into())
    );
    assert_eq!(err_kind("<a>&#xZZ;</a>"), ErrorKind::InvalidEntityReference);
    assert_eq!(
        err_kind("<a>&#9999999999;</a>"),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind("<a>&nosemicolon</a>"),
        ErrorKind::InvalidEntityReference
    );
}

#[test]
fn entity_references_can_be_preserved_as_text_boundaries() {
    let opts = ReaderOptions::default().with_entity_references_as_events(true);
    let evs = {
        let mut r = StringEventReader::from_str_with_options("<r>&amp;</r>", &opts);
        let mut out = Vec::new();
        while let Some(ev) = r.next_event() {
            if let XmlEvent::EntityReference(t) = ev.unwrap().kind() {
                out.push(t.to_string());
            }
        }
        out
    };
    assert_eq!(evs, vec!["amp"]);
}

#[test]
fn entity_references_as_events_surface_the_name() {
    let opts = ReaderOptions::default().with_entity_references_as_events(true);
    let mut r = StringEventReader::from_str_with_options("<r>&amp;tail</r>", &opts);
    let mut evs = Vec::new();
    while let Some(ev) = r.next_event() {
        evs.push(Ev::from(&ev.unwrap()));
    }
    assert!(evs.contains(&Ev::EntityRef("amp".into())), "{evs:?}");
    assert!(evs.contains(&Ev::Text("tail".into())), "{evs:?}");
}

#[test]
fn entity_references_as_events_reject_malformed_names() {
    let opts = ReaderOptions::default().with_entity_references_as_events(true);
    // A malformed reference name is still rejected even in event mode.
    assert_eq!(
        err_kind_opts("<r>&;</r>", opts),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind_opts("<r>&1bad;</r>", opts),
        ErrorKind::InvalidEntityReference
    );
    // Character references are accepted.
    let mut r = StringEventReader::from_str_with_options("<r>&#65;</r>", &opts);
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }
    // ...but a character reference outside the legal Char range is rejected in event mode.
    assert_eq!(
        err_kind_opts("<r>&#0;</r>", opts),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind_opts("<r>&#xFFFF;</r>", opts),
        ErrorKind::InvalidEntityReference
    );
}

#[test]
fn entity_references_as_events_accept_references_in_attribute_values() {
    // In event mode the raw attribute value (with its entity syntax) is surfaced verbatim.
    let opts = ReaderOptions::default().with_entity_references_as_events(true);
    let evs = read_all(r#"<r a="x&amp;y">t</r>"#, opts).unwrap();
    assert!(evs.iter().any(|e| matches!(e, Ev::Start { .. })), "{evs:?}");
}

#[test]
fn text_with_many_predefined_entities_folds_into_run() {
    // Predefined/character references embedded in a text body are folded into the text run: the
    // scan stops at the `;`, never at a distant `<`, so the decoded text must be exact.
    let evs = events("<doc>a&amp;b&lt;c&gt;d&#65;e&#x42;f</doc>").unwrap();
    let text: String = evs
        .iter()
        .filter_map(|e| match e {
            Ev::Text(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "a&b<c>d\u{41}e\u{42}f");
}

#[test]
fn text_with_hundreds_of_references_and_line_ends_decodes_exactly() {
    // Runs dense enough with references and carriage returns that the decoder must find the
    // later ones itself, including one where a sparse stretch follows the dense start.
    let dense = "a&lt;\r\nb&apos;\rc&quot;".repeat(200);
    let sparse = format!("{}{}&amp;\r", "\r".repeat(600), "x".repeat(8000));
    for (body, expected) in [
        (dense, "a<\nb'\nc\"".repeat(200)),
        (
            sparse,
            format!("{}{}&\n", "\n".repeat(600), "x".repeat(8000)),
        ),
    ] {
        let evs = events(&format!("<doc>{body}</doc>")).unwrap();
        let text: String = evs
            .iter()
            .filter_map(|e| match e {
                Ev::Text(t) => Some(t.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(text, expected);
    }
}

#[test]
fn entity_reference_events_require_declared_entities() {
    let opts = ReaderOptions::default().with_entity_references_as_events(true);
    assert_eq!(
        err_kind_opts("<r>&bogus;</r>", opts),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind_opts(r#"<r a="&bogus;"/>"#, opts),
        ErrorKind::InvalidEntityReference
    );
}

#[test]
fn general_entity_reference_constraints_are_enforced() {
    assert_eq!(
        err_kind(
            "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY img SYSTEM 'img' NDATA n>]><r>&img;</r>"
        ),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind(
            "<?xml version='1.0' standalone='yes'?><!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r>&e;</r>"
        ),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r a='&e;'/>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '<!ELEMENT x ANY>'>]><r>&e;</r>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '</x>'>]><r>&e;</r>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '&1bad;'>]><r>&e;</r>"),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '&lt;'>]><r a='&e;'/>"),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '&#0;'>]><r/>"),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind("<!DOCTYPE r [<!ENTITY e '&#x110000;'>]><r/>"),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind(
            "<!DOCTYPE r [<!NOTATION n SYSTEM 'n'><!ENTITY img SYSTEM 'img' NDATA n><!ENTITY e '&img;'>]><r>&e;</r>"
        ),
        ErrorKind::InvalidEntityReference
    );
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    assert_eq!(
        err_kind_resolver(
            r#"<?xml version="1.0" standalone="yes"?><!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#,
            opts,
            "<!ELEMENT r (#PCDATA)><!ENTITY e 'external-declared'>",
        ),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind_resolver(
            r#"<!DOCTYPE r SYSTEM "r.dtd"><r a="&ext;"/>"#,
            opts,
            "<!ELEMENT r EMPTY><!ATTLIST r a CDATA #IMPLIED><!ENTITY ext SYSTEM 'ext'>",
        ),
        ErrorKind::WellFormedness
    );
}

#[test]
fn resolved_external_general_entities_are_checked_and_expanded() {
    let opts = ReaderOptions::default();
    assert_eq!(
        err_kind_resolver(
            "<!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r>&e;</r>",
            opts,
            "\u{0}"
        ),
        ErrorKind::WellFormedness
    );
    let mut r = ResourceReader::new(
        "<!DOCTYPE r [<!ENTITY e SYSTEM 'e'>]><r>&e;</r>",
        &opts,
        |_, _| Some("<?xml encoding='utf-8'?><x/>".into()),
    );
    let mut out = Vec::new();
    while let Some(ev) = r.next_event() {
        let ev = ev.unwrap();
        out.push(Ev::from(&ev));
    }
    assert!(
        out.iter()
            .any(|ev| matches!(ev, Ev::Start { name, .. } if name == "x"))
    );
}

#[test]
fn character_and_entity_reference_boundaries_are_enforced() {
    // The five predefined entities and a maximal legal character reference are accepted.
    assert_eq!(exemel("<a>&lt;&gt;&amp;&apos;&quot;</a>"), Ok(()));
    assert_eq!(exemel("<a>&#x10FFFF;</a>"), Ok(()));
    // A surrogate code point, NUL, and an undefined general entity are all rejected.
    assert!(exemel("<a>&#xD800;</a>").is_err());
    assert!(exemel("<a>&#0;</a>").is_err());
    assert_eq!(
        exemel("<a>&foo;</a>"),
        Err(ErrorKind::InvalidEntityReference)
    );
}

#[test]
fn general_entity_first_declaration_wins_across_internal_external_and_unparsed() {
    // XML 1.0 §4.2 first declaration binds across internal, external, and unparsed forms.
    // External parsed declared first, internal declared second: attribute reference must still
    // be rejected as external (not expanded to the shadowed internal value).
    assert_eq!(
        err_kind(r#"<!DOCTYPE r [<!ENTITY e SYSTEM "e.xml"><!ENTITY e "shadow">]><r a="&e;"/>"#),
        ErrorKind::WellFormedness
    );
    // In content with no resolver, the external entity is skipped rather than shadowed by internal.
    let evs = events(r#"<!DOCTYPE r [<!ENTITY e SYSTEM "e.xml"><!ENTITY e "shadow">]><r>&e;</r>"#)
        .unwrap();
    assert!(
        !evs.iter()
            .any(|ev| matches!(ev, Ev::Text(t) if t == "shadow"))
    );

    // Unparsed declared first, internal declared second: both content and attribute references
    // must be rejected as referencing an unparsed entity.
    let unparsed_first = r#"<!DOCTYPE r [<!NOTATION n SYSTEM "n"><!ENTITY e SYSTEM "e.bin" NDATA n><!ENTITY e "shadow">]>"#;
    assert_eq!(
        err_kind(&format!("{unparsed_first}<r>&e;</r>")),
        ErrorKind::InvalidEntityReference
    );
    assert_eq!(
        err_kind(&format!(r#"{unparsed_first}<r a="&e;"/>"#)),
        ErrorKind::InvalidEntityReference
    );

    // Internal declared first, unparsed declared second: first internal declaration wins in both
    // content and attributes.
    let internal_first = r#"<!DOCTYPE r [<!NOTATION n SYSTEM "n"><!ENTITY e "kept"><!ENTITY e SYSTEM "e.bin" NDATA n>]>"#;
    let evs = events(&format!(r#"{internal_first}<r a="&e;">&e;</r>"#)).unwrap();
    assert!(evs.iter().any(|ev| matches!(
        ev,
        Ev::Start { attrs, .. } if attrs.iter().any(|(n, _, v)| n == "a" && v == "kept")
    )));
    assert!(
        evs.iter()
            .any(|ev| matches!(ev, Ev::Text(t) if t == "kept"))
    );
}
