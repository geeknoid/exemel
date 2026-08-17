//! Compact, corpus-independent streaming and external-declaration regressions.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "reader regression assertions"
)]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, err_kind_opts, read_all, start};
use core::fmt::Write as _;
use exemel::model::EventKind;
use exemel::stream::{ByteReader, DtdPolicy, ReaderItem, ReaderItems, ReaderOptions};
use exemel::{Error, ErrorCategory};

fn drain<B: AsRef<[u8]>>(
    operation: &mut ReaderItems<'_, B>,
    events: &mut Vec<Ev>,
) -> Result<(), Error> {
    while let Some(item) = operation.next_item() {
        match item? {
            ReaderItem::Event(event) => events.push(Ev::from(&event)),
            ReaderItem::Resource(_) => panic!("unexpected external resource"),
        }
    }
    Ok(())
}

fn chunked(
    xml: &str,
    options: &ReaderOptions,
    chunks: impl IntoIterator<Item = usize>,
) -> Result<Vec<Ev>, Error> {
    let mut reader = ByteReader::with_options(options);
    let mut events = Vec::new();
    let mut from = 0;
    for to in chunks {
        drain(&mut reader.push(&xml.as_bytes()[from..to])?, &mut events)?;
        from = to;
    }
    drain(&mut reader.finish()?, &mut events)?;
    Ok(events)
}

fn assert_splits(xml: &str, options: ReaderOptions, expected: &[Ev]) {
    assert_eq!(read_all(xml, options).unwrap(), expected, "{xml}");
    for split in 0..=xml.len() {
        assert_eq!(
            chunked(xml, &options, [split, split, xml.len()]).unwrap(),
            expected,
            "{xml}, split {split}"
        );
    }

    assert_eq!(
        chunked(xml, &options, 0..=xml.len()).unwrap(),
        expected,
        "{xml}, single-byte chunks"
    );
}

