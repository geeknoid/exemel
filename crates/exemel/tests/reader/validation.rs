//! DTD validity checking under `DtdPolicy::Validate`.
#![expect(clippy::assertions_on_result_states, reason = "test code")]

use crate::resource_reader::ResourceReader;
use crate::support::error_kind::ErrorKind;
use crate::support::events::{err_kind_opts, events, read_all, validate};
use exemel::stream::{DtdPolicy, ReaderOptions};

#[test]
fn resource_fixture_decodes_utf16_bytes_before_validating_external_declarations() {
    let options = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    for (value, valid) in [("é", true), ("wrong", false)] {
        let xml = format!(
            "<?xml version='1.0' encoding='UTF-16'?><!DOCTYPE r SYSTEM 'r.dtd'><r a='{value}'/>"
        );
        let bytes: Vec<_> = [0xff, 0xfe]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let mut requests = 0;
        let result = ResourceReader::validate_bytes(&bytes, &options, |_, system_id| {
            requests += 1;
            assert_eq!(system_id, "r.dtd");
            Some("<!ELEMENT r EMPTY><!ATTLIST r a (é) #REQUIRED>".into())
        });
        assert_eq!(result.is_ok(), valid);
        assert_eq!(requests, 1);
    }
}

#[test]
fn ndata_notation_must_be_declared() {
    // Notation Declared VC (§4.7): an NDATA entity's notation must be declared (W3C inv-dtd02).
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ENTITY e SYSTEM 'x' NDATA undecl>]><r/>")
            .is_err()
    );
    // With the notation declared (even after the entity), it is valid.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ENTITY e SYSTEM 'x' NDATA n><!NOTATION n SYSTEM 's'>]><r/>").is_ok());
}

#[test]
fn idrefs_must_be_nonempty_and_valid() {
    // Production [6]: IDREFS ::= IDREF (S IDREF)* — an empty IDREFS value is invalid (W3C o-p06fail1).
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r refs IDREFS #REQUIRED>]><r refs=''/>")
            .is_err()
    );
    // An IDREF/IDREFS token must be a valid Name.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a IDREF #IMPLIED>]><r a='1bad'/>")
            .is_err()
    );
    // A non-empty IDREFS whose tokens all resolve is valid.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r (c)><!ELEMENT c EMPTY><!ATTLIST c id ID #IMPLIED><!ATTLIST r refs IDREFS #IMPLIED>]><r refs='x'><c id='x'/></r>").is_ok());
}

#[test]
fn standalone_document_rejects_whitespace_in_external_element_content() {
    // Standalone VC (§2.9): white space directly within element content whose element type is
    // declared in the external subset must not appear in a standalone=yes document (W3C
    // inv-not-sa01, ibm-invalid-P32-ibm32i04).
    let ext = "<!ELEMENT r (c)>\n<!ELEMENT c EMPTY>";
    let run = |xml: &str| {
        let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        let mut r = ResourceReader::new(xml, &opts, |_, _| Some(ext.into()));
        let mut ok = true;
        while let Some(ev) = r.next_event() {
            if ev.is_err() {
                ok = false;
                break;
            }
        }
        ok
    };
    // White space between the start tag and the child, in externally-declared element content.
    assert!(!run(
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r>\n  <c/></r>"
    ));
    // No white space -> valid.
    assert!(run(
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r><c/></r>"
    ));
    // The same white space is fine when the document is not standalone.
    assert!(run(
        "<?xml version='1.0' standalone='no'?><!DOCTYPE r SYSTEM 'ext.dtd'><r>\n  <c/></r>"
    ));
    // ... and fine when the element type is declared in the internal subset.
    assert!(validate("<?xml version='1.0' standalone='yes'?><!DOCTYPE r [<!ELEMENT r (c)><!ELEMENT c EMPTY>]><r>\n  <c/></r>").is_ok());
}

