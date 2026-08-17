//! Schema location hints: `extract_hints_from_document` and caller opt-in to
//! `xsi:schemaLocation` and `xsi:noNamespaceSchemaLocation`.
#![expect(
    clippy::assertions_on_result_states,
    clippy::doc_markdown,
    clippy::needless_borrows_for_generic_args,
    clippy::unwrap_used,
    reason = "test code"
)]

use crate::support::ValidateLoadedDocument as _;
use exemel::ErrorCategory;
use exemel::dom::{ReadOnlyDocument, ReadOnlyDocument as Document};
use exemel::stream::adapters::StringEventReader;
use exemel::xsd::{SchemaOptions, extract_hints_from_document};

#[test]
fn missing_root_and_incomplete_pairs_are_errors() {
    let error = extract_hints_from_document(
        &Document::from_document(&crate::tiny_document::TinyDocument::empty()).unwrap(),
    )
    .unwrap_err();
    assert!(error.is_not_single_root(), "{error:?}");
    let malformed = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="urn:a a.xsd urn:b"/>"#;
    let document = Document::parse(StringEventReader::from_str(malformed)).unwrap();
    let error = extract_hints_from_document(&document).unwrap_err();
    assert_eq!(error.category(), ErrorCategory::InvalidInput);
    assert!(error.to_string().contains("namespace/location pairs"));
}

#[test]
fn unrelated_and_blank_location_attributes_are_ignored() {
    let xml = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        schemaLocation="urn:other ignored" xsi:nil="true"
        xsi:noNamespaceSchemaLocation="  "/>"#;
    let document = Document::parse(StringEventReader::from_str(xml)).unwrap();
    assert_eq!(extract_hints_from_document(&document).unwrap().len(), 0);
}

#[test]
fn foreign_schema_location_and_blank_no_namespace_hint_are_ignored() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
            xmlns:f="urn:foreign"
            f:schemaLocation="urn:decoy must-not-be-loaded"
            schemaLocation="urn:decoy2 must-not-be-loaded-either"
            xsi:noNamespaceSchemaLocation="   "/>"#,
    ))
    .expect("valid instance");
    assert_eq!(extract_hints_from_document(&doc).unwrap().len(), 0);
}