#[test]
fn campaign_pi_whitespace_names_and_construct_length_errors_are_exact() {
    assert_splits(
        "<r><?p\rdata?></r>",
        ReaderOptions::default(),
        &[
            Ev::StartDoc,
            start("r"),
            Ev::Pi("p".into(), "data".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ],
    );
    assert_splits(
        "<r><?p:q data?></r>",
        ReaderOptions::default().with_namespaces(false),
        &[
            Ev::StartDoc,
            start("r"),
            Ev::Pi("p:q".into(), "data".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ],
    );
    for (xml, limit) in [
        ("<r><!--abc--></r>", 2),
        ("<r><![CDATA[abc]]></r>", 2),
        ("<r><?p abc?></r>", 3),
    ] {
        let error = read_all(xml, ReaderOptions::default().with_max_text_len(limit)).unwrap_err();
        assert_eq!(error.context(), Some("text length limit exceeded"), "{xml}");
    }
    let error = read_all(
        "<?xml version='1.0'?><r/>",
        ReaderOptions::default().with_max_declaration_len(1),
    )
    .unwrap_err();
    assert_eq!(
        error.context(),
        Some("XML declaration length limit exceeded")
    );
}

#[test]
fn campaign_mixed_dtd_models_and_id_default_legality_use_exact_branches() {
    let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    for xml in [
        "<!DOCTYPE r [<!ELEMENT r ( \t#PCDATA | a )*><!ELEMENT a EMPTY>]><r><a/>text</r>",
        "<!DOCTYPE r [<!ELEMENT r (#PCDATA)><!ATTLIST r ordinary CDATA #IMPLIED id ID #IMPLIED>]><r id='x'/>",
        "<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]><r>\u{7f}</r>",
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r absent CDATA #IMPLIED token NMTOKEN 'good'>]><r/>",
    ] {
        assert!(read_all(xml, options).is_ok(), "{xml}");
    }
    for xml in [
        "<!DOCTYPE r [<!ELEMENT r x#PCDATA)>]><r/>",
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT a EMPTY>]><r><a/></r>",
        "<?xml version='1.1'?><!DOCTYPE r [<!ELEMENT r (a*)><!ELEMENT a EMPTY>]><r>\u{200b}</r>",
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT s EMPTY><!ATTLIST r a ID #IMPLIED b ID #IMPLIED><!ATTLIST s c ID #IMPLIED>]><r/>",
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r absent CDATA #IMPLIED token NMTOKEN 'bad value'>]><r/>",
        "<!DOCTYPE r SYSTEM notquoted><r/>",
    ] {
        assert!(read_all(xml, options).is_err(), "{xml}");
    }
}

#[test]
fn campaign_indexed_defaults_keep_tokenized_values_and_other_elements_separate() {
    let mut xml = String::from("<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT s EMPTY><!ATTLIST r ");
    for index in 0..19 {
        write!(xml, "a{index} CDATA 'v{index}' ").expect("writing into a String must succeed");
    }
    xml.push_str("tokens NMTOKENS ' x  y '><!ATTLIST s other CDATA 'not-r'>]><r/>");
    let events = read_all(&xml, ReaderOptions::default().with_dtd(DtdPolicy::Validate)).unwrap();
    let attributes = events
        .iter()
        .find_map(|event| match event {
            Ev::Start { attrs, .. } => Some(attrs),
            _ => None,
        })
        .unwrap();
    assert_eq!(attributes.len(), 20);
    assert_eq!(
        attributes
            .iter()
            .find(|(name, _, _)| name == "tokens")
            .unwrap()
            .2,
        "x y"
    );
    assert!(attributes.iter().all(|(name, _, _)| name != "other"));
    let small = "<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT s EMPTY><!ATTLIST r a CDATA 'r'><!ATTLIST s other CDATA 's'>]><r/>";
    let events = read_all(
        small,
        ReaderOptions::default()
            .with_dtd(DtdPolicy::Validate)
            .with_max_attributes_per_element(1),
    )
    .unwrap();
    assert!(events.iter().any(|event| matches!(event, Ev::Start { attrs, .. } if attrs == &vec![("a".into(), None, "r".into())])));
}

#[test]
fn campaign_recovered_entity_end_tag_can_close_its_first_opened_ancestor() {
    let xml = "<!DOCTYPE r [<!ENTITY e '<a><b></a>'>]><r>&e;</r>";
    let options = ReaderOptions::default().with_recover(true);
    let events = read_all(xml, options).unwrap();
    let mut closed: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Ev::End(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    closed.sort_unstable();
    assert_eq!(closed, ["a", "b", "r"]);
    assert_eq!(events.last(), Some(&Ev::EndDoc));
    assert_splits(xml, options, &events);
}

#[test]
fn campaign_unused_entity_declarations_still_require_valid_values_and_system_ids() {
    for xml in [
        "<!DOCTYPE r [<!ENTITY e PUBLIC 'public'>]><r/>",
        "<!DOCTYPE r [<!ENTITY % e PUBLIC 'public'>]><r/>",
        "<!DOCTYPE r [<!ENTITY e 'a&;'>]><r/>",
        "<!DOCTYPE r [<!ENTITY e 'a&unterminated'>]><r/>",
        "<!DOCTYPE r [<!ENTITY e 'a%p;'>]><r/>",
    ] {
        let error = read_all(xml, ReaderOptions::default()).unwrap_err();
        assert_eq!(
            ErrorKind::from(&error),
            ErrorKind::MalformedDoctype,
            "{xml}"
        );
    }
}

#[test]
fn campaign_streamed_coalescing_preserves_delimiters_references_and_normalization() {
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    for (xml, text) in [
        ("<r>a<![CDATA[bc]]>d<![CDATA[]]>e</r>", "abcde"),
        ("<r><![CDATA[]]><![CDATA[x]]><![CDATA[y]]></r>", "xy"),
        ("<r>&#65;&#x42;&amp;&lt;&gt;&apos;&quot;</r>", "AB&<>'\""),
        ("<r>λ\r\nx&amp;\rδ<![CDATA[\r\nz]]>ω</r>", "λ\nx&\nδ\nzω"),
        ("<?xml version='1.1'?><r>a\r\u{85}b\u{2028}c</r>", "a\nb\nc"),
        ("<r>a\u{85}b\u{2028}c</r>", "a\u{85}b\u{2028}c"),
    ] {
        assert_splits(
            xml,
            options,
            &[
                Ev::StartDoc,
                start("r"),
                Ev::Text(text.into()),
                Ev::End("r".into()),
                Ev::EndDoc,
            ],
        );
    }
    assert_splits(
        "<r>a<![CDATA[b]]><!--c--><?pi d?>e</r>",
        options,
        &[
            Ev::StartDoc,
            start("r"),
            Ev::Text("ab".into()),
            Ev::Comment("c".into()),
            Ev::Pi("pi".into(), "d".into()),
            Ev::Text("e".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ],
    );
}

#[test]
fn campaign_streamed_names_attributes_and_namespace_shadowing_keep_exact_events() {
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    let xml = "<p:r xmlns:p='urn:o' a='1' b = \"2\" c='3'><p:n xmlns:p='urn:i' p:a='v' xml:space='preserve'/> <p:n a='λ'/></p:r>";
    assert_splits(
        xml,
        options,
        &[
            Ev::StartDoc,
            Ev::Start {
                name: "p:r".into(),
                ns: Some("urn:o".into()),
                attrs: vec![
                    ("a".into(), None, "1".into()),
                    ("b".into(), None, "2".into()),
                    ("c".into(), None, "3".into()),
                ],
                empty: false,
            },
            Ev::Start {
                name: "p:n".into(),
                ns: Some("urn:i".into()),
                attrs: vec![
                    ("p:a".into(), Some("urn:i".into()), "v".into()),
                    (
                        "xml:space".into(),
                        Some("http://www.w3.org/XML/1998/namespace".into()),
                        "preserve".into(),
                    ),
                ],
                empty: true,
            },
            Ev::End("p:n".into()),
            Ev::Text(" ".into()),
            Ev::Start {
                name: "p:n".into(),
                ns: Some("urn:o".into()),
                attrs: vec![("a".into(), None, "λ".into())],
                empty: true,
            },
            Ev::End("p:n".into()),
            Ev::End("p:r".into()),
            Ev::EndDoc,
        ],
    );
    let options = options.with_namespaces(false);
    assert_splits(
        "<a:b a:c='v'/>",
        options,
        &[
            Ev::StartDoc,
            Ev::Start {
                name: "a:b".into(),
                ns: None,
                attrs: vec![("a:c".into(), None, "v".into())],
                empty: true,
            },
            Ev::End("a:b".into()),
            Ev::EndDoc,
        ],
    );
}

#[test]
fn campaign_streamed_internal_entities_and_typed_defaults_keep_order_and_values() {
    let options = ReaderOptions::default()
        .with_dtd(DtdPolicy::Validate)
        .with_coalesce_character_data(true);
    let xml = "<!DOCTYPE r [<!ELEMENT r (#PCDATA)><!ENTITY a 'A'><!ENTITY b '&a;B'><!ATTLIST r list NMTOKENS ' x  y ' plain CDATA 'a&#10;b'>]><r>&b;C</r>";
    assert_splits(
        xml,
        options,
        &[
            Ev::StartDoc,
            Ev::Doctype("r".into()),
            Ev::Start {
                name: "r".into(),
                ns: None,
                attrs: vec![
                    ("list".into(), None, "x y".into()),
                    ("plain".into(), None, "a\nb".into()),
                ],
                empty: false,
            },
            Ev::Text("ABC".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ],
    );
}

#[test]
fn replay_coalesced_markup_entities_preserve_the_first_event_and_pending_order() {
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    for prefix in ["", "x"] {
        let xml = format!("<!DOCTYPE r [<!ENTITY e '<s/>'>]><r>{prefix}&e;</r>");
        let mut expected = vec![Ev::StartDoc, Ev::Doctype("r".into()), start("r")];
        if !prefix.is_empty() {
            expected.push(Ev::Text(prefix.into()));
        }
        expected.extend([
            Ev::Start {
                name: "s".into(),
                ns: None,
                attrs: vec![],
                empty: true,
            },
            Ev::End("s".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ]);
        assert_splits(&xml, options, &expected);
    }

    // Trailing text/CDATA from an entity containing markup coalesces with following
    // character data and CDATA across every streaming split boundary.
    let xml = "<!DOCTYPE r [<!ENTITY e '<b/>tail'>]><r>head&e;more<![CDATA[end]]></r>";
    let expected = vec![
        Ev::StartDoc,
        Ev::Doctype("r".into()),
        start("r"),
        Ev::Text("head".into()),
        Ev::Start {
            name: "b".into(),
            ns: None,
            attrs: vec![],
            empty: true,
        },
        Ev::End("b".into()),
        Ev::Text("tailmoreend".into()),
        Ev::End("r".into()),
        Ev::EndDoc,
    ];
    assert_splits(xml, options, &expected);
}

#[test]
fn replay_coalesced_entity_output_and_recovered_validation_fail_without_panicking() {
    let options = ReaderOptions::default()
        .with_coalesce_character_data(true)
        .with_max_text_len(2);
    let error = read_all("<!DOCTYPE r [<!ENTITY e 'bc'>]><r>a&e;</r>", options)
        .expect_err("the entire entity-expanded coalesced output exceeds the text budget");
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
    assert_eq!(error.context(), Some("text length limit exceeded"));

    let options = ReaderOptions::default()
        .with_recover(true)
        .with_dtd(DtdPolicy::Validate);
    let error = read_all(
        "<!DOCTYPE r [<!ELEMENT r (s)><!ELEMENT s EMPTY>]><r>",
        options,
    )
    .expect_err("recovering a missing end tag cannot bypass required-child validation");
    assert!(error.is_well_formedness());
}

#[test]
fn replay_xml11_entity_character_references_remain_nonwhitespace_during_validation() {
    let xml = "<?xml version='1.1'?><!DOCTYPE r [<!ELEMENT r (s*)><!ELEMENT s EMPTY><!ENTITY e '&#133;'>]><r>&e;</r>";
    let options = ReaderOptions::default()
        .with_dtd(DtdPolicy::Validate)
        .with_coalesce_character_data(true);
    let error =
        read_all(xml, options).expect_err("a referenced NEL is not literal XML 1.1 whitespace");
    assert!(error.is_well_formedness());
}

#[test]
fn replay_entity_empty_element_pending_close_preserves_required_child_errors() {
    let xml = "<!DOCTYPE r [<!ELEMENT r (s)><!ELEMENT s (t)><!ELEMENT t EMPTY><!ENTITY e '<s/>'>]><r>&e;</r>";
    let error = read_all(xml, ReaderOptions::default().with_dtd(DtdPolicy::Validate))
        .expect_err("closing an empty replacement element must validate its required child");
    assert!(error.is_well_formedness());
}

#[test]
fn campaign_incomplete_tokens_and_invalid_references_fail_in_every_chunking() {
    let options = ReaderOptions::default().with_coalesce_character_data(true);
    for (xml, expected) in [
        ("<r>&#x0;</r>", ErrorKind::InvalidEntityReference),
        ("<r>&#x4g;</r>", ErrorKind::InvalidEntityReference),
        ("<r>&#12z;</r>", ErrorKind::InvalidEntityReference),
        ("<r>&bad<</r>", ErrorKind::InvalidEntityReference),
        ("<r>&;</r>", ErrorKind::InvalidEntityReference),
        ("<r>]]></r>", ErrorKind::WellFormedness),
        ("<r><![CDATA[x]", ErrorKind::UnexpectedEof),
        ("<r a='x", ErrorKind::UnexpectedEof),
        ("<r a='x'b='y'/>", ErrorKind::MalformedTag),
        ("<r/>tail", ErrorKind::WellFormedness),
        (
            "<r><p:n xmlns:p='urn:p'></p:m></r>",
            ErrorKind::MismatchedEndTag,
        ),
    ] {
        assert_eq!(err_kind_opts(xml, options), expected, "{xml}");
        for split in 0..=xml.len() {
            let error = chunked(xml, &options, [split, xml.len()]).unwrap_err();
            assert_eq!(ErrorKind::from(&error), expected, "{xml}, split {split}");
        }
    }
}

#[test]
fn campaign_streamed_limits_reject_at_the_same_named_boundary() {
    for (xml, options, context) in [
        (
            "<longname/>",
            ReaderOptions::default().with_max_name_len(4),
            "name length limit exceeded",
        ),
        (
            "<r abcdef='x'/>",
            ReaderOptions::default().with_max_name_len(4),
            "name length limit exceeded",
        ),
        (
            "<r a='1' b='2'/>",
            ReaderOptions::default().with_max_attributes_per_element(1),
            "attribute count limit exceeded",
        ),
        (
            "<r>abcdef</r>",
            ReaderOptions::default()
                .with_max_text_len(4)
                .with_coalesce_character_data(true),
            "text length limit exceeded",
        ),
        (
            "<r><![CDATA[abcdef]]></r>",
            ReaderOptions::default()
                .with_max_text_len(4)
                .with_coalesce_character_data(true),
            "text length limit exceeded",
        ),
        (
            "<r>&amp;amp;amp;amp;</r>",
            ReaderOptions::default()
                .with_max_text_len(4)
                .with_coalesce_character_data(true),
            "text length limit exceeded",
        ),
    ] {
        for split in 0..=xml.len() {
            let error = chunked(xml, &options, [split, xml.len()]).unwrap_err();
            assert_eq!(
                error.category(),
                ErrorCategory::ResourceLimit,
                "{xml}, split {split}"
            );
            assert_eq!(error.context(), Some(context), "{xml}, split {split}");
        }
    }
}

#[test]
fn campaign_xml_declaration_and_dtd_reference_errors_are_not_panics() {
    for xml in [
        "<?xml version '1.0'?><r/>",
        "<?xml version='1.0' encoding 'UTF-8'?><r/>",
        "<?xml version='1.0' encoding=UTF-8?><r/>",
        "<?xml version='1.0' standalone 'yes'?><r/>",
        "<?xml version='1.0' standalone=yes?><r/>",
    ] {
        let options = ReaderOptions::default();
        assert_eq!(
            err_kind_opts(xml, options),
            ErrorKind::InvalidXmlDeclaration
        );
        for split in 0..=xml.len() {
            assert_eq!(
                ErrorKind::from(chunked(xml, &options, [split, xml.len()]).unwrap_err()),
                ErrorKind::InvalidXmlDeclaration,
                "{xml}, split {split}",
            );
        }
    }
    for xml in [
        "<!DOCTYPE r SYSTEM'file'><r/>",
        "<!DOCTYPE r PUBLIC'public' 'file'><r/>",
        "<!DOCTYPE r PUBLIC 'public'file><r/>",
        "<!DOCTYPE r [<!ENTITY e '&#x4g;'>]><r/>",
        "<!DOCTYPE r [<!ENTITY e '&#12z;'>]><r/>",
        "<!DOCTYPE r [<!ENTITY e '&#;'>]><r/>",
    ] {
        let options = ReaderOptions::default();
        assert_eq!(
            err_kind_opts(xml, options),
            ErrorKind::MalformedDoctype,
            "{xml}"
        );
        for split in 0..=xml.len() {
            assert_eq!(
                ErrorKind::from(chunked(xml, &options, [split, xml.len()]).unwrap_err()),
                ErrorKind::MalformedDoctype,
                "{xml}, split {split}",
            );
        }
    }
}

#[test]
fn campaign_invalid_declaration_bytes_report_encoding_errors_at_every_split() {
    for bytes in [
        b"<?xml version='1.0' \xff?><r/>".as_slice(),
        b"<?xml version='1.0' encoding='no-such-encoding'?><r/>".as_slice(),
        b"<?xml version='1.0' encoding='UTF-8'?><r>\xc3!</r>".as_slice(),
    ] {
        for split in 0..=bytes.len() {
            let result = (|| -> Result<(), Error> {
                let mut reader = ByteReader::new();
                let mut events = Vec::new();
                drain(&mut reader.push(&bytes[..split])?, &mut events)?;
                drain(&mut reader.push(&bytes[split..])?, &mut events)?;
                drain(&mut reader.finish()?, &mut events)
            })();
            assert!(
                result.unwrap_err().is_invalid_encoding(),
                "{bytes:?}, split {split}"
            );
        }
    }
}

#[test]
fn campaign_external_subset_literals_conditionals_and_entity_origins_are_exact() {
    let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut requests = Vec::new();
    let mut reader = ResourceReader::new(
        "<!DOCTYPE r PUBLIC 'public' 'subset.dtd'><r a='&e;'>x&e;y</r>",
        &options,
        |public, system| {
            requests.push((public.map(str::to_owned), system.to_owned()));
            match system {
                "subset.dtd" => Some("<!ELEMENT r (#PCDATA)><!ENTITY % part SYSTEM 'part.dtd'>%part;<![IGNORE[%missing; <![nested[ ]]>]]><!ATTLIST r a CDATA #IMPLIED>".into()),
                "part.dtd" => Some("<!ENTITY e 'E'>".into()),
                _ => panic!("unexpected system identifier {system}"),
            }
        },
    );
    let mut events = Vec::new();
    while let Some(event) = reader.next_event() {
        events.push(Ev::from(&event.unwrap()));
    }
    assert_eq!(
        requests,
        [
            (Some("public".into()), "subset.dtd".into()),
            (None, "part.dtd".into())
        ],
    );
    assert_eq!(
        events,
        [
            Ev::StartDoc,
            Ev::Doctype("r".into()),
            Ev::Start {
                name: "r".into(),
                ns: None,
                attrs: vec![("a".into(), None, "E".into())],
                empty: false
            },
            Ev::Text("x".into()),
            Ev::Text("E".into()),
            Ev::Text("y".into()),
            Ev::End("r".into()),
            Ev::EndDoc,
        ],
    );

    let mut requests = Vec::new();
    let mut reader = ResourceReader::new(
        "<!DOCTYPE r [<!ENTITY e SYSTEM 'e.xml'>]><r>&e;</r>",
        &ReaderOptions::default(),
        |public, system| {
            requests.push((public.map(str::to_owned), system.to_owned()));
            Some("<?xml encoding='UTF-8'?><n/>tail".into())
        },
    );
    let mut external = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if matches!(
            event.kind(),
            EventKind::StartElement { .. } | EventKind::EndElement { .. } | EventKind::Text(_)
        ) {
            external.push((
                Ev::from(&event),
                event
                    .event_origin()
                    .map(|origin| origin.base_uri().to_owned()),
            ));
        }
    }
    assert_eq!(requests, [(None, "e.xml".into())]);
    assert_eq!(
        external,
        [
            (start("r"), None),
            (
                Ev::Start {
                    name: "n".into(),
                    ns: None,
                    attrs: vec![],
                    empty: true
                },
                Some("e.xml".into())
            ),
            (Ev::End("n".into()), None),
            (Ev::Text("tail".into()), None),
            (Ev::End("r".into()), None),
        ],
    );
}