#[test]
fn charref_nel_and_lsep_are_character_data() {
    // XML 1.1: NEL (U+0085) / LSEP (U+2028) delivered via a character reference are character
    // data, not ignorable line endings, so they are invalid directly in element content (W3C
    // ibm-1-1-valid-P46-ibm46i01/i02).
    let nel = "<?xml version='1.1'?><!DOCTYPE r [<!ENTITY e '&#x85;'><!ELEMENT r (a)><!ELEMENT a EMPTY>]><r>&e;<a/></r>";
    let lsep = "<?xml version='1.1'?><!DOCTYPE r [<!ENTITY e '&#x2028;'><!ELEMENT r (a)><!ELEMENT a EMPTY>]><r>&e;<a/></r>";
    assert!(validate(nel).is_err());
    assert!(validate(lsep).is_err());
    // A literal newline in the same position is ignorable whitespace and remains valid.
    assert!(
        validate(
            "<?xml version='1.1'?><!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r>\n<a/></r>"
        )
        .is_ok()
    );
}

#[test]
fn conditional_sections_must_nest_properly_in_parameter_entities() {
    // Proper Conditional Section/PE Nesting VC (§3.4): the `<![`, keyword `[`, and `]]>` of a
    // conditional section may not span a parameter-entity boundary (W3C invalid-not-sa-022).
    let bad = "<!ENTITY % e 'INCLUDE['>\n<!ELEMENT doc (#PCDATA)>\n<![ %e; <!ATTLIST doc a1 CDATA 'v1'> ]]>";
    let doc = "<!DOCTYPE doc SYSTEM 'ext.dtd'><doc></doc>";
    let run = |ext: &'static str| {
        let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        let mut r = ResourceReader::new(doc, &opts, |_, _| Some(ext.into()));
        let mut ok = true;
        while let Some(ev) = r.next_event() {
            if ev.is_err() {
                ok = false;
                break;
            }
        }
        ok
    };
    assert!(!run(bad));
    // A self-contained conditional section (all terminals outside any PE) is valid, and an
    // IGNORE body may contain balanced `<![`/`]]>` delimiters.
    let good = "<!ELEMENT doc (#PCDATA)>\n<![INCLUDE[ <!ATTLIST doc a1 CDATA 'v1'> ]]>\n<![IGNORE[ text with '<![' and ']]>' balanced ]]>";
    assert!(run(good));
}

#[test]
fn tokenized_separator_must_be_space() {
    // Errata E20: after attribute normalization, tokens in a tokenized-type value must be
    // separated by #x20. A tab from a *direct* character reference stays literal and is not a
    // valid separator, so the value is invalid (W3C rmt-e2e-20).
    assert!(validate("<!DOCTYPE foo [<!ELEMENT foo ANY><!ATTLIST foo bar NMTOKENS #IMPLIED>]><foo bar='abc&#9;xyz'/>").is_err());
    // A CR delivered *through an entity reference* normalizes to #x20 and stays valid
    // (W3C rmt-034/035).
    assert!(validate("<!DOCTYPE foo [<!ELEMENT foo ANY><!ATTLIST foo bar NMTOKENS #IMPLIED><!ENTITY val 'abc&#xd;def'>]><foo bar='&val;'/>").is_ok());
}

#[test]
fn id_attribute_constraints_are_enforced() {
    // ID Attribute Default VC (§3.3.1): an ID attribute must be #IMPLIED or #REQUIRED.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ID #FIXED 'x'>]><r a='x'/>")
            .is_err()
    );
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ID 'x'>]><r/>").is_err());
    // One ID per Element Type VC: at most one ID attribute per element.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ID #IMPLIED b ID #IMPLIED>]><r/>")
            .is_err()
    );
    // A single #IMPLIED/#REQUIRED ID attribute is valid.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ID #IMPLIED>]><r a='x'/>").is_ok()
    );
}

#[test]
fn empty_element_rejects_all_content() {
    // XML errata E15: an EMPTY element must be literally empty — no comment, PI, or entity ref.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r><!-- c --></r>").is_err());
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r><?pi x?></r>").is_err());
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ENTITY e ''>]><r>&e;</r>").is_err());
    // A truly empty EMPTY element is valid.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r/>").is_ok());
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r></r>").is_ok());
}

