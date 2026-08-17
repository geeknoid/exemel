//! Document type declarations, internal and external subsets, and parameter entities.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, err_kind, err_kind_opts, err_kind_resolver, events, exemel};
use exemel::Result;
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;
use exemel::stream::{DtdPolicy, ReaderOptions};

#[test]
fn doctype_accepts_public_and_system_identifiers() {
    let pubdoc =
        r#"<!DOCTYPE html PUBLIC "-//W3C//DTD" "x.dtd" [<!ENTITY e "v">]><html>&e;</html>"#;
    assert!(events(pubdoc).is_ok());
    let sysdoc = r#"<!DOCTYPE a SYSTEM "a.dtd"><a/>"#;
    assert!(events(sysdoc).is_ok());
}

#[test]
fn doctype_placement_and_xml_declaration_errors_are_reported() {
    // `<?xml`-prefixed PI target that is not a declaration.
    assert!(events("<?xmlfoo?><a/>").is_ok());
    // declaration without a version is invalid.
    assert_eq!(
        err_kind("<?xml encoding='x'?><a/>"),
        ErrorKind::InvalidXmlDeclaration
    );
    // standalone pseudo-attribute.
    assert!(events(r#"<?xml version="1.0" standalone="yes"?><a/>"#).is_ok());
    // DOCTYPE after the root element.
    assert_eq!(err_kind("<a/><!DOCTYPE b>"), ErrorKind::MalformedDoctype);
    // duplicate DOCTYPE before the root.
    assert_eq!(
        err_kind("<!DOCTYPE a><!DOCTYPE b><c/>"),
        ErrorKind::MalformedDoctype
    );
    // junk after the internal subset.
    assert_eq!(
        err_kind("<!DOCTYPE a [] x><a/>"),
        ErrorKind::MalformedDoctype
    );
    // unterminated internal subset.
    assert_eq!(err_kind("<!DOCTYPE a ["), ErrorKind::UnexpectedEof);
    // Comments, processing instructions, and declarations inside the internal subset.
    assert!(events("<!DOCTYPE a [<!-- c --><?schema draft?><!ELEMENT x EMPTY>]><a/>").is_ok());
    // malformed entity declaration.
    assert_eq!(
        err_kind(r#"<!DOCTYPE a [<!ENTITY e "v" junk>]><a/>"#),
        ErrorKind::MalformedDoctype
    );
}

#[test]
fn internal_parameter_entity_expands_to_declarations() {
    // A parameter entity referenced in the internal subset contributes its markup: here it
    // declares a general entity that is then used in content.
    let xml = r#"<!DOCTYPE d [<!ENTITY % pe "<!ENTITY g 'expanded'>">%pe;]><d>&g;</d>"#;
    let evs = events(xml).unwrap();
    assert!(
        evs.iter()
            .any(|e| matches!(e, Ev::Text(t) if t == "expanded")),
        "{evs:?}"
    );
    // A PE reference inside a markup declaration is not well-formed in the internal subset.
    assert!(events(r#"<!DOCTYPE d [<!ENTITY % a "x"><!ENTITY g "%a;">]><d/>"#).is_err());
}

#[test]
fn internal_subset_text_is_rejected_and_entity_namespace_uris_decode() {
    // A bare character inside the internal subset is not well-formed (it is neither a
    // markup declaration nor a DeclSep).
    assert!(events("<!DOCTYPE a [z]><b/>").is_err());
    // A well-formed internal subset parses.
    assert!(events("<!DOCTYPE a [ <!ELEMENT a EMPTY> ]><a/>").is_ok());
    // A namespace URI that requires decoding becomes an owned value.
    assert!(events(r#"<a xmlns="a&amp;b"><c/></a>"#).is_ok());
}

#[test]
fn valid_internal_dtd_declarations_are_accepted() {
    assert!(events("<!DOCTYPE d [<!ELEMENT d EMPTY>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d ANY>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (#PCDATA)>]><d>x</d>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (#PCDATA|a|b)*>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a,b,c)>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a, (b|c)+, e?)*>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d EMPTY><!ATTLIST d a CDATA #IMPLIED>]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d EMPTY><!ATTLIST d a (x|y) \"x\">]><d/>").is_ok());
    assert!(events("<!DOCTYPE d [<!ELEMENT d EMPTY><!NOTATION n SYSTEM \"n\"><!ATTLIST d a NOTATION (n) #IMPLIED>]><d/>").is_ok());
}

#[test]
fn malformed_internal_dtd_declarations_are_rejected() {
    // §3.2: missing whitespace, exception specs, invalid occurrence placement.
    assert!(events("<!DOCTYPE d [<!ELEMENT d(#PCDATA)>]><d/>").is_err());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a) -(b)>]><d/>").is_err());
    assert!(events("<!DOCTYPE d [<!ELEMENT d ((a) *)>]><d/>").is_err());
    // §3.2.1: SGML-isms and bad separators in the children model.
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a || b)>]><d/>").is_err());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a, b | c)>]><d/>").is_err());
    // §3.2.2: malformed mixed content.
    assert!(events("<!DOCTYPE d [<!ELEMENT d (#PCDATA)+>]><d/>").is_err());
    assert!(events("<!DOCTYPE d [<!ELEMENT d (a|#PCDATA)*>]><d/>").is_err());
    // §3.3.1: invalid attribute types and enumeration separators.
    assert!(
        events("<!DOCTYPE d [<!ELEMENT d EMPTY><!ATTLIST d a NUMBERS #IMPLIED>]><d/>").is_err()
    );
    assert!(events("<!DOCTYPE d [<!ELEMENT d EMPTY><!ATTLIST d a (x,y) #IMPLIED>]><d/>").is_err());
    assert!(
        events("<!DOCTYPE d [<!ELEMENT d EMPTY><!ATTLIST d a NOTATION (0b) #IMPLIED>]><d/>")
            .is_err()
    );
    // §3.4: conditional sections are not allowed in the internal subset.
    assert!(events("<!DOCTYPE d [<![INCLUDE[<!ELEMENT d EMPTY>]]>]><d/>").is_err());
}

#[test]
fn external_subset_is_loaded_via_resolver_and_validated() {
    // The external subset supplies the element declarations used for validation.
    let dtd = "<!ELEMENT r (a)><!ELEMENT a (#PCDATA)>";
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r><a>hi</a></r>"#;
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = ResourceReader::new(xml, &opts, |_, _| Some(dtd.into()));
    let mut ok = true;
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            ok = false;
            break;
        }
    }
    assert!(ok, "external-subset document should validate");

    // Same document without a resolver: the external declarations are unavailable, so
    // validation fails (r is undeclared).
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = StringEventReader::from_str_with_options(xml, &opts);
    let mut errored = false;
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            errored = true;
            break;
        }
    }
    assert!(
        errored,
        "without a resolver the external subset is not loaded"
    );
}