/// Components an instance references via xsi:schemaLocation but the main schema does not directly
/// import are loaded so a strict/lax wildcard can validate against them (XSD; XSTS
/// Wildcards_w3c/wildO*, Particles_w3c). Imported globals keep their own namespace.
#[test]
fn instance_schema_location_hint_is_loaded() {
    let other = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:o">
        <xs:element name="e" type="xs:int"/></xs:schema>"#;
    // The main schema does NOT import urn:o; a lax wildcard would skip <o:e>, but the instance's
    // xsi:schemaLocation names a schema for urn:o, so it is loaded and <o:e> is validated (and here
    // it is invalid: "x" is not an int).
    let main = r###"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:a">
        <xs:element name="root"><xs:complexType><xs:sequence>
          <xs:any namespace="##other" processContents="lax"/>
        </xs:sequence></xs:complexType></xs:element></xs:schema>"###;
    let resolve = |loc: &str| (loc == "o.xsd").then(|| other.to_string());
    let xsi =
        r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:schemaLocation="urn:o o.xsd""#;
    // The instance chooses which URIs the resolver is asked for, so hints are opt-in (see
    // SECURITY.md); this behaviour requires explicitly supplying the extracted hints.
    let hints = extract_hints_from_document(
        &Document::parse(StringEventReader::from_str(&format!(
            r#"<root xmlns="urn:a" xmlns:o="urn:o" {xsi}><o:e>5</o:e></root>"#
        )))
        .unwrap(),
    )
    .unwrap();
    let opts = SchemaOptions::default().with_hints(hints);
    let schema = crate::support::compile_str_with_options(main, resolve, &opts).unwrap();
    // <o:e>5</o:e> validates as int -> ok.
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                &(format!(r#"<root xmlns="urn:a" xmlns:o="urn:o" {xsi}><o:e>5</o:e></root>"#))
            )))
            .is_ok()
    );
    // <o:e>x</o:e> is not a valid int -> the loaded declaration rejects it.
    assert!(
        schema
            .validate_loaded_document(ReadOnlyDocument::parse(StringEventReader::from_str(
                &(format!(r#"<root xmlns="urn:a" xmlns:o="urn:o" {xsi}><o:e>x</o:e></root>"#))
            )))
            .is_err()
    );
    // Without supplied hints the lax wildcard skips <o:e>
    // and even the invalid value is accepted -- the instance cannot steer the resolver.
    assert!(
        crate::support::compile_and_validate(
            main,
            &format!(r#"<root xmlns="urn:a" xmlns:o="urn:o" {xsi}><o:e>x</o:e></root>"#),
            resolve
        )
        .is_ok()
    );
}

#[test]
fn instance_schema_hints_are_ignored_unless_the_caller_opts_in() {
    use core::cell::RefCell;

    const XSD: &str = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">
      <xs:element name="root" type="xs:string"/>
    </xs:schema>"#;
    // The *instance* names the URI. By default this must not reach the resolver unconditionally:
    // a hostile document must not be able to choose which locations a filesystem/network resolver
    // is asked for.
    const XML: &str = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xsi:schemaLocation="urn:x /etc/shadow"
        xsi:noNamespaceSchemaLocation="http://attacker.example/probe">v</root>"#;

    let asked: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let schema = crate::support::compile_str_with_options(
        XSD,
        |uri: &str| {
            asked.borrow_mut().push(uri.to_string());
            None
        },
        &SchemaOptions::default(),
    )
    .unwrap();
    let result = schema.validate_loaded_document(Document::parse(StringEventReader::from_str(XML)));
    assert!(result.is_ok(), "{result:?}");
    assert!(
        asked.borrow().is_empty(),
        "the resolver must not be steered by the instance by default, got {:?}",
        asked.borrow()
    );

    // Opting in restores the XSD §4.3.2 behaviour for callers who trust the instance.
    let asked: RefCell<Vec<String>> = RefCell::new(Vec::new());
    let schema = crate::support::compile_str_with_options(
        XSD,
        |uri: &str| {
            asked.borrow_mut().push(uri.to_string());
            None
        },
        &SchemaOptions::default().with_hints(
            extract_hints_from_document(
                &Document::parse(StringEventReader::from_str(XML)).unwrap(),
            )
            .unwrap(),
        ),
    )
    .unwrap();
    let result = schema.validate_loaded_document(Document::parse(StringEventReader::from_str(XML)));
    assert!(result.is_ok(), "{result:?}");
    assert!(
        asked.borrow().contains(&"/etc/shadow".to_string()),
        "opting in must restore hint resolution, got {:?}",
        asked.borrow()
    );
}

#[test]
fn document_extractor_only_reads_the_root() {
    #[cfg(feature = "readwrite-dom")]
    use exemel::dom::Document as ParsedDocument;
    #[cfg(not(feature = "readwrite-dom"))]
    use exemel::dom::ReadOnlyDocument as ParsedDocument;
    use exemel::xsd::SchemaHint;

    const XML: &str = r#"<root xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
        xmlns:other="urn:other" other:schemaLocation="ignored"
        xsi:schemaLocation="urn:a a.xsd urn:b b.xsd"
        xsi:noNamespaceSchemaLocation="  plain.xsd  "><child/></root>"#;

    let expected = vec![
        SchemaHint::new(Some("urn:a"), "a.xsd"),
        SchemaHint::new(Some("urn:b"), "b.xsd"),
        SchemaHint::new(None, "plain.xsd"),
    ];

    let document = ParsedDocument::parse(StringEventReader::from_str(XML)).unwrap();
    let hints = extract_hints_from_document(&document).unwrap();
    assert_eq!(hints, expected);
    assert_eq!(hints[0].namespace(), Some("urn:a"));
    assert_eq!(hints[0].location(), "a.xsd");
    assert_eq!(hints[2].namespace(), None);
    #[cfg(feature = "readonly-dom")]
    {
        let read_only =
            ReadOnlyDocument::from_document(&document).expect("document fits read-only storage");
        assert_eq!(extract_hints_from_document(&read_only).unwrap(), expected);
    }
}