#[test]
fn duplicate_element_and_mixed_type_declarations_are_invalid() {
    // Unique Element Type Declaration VC (§3.2): an element type declared twice is invalid.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r ANY><!ELEMENT a EMPTY><!ELEMENT a EMPTY>]><r/>")
            .is_err()
    );
    // No Duplicate Types VC (§3.2.2): a mixed content model may not repeat an element type.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r (#PCDATA|a|a)*><!ELEMENT a EMPTY>]><r/>").is_err());
    // No Duplicate Tokens VC (errata E2): an enumerated attribute may not repeat a token.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x|x) #IMPLIED>]><r/>").is_err()
    );
    // The well-formed, non-duplicate versions are valid.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r ANY><!ELEMENT a EMPTY>]><r/>").is_ok());
    assert!(
        validate(
            "<!DOCTYPE r [<!ELEMENT r (#PCDATA|a|b)*><!ELEMENT a EMPTY><!ELEMENT b EMPTY>]><r/>"
        )
        .is_ok()
    );
}

#[test]
fn standalone_document_must_not_rely_on_external_declarations() {
    // Standalone VC: a standalone=yes document must not rely on the external subset for defaulting
    // an attribute or normalizing a tokenized attribute value (W3C inv-not-sa04..13).
    let ext = "<!ELEMENT r EMPTY>\n<!ATTLIST r a CDATA 'def' tok NMTOKEN #IMPLIED>";
    let doc_default = "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r/>";
    let doc_norm =
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r tok=' x '/>";
    let doc_ok = "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r tok='x'/>";
    let run = |xml: &str| {
        let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
        let mut r = ResourceReader::new(xml, &opts, |_, _| Some(ext.into()));
        let mut ok = true;
        while let Some(ev) = r.next_event() {
            if ev.is_err() {
                ok = false;
                break;
            }
        }
        ok
    };
    // Defaulting attribute `a` from the external subset -> invalid.
    assert!(!run(doc_default));
    // Tokenized `tok` value needs normalization (' x ' -> 'x') -> invalid.
    assert!(!run(doc_norm));
    // An already-normalized value with `a` specified would still default `a`; specify it too.
    assert!(run(
        "<?xml version='1.0' standalone='yes'?><!DOCTYPE r SYSTEM 'ext.dtd'><r a='y' tok='x'/>"
    ));
    let _ = doc_ok;
}

#[test]
fn attribute_defaults_must_be_legal() {
    // Attribute Default Legal VC: a declared default must be legal for its type — a valid name
    // token, a valid Name (ENTITY/IDREF), or an allowed enumeration token (W3C attr11-16).
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a NMTOKEN 'x/y'>]><r/>").is_err());
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a NMTOKENS 'x $y'>]><r/>").is_err()
    );
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a ENTITY '2bad'>]><r/>").is_err());
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x|y) 'z'>]><r/>").is_err());
    // A syntactically-valid default whose non-syntactic error (undeclared entity) is only checked
    // when actually defaulted -> valid if the attribute is specified (W3C rmt-e2e-9a, rmt-e3e-06i).
    assert!(validate(
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!NOTATION n SYSTEM 's'><!ENTITY d SYSTEM 'x' NDATA n><!ATTLIST r a ENTITY 'undeclared'>]><r a='d'/>"
    )
    .is_ok());
    // A legal default is accepted.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a NMTOKEN 'good'>]><r/>").is_ok());
}