#[test]
fn external_parameter_entity_declaration_requires_valid_name() {
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    let opts = ReaderOptions::default();
    let mut r = ResourceReader::new(xml, &opts, |_, _| {
        Some("<!ENTITY % 1bad \"\"><!ELEMENT r EMPTY>".into())
    });
    let mut kind = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            kind = Some(ErrorKind::from(&e));
            break;
        }
    }
    assert_eq!(kind, Some(ErrorKind::InvalidName));
}

#[test]
fn external_subset_accepts_conditional_sections_comments_and_pis() {
    let dtd = "<!-- dtd comment --><?pi data?>\
        <!ENTITY % all \"INCLUDE\">\
        <![ %all; [ <!ELEMENT r (a)> ]]>\
        <![ IGNORE [ <!ELEMENT r EMPTY> ]]>\
        <!ELEMENT a EMPTY>";
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r><a/></r>"#;
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = ResourceReader::new(xml, &opts, |_, _| Some(dtd.into()));
    let mut ok = true;
    while let Some(ev) = r.next_event() {
        if ev.is_err() {
            ok = false;
            break;
        }
    }
    assert!(ok, "external subset with conditionals should validate");
}

/// An attribute as reported by [`Ev::Start`]: its name, namespace, and value.
type EvAttribute = (String, Option<String>, String);

/// The root element's attributes when `<r/>` is read with `dtd` as its external subset, and the
/// system identifiers of every resource request in order.
fn root_attributes_and_requests(dtd: &'static str) -> (Vec<EvAttribute>, Vec<String>) {
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    let mut requests = Vec::new();
    let opts = ReaderOptions::default();
    let mut r = ResourceReader::new(xml, &opts, |_, system_id| {
        requests.push(system_id.to_owned());
        (system_id == "r.dtd").then(|| dtd.to_owned())
    });
    let mut root = None;
    while let Some(ev) = r.next_event() {
        if let Ev::Start { attrs, .. } = Ev::from(&ev.unwrap()) {
            root = Some(attrs);
        }
    }
    drop(r);
    (root.unwrap(), requests)
}

#[test]
fn external_subset_does_not_process_ignored_sections() {
    // §3.4 and §4.2: a declaration inside an IGNORE section does not bind the name first.
    let (attrs, _) = root_attributes_and_requests(
        "<!ENTITY % off \"IGNORE\"><![%off;[<!ENTITY % d '\"a\"'>]]>\
         <!ENTITY % d '\"b\"'><!ATTLIST r x CDATA %d;>",
    );
    assert_eq!(attrs, [("x".to_owned(), None, "b".to_owned())]);
    // Nothing inside an ignored section, nested sections included, is fetched or expanded.
    let (attrs, requests) = root_attributes_and_requests(
        "<![IGNORE[ <![INCLUDE[ <!ENTITY % d SYSTEM 'd.dtd'> ]]>\
         <!ENTITY % e SYSTEM 'e.dtd'> %e; ]]><!ATTLIST r x CDATA 'y'>",
    );
    assert_eq!(attrs, [("x".to_owned(), None, "y".to_owned())]);
    assert_eq!(requests, ["r.dtd"]);
}

#[test]
fn external_subset_keeps_parameter_references_in_attribute_literals() {
    // §4.4.1: a parameter-entity reference in an attribute value is not recognized.
    let (attrs, _) = root_attributes_and_requests(
        "<!ENTITY % x \"foo\"><!NOTATION n SYSTEM \"%x;>\"><!ATTLIST r a CDATA \"%x;\" b CDATA '>%x;'>",
    );
    assert_eq!(
        attrs,
        [
            ("a".to_owned(), None, "%x;".to_owned()),
            ("b".to_owned(), None, ">%x;".to_owned()),
        ]
    );
}

#[test]
fn external_subset_expands_nested_parameter_entities() {
    let dtd = "<!ENTITY % inner \"(a)\"><!ENTITY % outer \"%inner;\"><!ELEMENT r %outer;><!ELEMENT a EMPTY>";
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r><a/></r>"#;
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = ResourceReader::new(xml, &opts, |_, _| Some(dtd.into()));
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }
}

