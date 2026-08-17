//! Attribute parsing, uniqueness, and DTD attribute defaults.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::format_push_string,
    reason = "test code"
)]

use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, display_name, err_kind, events};
#[cfg(feature = "std")]
use crate::support::recording::{byte_events, string_events};
use exemel::ErrorCategory;
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};

#[test]
fn single_and_double_quoted_values_are_parsed_in_order() {
    let evs = events(r#"<a x="1" y='two'/>"#).unwrap();
    if let Ev::Start { attrs, .. } = &evs[1] {
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs[0], ("x".into(), None, "1".into()));
        assert_eq!(attrs[1], ("y".into(), None, "two".into()));
    } else {
        panic!("expected start");
    }
}

#[test]
fn pull_start_element_attribute_values_can_be_explicitly_retained() {
    let mut reader =
        StringEventReader::from_str(r#"<root a="first"><child b="second" c="third"/></root>"#);
    let mut starts = Vec::new();
    while let Some(event) = reader.next_event() {
        let event = event.unwrap();
        if let XmlEvent::StartElement { attributes, .. } = event.kind() {
            starts.push(
                attributes
                    .iter()
                    .map(|attribute| attribute.value.to_owned())
                    .collect::<Vec<_>>(),
            );
        }
    }

    assert_eq!(starts[0], ["first"]);
    assert_eq!(starts[1], ["second", "third"]);
}

/// The single-pass attribute parser remembers the attribute names of recent start tags, so tags
/// that repeat, change, or decline an element's names must still read like the general parser,
/// which entity-reference events select.
#[test]
#[cfg(feature = "std")]
fn repeated_attribute_shapes_read_the_same_on_the_single_pass_and_general_parsers() {
    let shape = "<r a='1' b='2' c='3'/>";
    let declined = "<r a='1' b='2' p:c='3' xmlns:p='u'/>";
    let mut tags = vec![
        shape,
        "<r a='4' b=\"5\" c='6'></r>",
        "<r a = '7'\tb=\"8\"\nc='9' />",
        "<r a='1' b='2' c='3' d='4'/>",
        "<r a='1' b='2' c='3' d='4'/>",
        "<r a='1' b='2'/>",
        shape,
        "<r a='1' b='2' cc='3'/>",
        shape,
        // The general parser keeps references in attribute values, so DEL declines the shape.
        "<r a='1' b='2' c='\u{7f}'/>",
        shape,
        "<r b='1' a='2' c='3'/>",
        shape,
        "<r x='1' y='2' z='3'/>",
        shape,
        "<r a='1' b='2' c='3'>",
        "<r a='1' b='2' c='3'/></r>",
        shape,
        declined,
    ];
    tags.extend([shape; 40]);
    tags.extend([declined, shape, declined]);
    let mut body: String = tags.concat();
    // More element names than the cache holds, so their entries collide.
    for round in 0..3 {
        for element in 0..20 {
            body.push_str(&format!(
                "<e{element} x{round}='1' y='2' z='3'/><e{element} x{round}='4' y='5' z='6'/>"
            ));
        }
    }
    let documents = [
        format!("<d>{body}</d>"),
        format!("<d>{body}<r a='1' b='2' c='3' a='4'/></d>"),
        format!("<d>{body}{shape}<r a='1' b='2' a='3'/></d>"),
        format!("<d>{body}{declined}<r a='1' b='2' c='3' b='4'/></d>"),
        format!("<d>{body}<r a='1' b='2' c='3' d='4' e='5'/></d>"),
        format!("<d>{body}<r a='1' b='2'c='3'/></d>"),
    ];
    let general = ReaderOptions::default().with_entity_references_as_events(true);
    for limit in [usize::MAX, 4] {
        let single_pass = ReaderOptions::default().with_max_attributes_per_element(limit);
        let general = general.with_max_attributes_per_element(limit);
        string_events(&documents[0], single_pass).unwrap();
        for xml in &documents {
            assert_eq!(
                format!("{:?}", string_events(xml, single_pass)),
                format!("{:?}", string_events(xml, general)),
                "{xml}"
            );
            for size in [7, xml.len()] {
                let chunks: Vec<&[u8]> = xml.as_bytes().chunks(size).collect();
                assert_eq!(
                    format!("{:?}", byte_events(&chunks, single_pass)),
                    format!("{:?}", byte_events(&chunks, general)),
                    "{xml} in {size}-byte chunks"
                );
            }
        }
    }
}

/// Entity-reference events turn off the single-pass attribute parser, so the general parser
/// must produce the same events and errors for attributes with non-ASCII names and values.
#[test]
#[cfg(feature = "std")]
fn non_ascii_attributes_read_the_same_on_the_single_pass_and_general_parsers() {
    let general = ReaderOptions::default().with_entity_references_as_events(true);
    for xml in [
        "<r \u{e9}='\u{fc}'/>",
        "<r a\u{e9}\u{b7}b = \"x\u{e9}\"\t\u{fc}='\u{65e5}\u{672c}'>t</r>",
        "<r a1='\u{e9}' a2='\u{fc}' \u{f6}='3' a4='\u{df}'/>",
        "<r \u{e9}='1' \u{e9}='2'/>",
        "<r a='1' \u{e9}='2' b='3' \u{e9}='4'/>",
        "<r a\u{d7}='1'/>",
        "<r \u{b7}a='1'/>",
        "<r a='\u{e9}\u{fffe}'/>",
        "<r a='x\u{85}y\u{2028}'/>",
    ] {
        let expected = format!("{:?}", string_events(xml, general));
        assert_eq!(
            format!("{:?}", string_events(xml, ReaderOptions::default())),
            expected,
            "{xml}"
        );
        for size in [3, xml.len()] {
            let chunks: Vec<&[u8]> = xml.as_bytes().chunks(size).collect();
            assert_eq!(
                format!("{:?}", byte_events(&chunks, ReaderOptions::default())),
                format!("{:?}", byte_events(&chunks, general)),
                "{xml} in {size}-byte chunks"
            );
        }
    }
    // XML 1.1 ends lines at U+0085 and U+2028, so attribute values must still be normalized,
    // also when the tag repeats the attribute names of the one before.
    let xml = "<?xml version=\"1.1\"?><d><r a='1' b='2' \u{e9}='3'/>\
               <r a='x\u{85}y' b='\u{2028}' \u{e9}='\u{e9}'/></d>";
    let expected = [
        "start d",
        "start r",
        "a=1",
        "b=2",
        "\u{e9}=3",
        "end r",
        "start r",
        "a=x y",
        "b= ",
        "\u{e9}=\u{e9}",
        "end r",
        "end d",
        "done",
    ];
    assert_eq!(
        string_events(xml, ReaderOptions::default()).unwrap(),
        expected
    );
    let chunks: Vec<&[u8]> = xml.as_bytes().chunks(3).collect();
    assert_eq!(
        byte_events(&chunks, ReaderOptions::default()).unwrap(),
        expected
    );
}

#[test]
fn duplicate_attribute_is_rejected() {
    assert_eq!(
        err_kind(r#"<a x="1" x="2"/>"#),
        ErrorKind::DuplicateAttribute
    );
}

#[test]
fn tags_with_hundreds_of_attributes_check_only_their_own_names() {
    // Past 256 names every attribute reaches the exact duplicate check. Each tag must forget the
    // names it checked, whether the single-pass parser finishes it or declines it.
    let names = (0..300)
        .map(|index| format!(" a{index}=\"\""))
        .collect::<Vec<_>>()
        .concat();
    let xml =
        format!("<r><e{names}/><f{names}/><g{names} p:x=\"\" xmlns:p=\"urn:p\"/><h{names}/></r>");
    events(&xml).unwrap();
    for duplicate in [0, 255, 256, 299] {
        let xml = format!("<r><e{names}/><e{names} a{duplicate}=\"\"/></r>");
        assert_eq!(err_kind(&xml), ErrorKind::DuplicateAttribute, "{duplicate}");
    }
}

#[test]
fn xml_lang_is_carried_as_an_ordinary_attribute_in_the_xml_namespace() {
    // Unlike `xml:space`, which the reader tracks as parser state and exposes through
    // `StringEventReader::xml_space`, `xml:lang` has no special reader-level processing: it is reported as an
    // ordinary attribute in the (implicitly bound) `xml` namespace, and establishing its scope is
    // left to whoever consumes the tree. This test pins that division of labour, because "the
    // reader should inherit xml:lang for me" is a natural but wrong assumption to build on.
    let evs = events(r#"<r xml:lang="en"><c/></r>"#).unwrap();
    let Ev::Start { name, attrs, .. } = &evs[1] else {
        panic!("expected a start element, got {:?}", evs[1]);
    };
    assert_eq!(name, "r");
    assert_eq!(
        attrs,
        &vec![(
            "xml:lang".to_string(),
            Some("http://www.w3.org/XML/1998/namespace".to_string()),
            "en".to_string()
        )]
    );

    // The child carries no attribute of its own: the language *scope* it inherits is not something
    // the reader materializes.
    let Ev::Start { name, attrs, .. } = &evs[2] else {
        panic!("expected a start element, got {:?}", evs[2]);
    };
    assert_eq!(name, "c");
    assert_eq!(attrs.as_slice(), []);

    // The value is subject to ordinary attribute-value normalization (§3.3.3), so a line ending
    // inside it becomes a space rather than surviving as a newline.
    let evs = events("<r xml:lang=\"en\r\nUS\"/>").unwrap();
    let Ev::Start { attrs, .. } = &evs[1] else {
        panic!("expected a start element")
    };
    assert_eq!(attrs[0].2, "en US");
}

#[test]
fn explicitly_specified_attribute_is_not_overridden_by_its_default() {
    // `status` has a declared default, but the start tag already specifies it, so the default
    // must not apply (its declared value must not appear anywhere in the resulting attributes).
    let xml = r#"<!DOCTYPE r [
        <!ATTLIST r status CDATA "new" code CDATA "x">
    ]><r status="explicit"/>"#;
    let mut r = StringEventReader::from_str(xml);
    let mut attrs = Vec::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::StartElement { attributes, .. } = ev.unwrap().kind() {
            attrs = attributes
                .iter()
                .map(|a| (display_name(a.name), a.value.to_string()))
                .collect();
        }
    }
    assert!(attrs.contains(&("status".into(), "explicit".into())));
    assert!(!attrs.contains(&("status".into(), "new".into())));
    // `code`'s default (not overridden) still applies.
    assert!(attrs.contains(&("code".into(), "x".into())));
}

#[test]
fn default_namespace_declarations_are_applied_before_resolution() {
    let evs = events(r#"<!DOCTYPE r [<!ATTLIST r xmlns:p CDATA "urn:p">]><r><p:a/></r>"#).unwrap();
    assert!(
        evs.iter().any(
            |e| matches!(e, Ev::Start { name, ns: Some(ns), .. } if name == "p:a" && ns == "urn:p")
        ),
        "{evs:?}"
    );
}

#[test]
fn default_prefixed_attributes_preserve_qnames() {
    let evs =
        events(r#"<!DOCTYPE r [<!ATTLIST r xmlns:p CDATA "urn:p" p:a CDATA "v">]><r/>"#).unwrap();
    assert!(
        evs.iter().any(|e| {
            matches!(
                e,
                Ev::Start { attrs, .. }
                    if attrs.iter().any(|(name, ns, value)| name == "p:a" && ns.as_deref() == Some("urn:p") && value == "v")
            )
        }),
        "{evs:?}"
    );
}

#[test]
fn atom_backed_defaults_preserve_fixed_deduplication_and_normalized_values() {
    let xml = r#"<!DOCTYPE r [
        <!ATTLIST r
            xmlns:p CDATA "urn:p"
            p:a CDATA "default"
            fixed CDATA #FIXED "locked"
            tokens NMTOKENS " one   two "
        >
    ]><r p:a="given"/>"#;
    let evs = events(xml).unwrap();
    let Ev::Start { attrs, .. } = evs
        .iter()
        .find(|event| matches!(event, Ev::Start { name, .. } if name == "r"))
        .expect("root start event")
    else {
        unreachable!();
    };
    assert!(attrs.iter().any(|(name, ns, value)| name == "p:a"
        && ns.as_deref() == Some("urn:p")
        && value == "given"));
    assert!(!attrs.iter().any(|(_, _, value)| value == "default"));
    assert!(
        attrs
            .iter()
            .any(|(name, _, value)| name == "fixed" && value == "locked")
    );
    assert!(
        attrs
            .iter()
            .any(|(name, _, value)| name == "tokens" && value == "one two")
    );
}

#[test]
fn default_after_seventeen_explicit_attributes_seeds_the_expanded_name_index() {
    let mut xml = String::from("<!DOCTYPE r [<!ATTLIST r default CDATA 'v'>]><r");
    for i in 0..17 {
        xml.push_str(&format!(" a{i}='x'"));
    }
    xml.push_str("/>");

    let evs = events(&xml).unwrap();
    let Ev::Start { attrs, .. } = evs
        .iter()
        .find(|event| matches!(event, Ev::Start { name, .. } if name == "r"))
        .expect("root start event")
    else {
        unreachable!();
    };
    assert_eq!(attrs.len(), 18);
    assert!(
        attrs
            .iter()
            .any(|(name, _, value)| name == "default" && value == "v")
    );
}

#[test]
fn default_attributes_with_duplicate_expanded_names_are_rejected() {
    let xml = r#"<!DOCTYPE r [
        <!ATTLIST r
            xmlns:p CDATA "urn:same"
            xmlns:q CDATA "urn:same"
            p:a CDATA "first"
            q:a CDATA "second"
        >
    ]><r/>"#;
    assert_eq!(err_kind(xml), ErrorKind::DuplicateAttribute);
}

#[test]
fn shaped_attributes_handle_short_tail_and_oversized_values_and_poisoned_lending_reader() {
    let short_tail = r#"<d><r longattrname="1"/><r /></d>"#;
    let evs = events(short_tail).unwrap();
    assert_eq!(
        evs.iter()
            .filter(|ev| matches!(ev, Ev::Start { name, .. } if name == "r"))
            .count(),
        2
    );

    let prefixed_unicode = events(r#"<p:é xmlns:p="urn:p"/>"#).unwrap();
    assert!(prefixed_unicode.iter().any(|ev| matches!(
        ev,
        Ev::Start { name, ns: Some(ns), .. } if name == "p:é" && ns == "urn:p"
    )));

    let opts = ReaderOptions::default().with_max_text_len(4);
    let mut reader =
        StringEventReader::from_str_with_options(r#"<d><r a="ok"/><r a="toolong"/></d>"#, &opts);
    let mut saw_error = false;
    while let Some(ev) = reader.next_event() {
        if let Err(err) = ev {
            assert_eq!(err.category(), ErrorCategory::ResourceLimit);
            saw_error = true;
            break;
        }
    }
    assert!(saw_error);
    assert!(
        reader.next_event().is_none(),
        "poisoned lending reader must yield None after error"
    );
}

#[test]
fn large_dtd_attlist_validates_and_collapses_prefixed_and_cdata_attributes() {
    let mut decls = String::from("xmlns:p CDATA #IMPLIED p:t0 NMTOKENS #IMPLIED c0 CDATA #IMPLIED");
    let mut present =
        String::from(r#" xmlns:p="urn:p" p:t0="  a   b  " c0="  keep  " t1="  tok  ""#);
    for i in 1..=16 {
        decls.push_str(&format!(" t{i} NMTOKEN #IMPLIED"));
        if i > 1 {
            present.push_str(&format!(r#" t{i}="v{i}""#));
        }
    }
    let validated_xml = format!(
        "<!DOCTYPE d [<!ELEMENT d (r)><!ELEMENT r EMPTY><!ATTLIST r {decls}>]><d><r{present}/></d>"
    );
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut reader = StringEventReader::from_str_with_options(&validated_xml, &opts);
    let mut r_attrs = Vec::new();
    while let Some(ev) = reader.next_event() {
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev.unwrap().kind()
            && name.local == "r"
        {
            r_attrs = attributes
                .iter()
                .map(|a| (display_name(a.name), a.value.to_string()))
                .collect();
        }
    }
    assert!(r_attrs.contains(&("p:t0".into(), "a b".into())));
    assert!(r_attrs.contains(&("t1".into(), "tok".into())));
    assert!(r_attrs.contains(&("c0".into(), "  keep  ".into())));

    // Non-validating mode with tokenized declarations on another element leaves undeclared elements untouched.
    let mut u_reader = StringEventReader::from_str(
        r#"<!DOCTYPE d [<!ATTLIST r t NMTOKEN #IMPLIED>]><d><u raw="  untouched  "/></d>"#,
    );
    let mut u_attrs = Vec::new();
    while let Some(ev) = u_reader.next_event() {
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev.unwrap().kind()
            && name.local == "u"
        {
            u_attrs = attributes
                .iter()
                .map(|a| (display_name(a.name), a.value.to_string()))
                .collect();
        }
    }
    assert_eq!(u_attrs, vec![("raw".into(), "  untouched  ".into())]);
}