#[test]
fn notation_and_nmtoken_constraints_are_enforced() {
    // Notation Attributes VC: a NOTATION attribute may only list declared notations.
    assert!(validate(
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r n NOTATION (a|b) #IMPLIED><!NOTATION a SYSTEM 'a'>]><r/>"
    )
    .is_err());
    assert!(validate(
        "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r n NOTATION (a) #IMPLIED><!NOTATION a SYSTEM 'a'>]><r n='a'/>"
    )
    .is_ok());
    // Name Token VC: an NMTOKEN value must be a valid name token.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r t NMTOKEN #IMPLIED>]><r t='a@b'/>")
            .is_err()
    );
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r t NMTOKEN #IMPLIED>]><r t='a b'/>")
            .is_err()
    );
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r t NMTOKEN #IMPLIED>]><r t='abc'/>")
            .is_ok()
    );
    // NMTOKENS: whitespace (including a CR from a char reference) separates valid tokens.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r t NMTOKENS #IMPLIED><!ENTITY v 'abc&#x0d;def'>]><r t='&v;'/>").is_ok());
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r t NMTOKENS #IMPLIED>]><r t='a! b'/>")
            .is_err()
    );
}

#[test]
fn all_attributes_must_be_declared() {
    // Every attribute must be declared in the DTD — including xml:space/xml:lang, which a
    // validating processor does not exempt (W3C inv-required01/02).
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r xml:space='preserve'/>").is_err());
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r other='x'/>").is_err());
    // A declared attribute is accepted.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r xml:space (preserve) #IMPLIED>]><r xml:space='preserve'/>")
            .is_ok()
    );
}

#[test]
fn valid_document_passes_validation() {
    let xml = r#"<!DOCTYPE r [
        <!ELEMENT r (a, b*)>
        <!ELEMENT a (#PCDATA)>
        <!ELEMENT b EMPTY>
        <!ATTLIST a id ID #REQUIRED>
        <!ATTLIST b ref IDREF #IMPLIED kind (x|y) "x">
    ]><r><a id="a1">hi</a><b ref="a1"/><b/></r>"#;
    assert!(validate(xml).is_ok());
}

#[test]
fn constraint_violations_are_rejected() {
    // Root element does not match the DOCTYPE name.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ELEMENT s EMPTY>]><s/>").is_err());
    // Undeclared element.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r ANY>]><r><undecl/></r>").is_err());
    // Content model violation: b is not allowed / order wrong.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY><!ELEMENT b EMPTY>]><r><b/></r>")
            .is_err()
    );
    // Character data in an element-content model.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r>text<a/></r>").is_err());
    // Text in an EMPTY element.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r>x</r>").is_err());
    // Missing #REQUIRED attribute.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #REQUIRED>]><r/>").is_err()
    );
    // Undeclared attribute.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r x=\"1\"/>").is_err());
    // #FIXED value mismatch.
    assert!(
        validate(
            "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a CDATA #FIXED \"k\">]><r a=\"other\"/>"
        )
        .is_err()
    );
    // Enumeration value not allowed.
    assert!(
        validate("<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r a (x|y) #IMPLIED>]><r a=\"z\"/>")
            .is_err()
    );
    // Duplicate ID.
    assert!(validate("<!DOCTYPE r [<!ELEMENT r (a,a)><!ELEMENT a EMPTY><!ATTLIST a id ID #IMPLIED>]><r><a id=\"d\"/><a id=\"d\"/></r>").is_err());
    // IDREF to a non-existent ID.
    assert!(
        validate(
            "<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r ref IDREF #IMPLIED>]><r ref=\"missing\"/>"
        )
        .is_err()
    );
}

#[test]
fn default_policy_does_not_validate() {
    // Under the default (non-validating) policy, a VC-violating but well-formed document
    // is accepted.
    let xml = "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r>text</r>";
    assert!(events(xml).is_ok());
}