#[test]
fn malformed_content_models_are_rejected() {
    // Mixed content must end with ')*' when it lists names.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (#PCDATA|b)>]><a/>"),
        ErrorKind::MalformedDoctype
    );
    // A leading separator has no content particle.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (|b)>]><a/>"),
        ErrorKind::MalformedDoctype
    );
    // Choice groups need at least two members.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (b|)>]><a/>"),
        ErrorKind::MalformedDoctype
    );
    // Mixed separators inside a group.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (b,c|d)>]><a/>"),
        ErrorKind::MalformedDoctype
    );
    // Truncated content models report a malformed DOCTYPE at end of input.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (#PCDATA"),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (b"),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a ("),
        ErrorKind::MalformedDoctype
    );
    // Bogus token inside a content particle.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (b c)>]><a/>"),
        ErrorKind::MalformedDoctype
    );

    // Well-formed models and a notation declaration all parse.
    assert!(events("<!DOCTYPE a [<!ELEMENT a (#PCDATA)><!ELEMENT b (#PCDATA|c)*>]><a/>").is_ok());
    assert!(events("<!DOCTYPE a [<!ELEMENT a (b,c?,(d|e)+)*>]><a/>").is_ok());
    assert!(events(r#"<!DOCTYPE a [<!NOTATION n SYSTEM "n.dtd">]><a/>"#).is_ok());
    assert!(events(r#"<!DOCTYPE a [<!NOTATION n PUBLIC "pid">]><a/>"#).is_ok());
}

#[test]
fn parameter_entity_expands_declarations_in_internal_subset() {
    // A PE whose replacement text is a full element declaration, referenced in-subset.
    let xml = r#"<!DOCTYPE a [<!ENTITY % decls "<!ELEMENT a EMPTY>"> %decls; ]><a/>"#;
    assert!(events(xml).is_ok(), "PE-provided declarations should parse");
}

#[test]
fn truncated_attlist_and_element_declarations_are_rejected() {
    // Truncated attribute enumeration list.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ATTLIST a k (x"),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ATTLIST a k (x|"),
        ErrorKind::MalformedDoctype
    );
    // Truncated sequence content particle after a separator.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ELEMENT a (b,"),
        ErrorKind::MalformedDoctype
    );
    // Bogus separator token inside an enumeration.
    assert_eq!(
        err_kind("<!DOCTYPE a [<!ATTLIST a k (x y) #IMPLIED>]><a/>"),
        ErrorKind::MalformedDoctype
    );
}

fn validate_with_dtd(xml: &str, dtd: &'static str) -> Result<Vec<Ev>> {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = ResourceReader::new(xml, &opts, |_, _| Some(dtd.into()));
    let mut out = Vec::new();
    while let Some(ev) = r.next_event() {
        out.push(Ev::from(&ev?));
    }
    Ok(out)
}

#[test]
fn external_subset_accepts_notations_and_rejects_malformed_parameter_references() {
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    // A notation declaration in the external subset is accepted.
    assert!(validate_with_dtd(xml, "<!NOTATION n SYSTEM \"n.dtd\"><!ELEMENT r EMPTY>").is_ok());
    // A parameter-entity reference missing its ';' is malformed.
    assert!(validate_with_dtd(xml, "<!ENTITY % pe \"x\">%pe<!ELEMENT r EMPTY>").is_err());
    // An entity value containing an invalid parameter-entity reference is malformed.
    assert!(validate_with_dtd(xml, "<!ENTITY bad \"%1;\"><!ELEMENT r EMPTY>").is_err());
}

fn public_resource(public_id: Option<&str>, system_id: &str) -> String {
    match (public_id, system_id) {
        (None, "r.dtd") => r#"<!ENTITY % pe PUBLIC "pid" "pe.dtd">%pe;"#.into(),
        (Some("pid"), "pe.dtd") => "<!ELEMENT r EMPTY>".into(),
        other => panic!("unexpected resource request: {other:?}"),
    }
}

fn pair_resources(
    root: &'static str,
    pe: Option<&'static str>,
) -> impl FnMut(Option<&str>, &str) -> Option<String> {
    move |_, system_id| match system_id {
        "r.dtd" => Some(root.into()),
        "pe.dtd" => pe.map(str::to_string),
        _ => None,
    }
}

#[test]
fn external_parameter_entities_resolve_public_ids_and_report_errors() {
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#;
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let mut r = ResourceReader::new(xml, &opts, |public_id, system_id| {
        Some(public_resource(public_id, system_id))
    });
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }

    let mut opts_limited = opts;
    opts_limited = opts_limited.with_max_entity_depth(0);
    assert_eq!(
        err_kind_resolver(
            xml,
            opts_limited,
            "<!ENTITY % pe \"<!ELEMENT r EMPTY>\">%pe;"
        ),
        ErrorKind::EntityLimitExceeded
    );
    assert_eq!(
        err_kind_resolver(xml, opts, "\u{0}"),
        ErrorKind::WellFormedness
    );

    let mut r = ResourceReader::new(
        xml,
        &opts,
        pair_resources(
            r#"<!ENTITY % pe SYSTEM "pe.dtd">%pe;<!ELEMENT r EMPTY>"#,
            None,
        ),
    );
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }
    let mut r = ResourceReader::new(
        xml,
        &opts,
        pair_resources(
            r#"<!ENTITY % pe SYSTEM "pe.dtd">%pe;<!ELEMENT r EMPTY>"#,
            Some("\u{0}"),
        ),
    );
    let mut kind = None;
    while let Some(ev) = r.next_event() {
        if let Err(e) = ev {
            kind = Some(ErrorKind::from(&e));
            break;
        }
    }
    assert_eq!(kind, Some(ErrorKind::WellFormedness));
    let mut r = ResourceReader::new(
        xml,
        &opts,
        pair_resources(
            r#"<!ENTITY   %   spaced   "<!ELEMENT r EMPTY>">%spaced;"#,
            None,
        ),
    );
    while let Some(ev) = r.next_event() {
        ev.unwrap();
    }
    assert_eq!(
        err_kind_resolver(xml, opts, r#"<!ENTITY % pe "unterminated"#),
        ErrorKind::UnexpectedEof
    );
    assert_eq!(
        err_kind_resolver(xml, opts, r#"<!ENTITY e "unterminated"#),
        ErrorKind::WellFormedness
    );

    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#;
    let mut r = ResourceReader::new(
        xml,
        &opts,
        pair_resources(
            r#"<!ENTITY % pe SYSTEM "pe.dtd"><!ENTITY e "%pe;"><!ELEMENT r (#PCDATA)>"#,
            Some("ok"),
        ),
    );
    let mut text = String::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::Text(t) = ev.unwrap().kind() {
            text.push_str(t);
        }
    }
    assert_eq!(text, "ok");
}

