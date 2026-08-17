//! Namespace declaration, scoping, and prefix resolution.
#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

use crate::support::error_kind::ErrorKind;
use crate::support::events::{Ev, display_name, err_kind, events, exemel};
use exemel::model::EventKind as XmlEvent;
use exemel::stream::adapters::StringEventReader;

#[test]
fn prefixed_names_resolve_and_unprefixed_attributes_stay_unqualified() {
    let xml = r#"<r xmlns="urn:d" xmlns:p="urn:p"><p:x a="1" p:b="2"/></r>"#;
    let mut r = StringEventReader::from_str(xml);
    let mut ns_of_x = None;
    let mut attrs = Vec::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::StartElement {
            name, attributes, ..
        } = ev.unwrap().kind()
            && display_name(name) == "p:x"
        {
            ns_of_x = name.namespace.map(str::to_owned);
            for a in attributes {
                attrs.push((display_name(a.name), a.name.namespace.map(str::to_owned)));
            }
        }
    }
    assert_eq!(ns_of_x.as_deref(), Some("urn:p"));
    // Unprefixed attribute has NO namespace even with a default ns in scope.
    assert_eq!(attrs[0], ("a".into(), None));
    assert_eq!(attrs[1], ("p:b".into(), Some("urn:p".into())));
}

#[test]
fn default_namespace_applies_to_elements() {
    let xml = r#"<r xmlns="urn:d"><c/><c a="1"/><c a="1" b="2"/><c a="1" b="2" c="3"/><c a="1" b="2" c="3"/></r>"#;
    let mut r = StringEventReader::from_str(xml);
    let mut namespaces = Vec::new();
    while let Some(ev) = r.next_event() {
        if let XmlEvent::StartElement { name, .. } = ev.unwrap().kind() {
            namespaces.push(name.namespace.map(str::to_owned));
        }
    }
    assert_eq!(namespaces, vec![Some("urn:d".to_owned()); 6]);
}

#[test]
fn xml_prefix_is_bound_and_xmlns_misuse_is_rejected() {
    // xml: prefix is predefined.
    let mut r = StringEventReader::from_str(r#"<a xml:lang="en"/>"#);
    let mut ok = false;
    while let Some(ev) = r.next_event() {
        if let XmlEvent::StartElement { attributes, .. } = ev.unwrap().kind() {
            let a = attributes.iter().next().unwrap();
            if a.name.namespace == Some("http://www.w3.org/XML/1998/namespace") {
                ok = true;
            }
        }
    }
    assert!(ok);
    // default-namespace undeclaration.
    assert!(events(r#"<a xmlns="urn:d"><b xmlns=""><c/></b></a>"#).is_ok());
    // The reserved `xmlns` prefix must not be used as an element name prefix
    // (Namespaces in XML §3: "Element names MUST NOT have the prefix xmlns").
    assert!(events(r#"<a xmlns:b="u"><xmlns:c/></a>"#).is_err());
    // Duplicate namespace declarations violate attribute uniqueness (WFC).
    assert!(events(r#"<a xmlns:p="u" xmlns:p="v"/>"#).is_err());
    assert!(events(r#"<a xmlns="u" xmlns="v"/>"#).is_err());
}

#[test]
fn malformed_empty_tag_and_empty_prefix_binding_are_rejected() {
    // `/` not followed by `>`.
    assert_eq!(err_kind("<a /x>"), ErrorKind::MalformedTag);
    // empty-element tag with a namespace scope to pop.
    assert!(events(r#"<a xmlns:p="u"/>"#).is_ok());
    // empty namespace name for a prefix is a well-formedness error.
    assert_eq!(err_kind(r#"<a xmlns:p=""/>"#), ErrorKind::WellFormedness);
}

#[test]
fn xml11_allows_undeclaring_a_prefix_that_xml10_rejects() {
    // Namespaces in XML 1.1 §5 adds *prefix* undeclaration: `xmlns:p=""` removes the binding for
    // `p` rather than binding it to the empty namespace name. Namespaces 1.0 has no such thing and
    // an empty value for a prefixed `xmlns:` attribute is an error there, so this is a
    // version-conditional branch and both sides of it need pinning -- the 1.0 rejection is covered
    // by `malformed_empty_tag_and_empty_prefix_binding_are_rejected`, and this is the 1.1 acceptance.
    assert!(events(r#"<?xml version="1.1"?><a xmlns:p=""/>"#).is_ok());
    assert_eq!(err_kind(r#"<a xmlns:p=""/>"#), ErrorKind::WellFormedness);

    // The undeclaration is scoped like any other binding: `p` is bound on `r`, undeclared on `d`,
    // and the outer binding is still in force for `p:c`.
    assert!(
        events(r#"<?xml version="1.1"?><r xmlns:p="urn:x"><p:c/><d xmlns:p=""><e/></d></r>"#)
            .is_ok()
    );

    // Using the prefix after it has been undeclared is what the feature exists to make an error;
    // if the undeclaration were silently ignored, this would wrongly resolve to `urn:x`.
    assert_eq!(
        err_kind(r#"<?xml version="1.1"?><r xmlns:p="urn:x"><d xmlns:p=""><p:e/></d></r>"#),
        ErrorKind::UndeclaredPrefix
    );
}

#[test]
fn prefix_resolution_scans_past_nonmatching_bindings() {
    // Resolving `a` must skip the more-recently-declared `b` binding.
    assert!(events(r#"<r xmlns:a="ua" xmlns:b="ub"><a:x/></r>"#).is_ok());
}

#[test]
fn scoped_redeclarations_are_allowed_and_reserved_prefixes_are_enforced() {
    // Default-namespace undeclaration (`xmlns=""`) and prefix redefinition in a descendant scope are
    // both well-formed.
    assert_eq!(exemel(r#"<a xmlns="urn:x"><b xmlns=""/></a>"#), Ok(()));
    assert_eq!(
        exemel(r#"<a xmlns:p="urn:1"><p:x xmlns:p="urn:2"/></a>"#),
        Ok(())
    );
    // The `xml` prefix is implicitly bound and needs no declaration.
    assert_eq!(exemel(r#"<a xml:lang="en"/>"#), Ok(()));
    // An undeclared prefix is a namespace well-formedness error.
    assert_eq!(exemel("<p:a/>"), Err(ErrorKind::UndeclaredPrefix));
    // The reserved `xmlns` prefix must not be (re)declared, and `xml` must not be bound to any URI
    // other than the XML namespace.
    assert_eq!(
        exemel(r#"<a xmlns:xmlns="urn:x"/>"#),
        Err(ErrorKind::WellFormedness)
    );
    assert_eq!(
        exemel(r#"<a xmlns:xml="urn:wrong"/>"#),
        Err(ErrorKind::WellFormedness)
    );
}

#[test]
fn a_tokenized_namespace_declaration_binds_its_collapsed_value() {
    for value in ["urn:p", "  urn:p  "] {
        let xml = format!(
            r#"<!DOCTYPE r [<!ATTLIST r xmlns:p NMTOKEN #IMPLIED>]><r xmlns:p="{value}"><p:c/></r>"#
        );
        let evs = events(&xml).unwrap();
        assert!(
            evs.contains(&Ev::Start {
                name: "p:c".into(),
                ns: Some("urn:p".into()),
                attrs: Vec::new(),
                empty: true,
            }),
            "{value:?}: {evs:?}"
        );
    }
}