#[test]
fn cdata_is_rejected_in_element_content_and_empty_elements() {
    let empty = "<!DOCTYPE r [<!ELEMENT r EMPTY>]><r><![CDATA[x]]></r>";
    assert_eq!(
        err_kind_opts(
            empty,
            ReaderOptions::default().with_dtd(DtdPolicy::Validate)
        ),
        ErrorKind::WellFormedness
    );
    let elem = "<!DOCTYPE r [<!ELEMENT r (a)><!ELEMENT a EMPTY>]><r><![CDATA[x]]><a/></r>";
    assert_eq!(
        err_kind_opts(elem, ReaderOptions::default().with_dtd(DtdPolicy::Validate)),
        ErrorKind::WellFormedness
    );
    // CDATA is fine in mixed content.
    let mixed = "<!DOCTYPE r [<!ELEMENT r (#PCDATA)>]><r><![CDATA[x]]></r>";
    assert!(
        read_all(
            mixed,
            ReaderOptions::default().with_dtd(DtdPolicy::Validate)
        )
        .is_ok()
    );
}

#[test]
fn entity_attributes_must_name_unparsed_entities() {
    // ENTITY attribute must reference a declared unparsed entity.
    let good = r#"<!DOCTYPE r [<!ELEMENT r EMPTY><!NOTATION n SYSTEM "n"><!ENTITY pic SYSTEM "p.gif" NDATA n><!ATTLIST r src ENTITY #IMPLIED>]><r src="pic"/>"#;
    assert!(read_all(good, ReaderOptions::default().with_dtd(DtdPolicy::Validate)).is_ok());
    let bad =
        r#"<!DOCTYPE r [<!ELEMENT r EMPTY><!ATTLIST r src ENTITY #IMPLIED>]><r src="undeclared"/>"#;
    assert_eq!(
        err_kind_opts(bad, ReaderOptions::default().with_dtd(DtdPolicy::Validate)),
        ErrorKind::WellFormedness
    );
}

#[test]
fn unprefixed_xml_attribute_must_be_declared() {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    assert_eq!(
        err_kind_opts("<!DOCTYPE r [<!ELEMENT r EMPTY>]><r xml=\"v\"/>", opts),
        ErrorKind::WellFormedness
    );
}

#[test]
fn element_children_from_entity_replacement_are_counted() {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let valid = r#"<!DOCTYPE r [
        <!ELEMENT r (a)>
        <!ELEMENT a EMPTY>
        <!ENTITY e "<a/>">
    ]><r>&e;</r>"#;
    assert!(read_all(valid, opts).is_ok());

    let invalid = r#"<!DOCTYPE r [
        <!ELEMENT r (b)>
        <!ELEMENT a EMPTY>
        <!ELEMENT b EMPTY>
        <!ENTITY e "<a/>">
    ]><r>&e;</r>"#;
    assert_eq!(err_kind_opts(invalid, opts), ErrorKind::WellFormedness);
}

#[test]
fn dtd_names_are_lexical_qnames() {
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    assert!(
        read_all(
            r#"<!DOCTYPE p:r [<!ELEMENT p:r EMPTY>]><p:r xmlns:p="urn:p"/>"#,
            opts
        )
        .is_ok()
    );
}

#[test]
fn entities_attribute_rejects_empty_and_whitespace_only_values() {
    // XML 1.0 §3.3.1 ENTITIES requires Names (1+ Nmtokens), never empty.
    let opts = ReaderOptions::default().with_dtd(DtdPolicy::Validate);
    let dtd = r#"<!DOCTYPE r [
        <!ELEMENT r EMPTY>
        <!NOTATION n SYSTEM "n">
        <!ENTITY u SYSTEM "u.bin" NDATA n>
        <!ENTITY v SYSTEM "v.bin" NDATA n>
        <!ATTLIST r pics ENTITIES #IMPLIED>
    ]>"#;
    assert_eq!(
        err_kind_opts(&format!(r#"{dtd}<r pics=""/>"#), opts),
        ErrorKind::WellFormedness
    );
    assert_eq!(
        err_kind_opts(&format!(r#"{dtd}<r pics="   "/>"#), opts),
        ErrorKind::WellFormedness
    );
    assert!(read_all(&format!(r#"{dtd}<r pics="u v"/>"#), opts).is_ok());
    assert_eq!(
        err_kind_opts(&format!(r#"{dtd}<r pics="u missing"/>"#), opts),
        ErrorKind::WellFormedness
    );
}