#[test]
fn content_model_depth_and_attribute_character_references_are_checked() {
    let mut opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    opts = opts.with_max_depth(1);
    assert_eq!(
        err_kind_opts(
            "<!DOCTYPE r [<!ELEMENT r ((a))><!ELEMENT a EMPTY>]><r><a/></r>",
            opts
        ),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(
        err_kind_opts(
            "<!DOCTYPE r [<!ELEMENT r (a|)>]><r/>",
            ReaderOptions::default().with_dtd(DtdPolicy::Validate),
        ),
        ErrorKind::MalformedDoctype
    );
    assert_eq!(err_kind("<r a='&#0;'/>"), ErrorKind::InvalidEntityReference);
    assert_eq!(
        err_kind("<r a='&#x110000;'/>"),
        ErrorKind::InvalidEntityReference
    );
}

#[test]
fn internal_declarations_and_unresolved_external_subset_are_well_formed() {
    // An internal general entity is declared and expanded; a defaulted attribute is supplied.
    assert_eq!(
        exemel(r#"<!DOCTYPE a [<!ENTITY e "x">]><a>&e;</a>"#),
        Ok(())
    );
    assert_eq!(
        exemel(r#"<!DOCTYPE a [<!ATTLIST a x CDATA "def">]><a/>"#),
        Ok(())
    );
    // An unresolved external DTD reference leaves the document well-formed (it is simply not
    // fetched); validation is a separate, opt-in concern.
    assert_eq!(exemel(r#"<!DOCTYPE a SYSTEM "ext.dtd"><a/>"#), Ok(()));
}

/// What reading a document reports: the root's attributes, the text in the root, and the system
/// identifiers of the resources requested besides the external subset `r.dtd`; or the kind of
/// the first error.
#[derive(Debug, PartialEq)]
enum DtdOutcome {
    Read(Vec<EvAttribute>, String, Vec<String>),
    Failed(ErrorKind),
}

/// Read `xml` with `subset` as the text of `r.dtd`. The parameter entity `m.ent` declares `%a;`,
/// which defaults `x` to "m", and `std.mod` defaults `x` to "std".
fn read_with_subset(xml: &str, subset: Option<&str>) -> DtdOutcome {
    let mut requests = Vec::new();
    let opts = ReaderOptions::default();
    let mut r = ResourceReader::new(xml, &opts, |_, system_id| {
        if system_id == "r.dtd" {
            return subset.map(str::to_owned);
        }
        requests.push(system_id.to_owned());
        match system_id {
            "m.ent" => Some(r#"<!ENTITY % a '<!ATTLIST r x CDATA "m">'>"#.to_owned()),
            "std.mod" => Some(r#"<!ATTLIST r x CDATA "std">"#.to_owned()),
            _ => None,
        }
    });
    let mut root = None;
    let mut text = String::new();
    while let Some(ev) = r.next_event() {
        match ev.as_ref().map(Ev::from) {
            Err(e) => return DtdOutcome::Failed(ErrorKind::from(e)),
            Ok(Ev::Start { attrs, .. }) => {
                root.get_or_insert(attrs);
            }
            Ok(Ev::Text(t)) => text.push_str(&t),
            Ok(_) => {}
        }
    }
    drop(r);
    DtdOutcome::Read(root.unwrap_or_default(), text, requests)
}

fn read(attrs: &[(&str, &str)], text: &str, requests: &[&str]) -> DtdOutcome {
    DtdOutcome::Read(
        attrs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), None, (*value).to_owned()))
            .collect(),
        text.to_owned(),
        requests.iter().map(|s| (*s).to_owned()).collect(),
    )
}

#[test]
fn internal_and_external_subsets_agree_on_the_same_declarations() {
    const V11: &str = r#"<?xml version="1.1"?>"#;
    let cases = [
        (
            "unterminated reference in a parameter entity value",
            "",
            "<!ENTITY % p '&amp'>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "unterminated reference in a general entity value",
            "",
            "<!ENTITY e '&amp'>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "malformed character reference in a parameter entity value",
            "",
            "<!ENTITY % p '&#xZZ;'>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "default attribute",
            "",
            "<!ATTLIST r x CDATA 'd'>",
            "<r/>",
            read(&[("x", "d")], "", &[]),
        ),
        (
            "duplicate attribute declaration",
            "",
            "<!ATTLIST r x CDATA 'first'><!ATTLIST r x CDATA 'second'>",
            "<r/>",
            read(&[("x", "first")], "", &[]),
        ),
        (
            "duplicate general entity",
            "",
            "<!ENTITY e 'first'><!ENTITY e 'second'>",
            "<r>&e;</r>",
            read(&[], "first", &[]),
        ),
        (
            "duplicate parameter entity",
            "",
            r#"<!ENTITY % p '<!ATTLIST r x CDATA "first">'><!ENTITY % p '<!ATTLIST r x CDATA "second">'>%p;"#,
            "<r/>",
            read(&[("x", "first")], "", &[]),
        ),
        (
            "unreferenced external parameter entity",
            "",
            r#"<!ENTITY % m SYSTEM "m.ent"><!ENTITY % a '<!ATTLIST r x CDATA "dtd">'>%a;"#,
            "<r/>",
            read(&[("x", "dtd")], "", &[]),
        ),
        (
            "ignored external redeclaration",
            "",
            r#"<!ENTITY % m 'x'><!ENTITY % m SYSTEM "std.mod">"#,
            "<r/>",
            read(&[], "", &[]),
        ),
        (
            "internal redeclaration of an external parameter entity",
            "",
            r#"<!ENTITY % m SYSTEM "m.ent"><!ENTITY % m '<!ATTLIST r x CDATA "dtd">'>%m;%a;"#,
            "<r/>",
            read(&[("x", "m")], "", &["m.ent"]),
        ),
        (
            "referenced external parameter entity",
            "",
            r#"<!ENTITY % m SYSTEM "m.ent">%m;%a;"#,
            "<r/>",
            read(&[("x", "m")], "", &["m.ent"]),
        ),
        (
            "attribute literal from parameter entity text",
            "",
            r#"<!ENTITY % y 'Z'><!ENTITY % d '<!ATTLIST r a CDATA "&#37;y;">'>%d;"#,
            "<r/>",
            read(&[("a", "%y;")], "", &[]),
        ),
        (
            "XML 1.1 reference to U+0001 in an attribute default",
            V11,
            r#"<!ENTITY % d '<!ATTLIST r x CDATA "&#x1;">'>%d;"#,
            "<r/>",
            read(&[("x", "\u{1}")], "", &[]),
        ),
        (
            "XML 1.1 references to U+0001 and U+0002 in a comment",
            V11,
            "<!ENTITY % c '<!-- &#x1;&#x2; -->'>%c;",
            "<r/>",
            read(&[], "", &[]),
        ),
        (
            "no whitespace after SYSTEM",
            "",
            r#"<!ENTITY % e SYSTEM"e.ent">"#,
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "NDATA on a parameter entity",
            "",
            r#"<!ENTITY % e SYSTEM "e.ent" NDATA n>"#,
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "text after the entity value",
            "",
            "<!ENTITY % a 'x' junk>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "no whitespace before the entity value",
            "",
            "<!ENTITY % a'x'>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "unclosed parameter entity declaration",
            "",
            "<!ENTITY % a 'x'",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
        (
            "public identifier with a character outside PubidChar",
            "",
            "<!ENTITY % p PUBLIC 'x\u{202E}y' 'p.ent'>",
            "<r/>",
            DtdOutcome::Failed(ErrorKind::MalformedDoctype),
        ),
    ];
    let mut mismatches = Vec::new();
    for (label, prolog, dtd, body, expected) in cases {
        let internal = read_with_subset(&format!("{prolog}<!DOCTYPE r [{dtd}]>{body}"), None);
        let external = read_with_subset(
            &format!(r#"{prolog}<!DOCTYPE r SYSTEM "r.dtd">{body}"#),
            Some(dtd),
        );
        if internal != expected || external != expected {
            mismatches.push(format!(
                "{label}: expected {expected:?}, internal {internal:?}, external {external:?}"
            ));
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:#?}");
}

#[test]
fn parameter_entity_text_follows_the_ignore_and_literal_rules_of_the_markup() {
    let external = |dtd| read_with_subset(r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#, Some(dtd));
    // The IGNORE section that a parameter entity opens ignores the declaration it holds.
    assert_eq!(
        external(
            r#"<!ENTITY % s 'IGNORE[<!ENTITY &#37; a "x">]]>'><![%s;<!ENTITY % a '<!ATTLIST r x CDATA "kept">'>%a;"#
        ),
        read(&[("x", "kept")], "", &[]),
    );
    // A parameter-entity reference in an attribute literal from parameter-entity text is kept.
    assert_eq!(
        external(r#"<!ENTITY % y 'Z'><!ENTITY % atts 'a CDATA "&#37;y;"'><!ATTLIST r %atts;>"#),
        read(&[("a", "%y;")], "", &[]),
    );
}

#[test]
fn external_dtd_and_parameter_entities_normalize_line_endings() {
    // XML 1.0/1.1 §2.11 end-of-line normalization applies to external DTD subsets and
    // external parameter entities (both markup and literal values).
    let xml10 = r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#;
    let opts = ReaderOptions::default();
    let mut r = ResourceReader::new(xml10, &opts, |_, system_id| {
        match system_id {
        "r.dtd" => Some(
            "<!ENTITY % pe SYSTEM \"pe.ent\">\r\n<!ENTITY e \"a\r\nb\rc%pe;\">\r\n<!ATTLIST r k CDATA \"p\r\nq\">\r\n"
                .into(),
        ),
        "pe.ent" => Some("d\r\ne\rf".into()),
        _ => None,
    }
    });
    let mut text = String::new();
    let mut attr = None;
    while let Some(ev) = r.next_event() {
        match ev.unwrap().kind() {
            XmlEvent::StartElement { attributes, .. } => {
                attr = attributes
                    .iter()
                    .find(|a| a.name.local == "k")
                    .map(|a| a.value.to_owned());
            }
            XmlEvent::Text(t) => text.push_str(t),
            _ => {}
        }
    }
    assert_eq!(text, "a\nb\ncd\ne\nf");
    assert_eq!(attr.as_deref(), Some("p q"));

    // XML 1.1 external DTD subset and external PE normalize NEL (U+0085), CR+NEL, and LSEP (U+2028).
    let xml11 = "<?xml version=\"1.1\"?><!DOCTYPE r SYSTEM \"r.dtd\"><r>&e;</r>";
    let mut r = ResourceReader::new(xml11, &opts, |_, system_id| {
        match system_id {
        "r.dtd" => Some(
            "<?xml version=\"1.1\" encoding=\"utf-8\"?><!ENTITY % pe SYSTEM \"pe.ent\">\u{85}<!ENTITY e \"x\u{85}y\r\u{85}z\u{2028}%pe;\">\u{2028}"
                .into(),
        ),
        "pe.ent" => Some("<?xml version=\"1.1\" encoding=\"utf-8\"?>1\u{85}2\r\u{85}3\u{2028}4".into()),
        _ => None,
    }
    });
    let mut text11 = String::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::Text(t) = ev.unwrap().kind() {
            text11.push_str(t);
        }
    }
    assert_eq!(text11, "x\ny\nz\n1\n2\n3\n4");
}

#[test]
fn a_parameter_entity_in_a_parameter_entity_value_declares_nothing() {
    let subset = r#"<!ENTITY % decl "<!ENTITY &#37; z 'zz'>"><!ENTITY % v "%decl;"><!ENTITY % z '<!ATTLIST r x CDATA "outer">'>%z;"#;
    assert_eq!(
        read_with_subset(r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#, Some(subset)),
        read(&[("x", "outer")], "", &[]),
    );
}

#[test]
fn malformed_parameter_entity_declarations_in_external_entity_text_are_rejected() {
    for decl in [
        r#"<!ENTITY % e SYSTEM"e.ent">"#,
        r#"<!ENTITY % e SYSTEM "e.ent" NDATA n>"#,
        "<!ENTITY % a 'x' junk>",
        "<!ENTITY % a'x'>",
        "<!ENTITY % a 'x'",
    ] {
        let kind = err_kind_resolver(
            r#"<!DOCTYPE r [<!ENTITY % p SYSTEM "p.ent">%p;]><r/>"#,
            ReaderOptions::default(),
            decl,
        );
        assert_eq!(kind, ErrorKind::MalformedDoctype, "{decl}");
    }
}

#[test]
fn dtd_processing_instructions_come_before_the_doctype_only_when_requested() {
    const XML: &str = "<!DOCTYPE r [<?a one?><!ENTITY % pe '<?b two?>'>%pe;<!--x--><?c?>]>\
        <?after x?><r/>";
    let pi = |target: &str, data: &str| Ev::Pi(target.into(), data.into());
    let read = |options| crate::support::events::read_all(XML, options).unwrap();
    let without = read(ReaderOptions::default());
    assert_eq!(
        without[..3],
        [Ev::StartDoc, Ev::Doctype("r".into()), pi("after", "x")]
    );
    let with = read(ReaderOptions::default().with_dtd_processing_instructions(true));
    assert_eq!(
        with[..4],
        [Ev::StartDoc, pi("a", "one"), pi("b", "two"), pi("c", "")]
    );
    assert_eq!(with[4..], without[1..]);
}

#[test]
fn dtd_processing_instructions_survive_chunk_retries_and_resource_requests() {
    use exemel::model::EventKind;
    use exemel::stream::{ByteReader, ReaderItem, ReaderItems};

    const XML: &str = "<!DOCTYPE r SYSTEM 'main.dtd' [<!ENTITY % part SYSTEM 'part.dtd'>\
        <?inner i?>%part;]><r/>";
    fn drain<B: AsRef<[u8]>>(
        items: &mut ReaderItems<'_, B>,
        seen: &mut Vec<(String, Option<String>)>,
    ) {
        while let Some(item) = items.next_item() {
            let name = match item.unwrap() {
                ReaderItem::Event(event) => match event.kind() {
                    EventKind::ProcessingInstruction { target, .. } => (*target).to_owned(),
                    EventKind::Doctype(info) => format!("doctype {}", info.name),
                    _ => continue,
                },
                ReaderItem::Resource(request) => {
                    match request.system_id() {
                        "main.dtd" => request.provide("<?outer o?><!ELEMENT r EMPTY>"),
                        "part.dtd" => request.provide("<?part p?>"),
                        other => panic!("unexpected resource {other}"),
                    }
                    continue;
                }
            };
            let origin = items
                .event_origin()
                .map(|origin| origin.base_uri().to_owned());
            seen.push((name, origin));
        }
    }

    let options = ReaderOptions::default().with_dtd_processing_instructions(true);
    let expected = [
        ("inner".to_owned(), None),
        ("part".to_owned(), Some("part.dtd".to_owned())),
        ("outer".to_owned(), Some("main.dtd".to_owned())),
        ("doctype r".to_owned(), None),
    ];
    for chunk in [1, 7, XML.len()] {
        let mut reader = ByteReader::with_resource_requests(&options);
        let mut seen = Vec::new();
        for bytes in XML.as_bytes().chunks(chunk) {
            drain(&mut reader.push(bytes).unwrap(), &mut seen);
        }
        drain(&mut reader.finish().unwrap(), &mut seen);
        assert_eq!(seen, expected, "chunk size {chunk}");
    }
}

#[test]
fn dtd_processing_instruction_origins_resolve_against_the_document_uri() {
    use exemel::stream::adapters::EventReader;

    let options = ReaderOptions::default().with_dtd_processing_instructions(true);
    let mut reader =
        StringEventReader::from_str_with_options("<!DOCTYPE r SYSTEM 'main.dtd'><r/>", &options)
            .with_base_uri("https://example.test/docs/root.xml");
    let mut origins = Vec::new();
    while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
        request.provide("<?outer o?>");
        Ok(())
    }) {
        let is_pi = matches!(
            event.unwrap().kind(),
            XmlEvent::ProcessingInstruction { .. }
        );
        if is_pi {
            origins.push(
                reader
                    .event_origin()
                    .map(|origin| origin.base_uri().to_owned()),
            );
        }
    }
    assert_eq!(
        origins,
        [Some("https://example.test/docs/main.dtd".to_owned())]
    );
}

#[test]
fn dtd_processing_instructions_from_nested_parameter_entities_report_their_entity() {
    use exemel::stream::adapters::EventReader;

    let options = ReaderOptions::default().with_dtd_processing_instructions(true);
    let mut reader =
        StringEventReader::from_str_with_options("<!DOCTYPE r SYSTEM 'a.dtd'><r/>", &options)
            .with_base_uri("https://ex.test/doc.xml");
    let mut origins = Vec::new();
    while let Some(event) = reader.next_event_with_resources(None, &mut |request| {
        match request.system_id() {
            "https://ex.test/a.dtd" => request
                .provide("<?pi from-a?><!ENTITY % inner SYSTEM 'sub/b.ent'> %inner;<?pi after?>"),
            "https://ex.test/sub/b.ent" => request.provide("<?pi from-b?>"),
            other => panic!("unexpected resource {other}"),
        }
        Ok(())
    }) {
        let data = match event.unwrap().kind() {
            XmlEvent::ProcessingInstruction { data, .. } => data.to_owned(),
            _ => continue,
        };
        let origin = reader
            .event_origin()
            .map(|origin| origin.base_uri().to_owned());
        origins.push((data, origin));
    }
    let origin = |data: &str, uri: &str| (data.to_owned(), Some(uri.to_owned()));
    assert_eq!(
        origins,
        [
            origin("from-a", "https://ex.test/a.dtd"),
            origin("from-b", "https://ex.test/sub/b.ent"),
            origin("after", "https://ex.test/a.dtd"),
        ]
    );
}

#[test]
fn external_parameter_entity_text_must_have_a_terminated_text_declaration_and_legal_characters() {
    const IN_MARKUP: &str = r#"<!ENTITY % pe SYSTEM "pe.dtd">%pe;"#;
    const IN_VALUE: &str = r#"<!ENTITY % pe SYSTEM "pe.dtd"><!ENTITY e "%pe;">"#;
    const UNTERMINATED: &str = "<?xml version='1.0'";
    let opts = ReaderOptions::default();
    let cases = [
        (
            r#"<!DOCTYPE r [<!ENTITY % p SYSTEM "pe.dtd">%p;]><r/>"#,
            IN_VALUE,
            UNTERMINATED,
            ErrorKind::MalformedDoctype,
            "unterminated text declaration",
        ),
        (
            r#"<!DOCTYPE r SYSTEM "r.dtd"><r/>"#,
            IN_MARKUP,
            UNTERMINATED,
            ErrorKind::MalformedDoctype,
            "unterminated text declaration",
        ),
        (
            r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#,
            IN_VALUE,
            UNTERMINATED,
            ErrorKind::WellFormedness,
            "unterminated text declaration",
        ),
        (
            r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#,
            IN_VALUE,
            "a\u{1}",
            ErrorKind::WellFormedness,
            "illegal character in external parameter entity",
        ),
    ];
    for (xml, root, pe, kind, context) in cases {
        let mut r = ResourceReader::new(xml, &opts, pair_resources(root, Some(pe)));
        let error = loop {
            match r.next_event() {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error,
                None => panic!("expected an error for {xml:?} with {pe:?}"),
            }
        };
        assert_eq!(ErrorKind::from(&error), kind, "{xml} {root} {pe:?}");
        assert_eq!(error.context(), Some(context), "{xml} {root} {pe:?}");
    }
}

#[test]
fn oversized_attribute_default_and_invalid_pe_refs_in_entity_values_fail() {
    let tight_text = ReaderOptions::default().with_max_text_len(4);
    assert_eq!(
        err_kind_opts(
            r#"<!DOCTYPE r [<!ATTLIST r a CDATA "12345">]><r/>"#,
            tight_text,
        ),
        ErrorKind::ResourceLimit
    );

    // Parameter-entity expansion inside an entity literal leaves overlong or syntactically
    // invalid `%...` sequences from nested external PE text verbatim instead of expanding them.
    let xml = r#"<!DOCTYPE r SYSTEM "r.dtd"><r>&e;</r>"#;
    let tight_name = ReaderOptions::default().with_max_name_len(4);
    let mut r = ResourceReader::new(
        xml,
        &tight_name,
        pair_resources(
            r#"<!ENTITY % pe SYSTEM "pe.dtd"><!ENTITY e "%pe;"><!ELEMENT r (#PCDATA)>"#,
            Some("%toolongname; %ab!c;"),
        ),
    );
    let mut text = String::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::Text(t) = ev.unwrap().kind() {
            text.push_str(t);
        }
    }
    assert_eq!(text, "%toolongname; %ab!c;");
}

#[test]
fn attlist_names_with_two_colons_are_invalid_under_namespaces() {
    for subset in [
        "<!ATTLIST a:b:c x CDATA #IMPLIED>",
        "<!ATTLIST r a:b:c CDATA #IMPLIED>",
    ] {
        let xml = format!("<!DOCTYPE r [{subset}]><r/>");
        assert_eq!(err_kind(&xml), ErrorKind::InvalidName, "{subset}");
        let opts = ReaderOptions::default().with_namespaces(false);
        let mut r = StringEventReader::from_str_with_options(&xml, &opts);
        while let Some(event) = r.next_event() {
            event.unwrap();
        }
    }
}

#[test]
fn literals_and_ignore_keywords_may_end_after_the_parameter_entity_that_opens_them() {
    let (attrs, _) =
        root_attributes_and_requests(r#"<!ENTITY % open "'x"><!ATTLIST r a CDATA %open;y'>"#);
    assert_eq!(attrs, [("a".to_owned(), None, "x y".to_owned())]);
    let (attrs, _) = root_attributes_and_requests(
        r#"<!ENTITY % s 'IGNORE['><![%s;<!ATTLIST r x CDATA "ignored">]]><!ATTLIST r y CDATA "kept">"#,
    );
    assert_eq!(attrs, [("y".to_owned(), None, "kept".to_owned())]);
}

#[test]
fn attlist_oversized_expanded_default_and_indexed_cdata_fast_paths() {
    use core::fmt::Write as _;

    // Literal ATTLIST default exceeding `max_text_len` marks the table oversized in the DTD
    // parser and rejects injection when the element omits the attribute.
    let oversized_xml = r#"<!DOCTYPE r [<!ATTLIST r a CDATA "1234567890">]><r/>"#;
    let tight = ReaderOptions::default()
        .with_dtd(DtdPolicy::Parse)
        .with_max_text_len(8);
    let mut reader = StringEventReader::from_str_with_options(oversized_xml, &tight);
    let mut saw_limit = false;
    while let Some(ev) = reader.next_event() {
        if let Err(err) = ev {
            assert!(err.to_string().contains("limit"), "{err:?}");
            saw_limit = true;
            break;
        }
    }
    assert!(saw_limit);

    let parse_dtd = ReaderOptions::default().with_dtd(DtdPolicy::Parse);

    // Indexed ATTLIST table (>16 entries) where `<r>` has only CDATA attributes (while another
    // element has a tokenized attribute so the direct-defaults shortcut is bypassed) skips
    // tokenized collapsing via `entry.tokenized.is_empty()`.
    let mut cdata_decls = String::from("<!ATTLIST other z NMTOKEN #IMPLIED>");
    for i in 0..18 {
        let _ = write!(cdata_decls, "<!ATTLIST r a{i} CDATA #IMPLIED>");
    }
    let cdata_xml = format!(r#"<!DOCTYPE r [{cdata_decls}]><r a0="  kept  "><u x="&amp;"/></r>"#);
    let mut cdata_reader = StringEventReader::from_str_with_options(&cdata_xml, &parse_dtd);
    let mut saw_a0 = false;
    let mut saw_u = false;
    while let Some(ev) = cdata_reader.next_event() {
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev.unwrap().kind()
        {
            if name.local == "r" {
                assert_eq!(attributes.get(None, "a0"), Some("  kept  "));
                saw_a0 = true;
            } else if name.local == "u" {
                assert_eq!(attributes.get(None, "x"), Some("&"));
                saw_u = true;
            }
        }
    }
    assert!(saw_a0 && saw_u);

    // Indexed ATTLIST table with >16 tokenized declarations plus a CDATA declaration and an
    // undeclared attribute preserves whitespace on CDATA/undeclared attributes while collapsing
    // tokenized ones.
    let mut mixed_decls = String::new();
    for i in 0..17 {
        let _ = write!(mixed_decls, "<!ATTLIST r t{i} NMTOKEN #IMPLIED>");
    }
    mixed_decls.push_str("<!ATTLIST r raw CDATA #IMPLIED>");
    let mixed_xml = format!(
        r#"<!DOCTYPE r [{mixed_decls}]><r undeclared="  x  " raw="  keep  " t0="  ok  "/>"#
    );
    let mut mixed_reader = StringEventReader::from_str_with_options(&mixed_xml, &parse_dtd);
    let mut saw_mixed = false;
    while let Some(ev) = mixed_reader.next_event() {
        if let XmlEvent::StartElement { attributes, .. } = ev.unwrap().kind() {
            assert_eq!(attributes.get(None, "undeclared"), Some("  x  "));
            assert_eq!(attributes.get(None, "raw"), Some("  keep  "));
            assert_eq!(attributes.get(None, "t0"), Some("ok"));
            saw_mixed = true;
        }
    }
    assert!(saw_mixed);
}
