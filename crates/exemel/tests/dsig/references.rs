//! Reference URIs: same-document IDs, `XPointer` forms, and external URIs.
#![expect(clippy::panic, clippy::unwrap_used, reason = "test assertions")]

use crate::dsig_crypto::{sign, verify_first};
use crate::support::algorithms::{
    C14N_1_0, C14N_1_0_COMMENTS, C14N_1_1_COMMENTS, C14N_EXCLUSIVE_COMMENTS,
};
use crate::support::fixture::{fixture, named, reference, seal, sign_info};
use crate::support::mock_crypto::{MockCrypto, SHA, SIG, fnv1a, options, resign_signature_value};
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dsig::{
    self, CanonicalizationMethod, CryptoRequest, DigestMethod, SignReference, SignatureMethod,
    SignatureStep, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;

#[test]
fn same_document_id_reference_round_trips() {
    // Reference an element by id (not enveloped); the signature lives outside the referenced node.
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root><payload id="p1"><v>42</v></payload></root>"#,
    ))
    .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references([SignReference::new("#p1", DigestMethod::from_uri(SHA))])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
    let signed = format!(r#"<root><payload id="p1"><v>42</v></payload>{sig_xml}</root>"#);
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let result = verify_first(&signed_doc, &MockCrypto).unwrap();
    assert!(result.is_valid());
}

#[test]
fn duplicate_same_document_ids_are_rejected() {
    let doc = Document::parse(StringEventReader::from_str(
        r#"<root><payload id="p1"><v>42</v></payload></root>"#,
    ))
    .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new("#p1", DigestMethod::from_uri(SHA))])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
    let wrapped = format!(
        r#"<root><payload id="p1"><v>evil</v></payload><payload id="p1"><v>42</v></payload>{sig_xml}</root>"#
    );
    let wrapped_doc = Document::parse(StringEventReader::from_str(&wrapped)).unwrap();
    let _ = verify_first(&wrapped_doc, &MockCrypto).expect_err("duplicate ids must fail");
}

#[test]
fn one_element_carrying_the_same_id_value_twice_is_not_ambiguous() {
    // `id` and `Id` are both matched case-insensitively, so this element is registered under the
    // same value twice. That addresses one element, not two, and must still resolve — only a
    // *different* element sharing the value makes the reference ambiguous.
    let xml = r#"<root><payload id="p1" Id="p1"><v>42</v></payload></root>"#;
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![SignReference::new("#p1", DigestMethod::from_uri(SHA))])
        .with_signature_parent(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        );
    let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
    let signed = xml.replace("</root>", &format!("{sig_xml}</root>"));
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    assert!(verify_first(&signed_doc, &MockCrypto).unwrap().is_valid());
}

#[test]
fn verify_skips_external_reference_uri_without_dereferencing() {
    // A Reference URI that is neither empty nor a `#fragment` is an external reference; it must be
    // skipped (never dereferenced), flagged as unresolved, and prevent an overall-valid verdict —
    // not misinterpreted as a (failed) fragment lookup, and not silently trusted.
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>hello world</data></doc>",
    ))
    .unwrap();
    let sig_xml = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap();
    let external = resign_signature_value(&sig_xml.replace(r#"URI="""#, r#"URI="external-ref""#));
    let signed = format!("<doc><data>hello world</data>{external}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let v = verify_first(&signed_doc, &MockCrypto)
        .expect("external Reference URIs are skipped, not errored");
    assert!(v.external_references_unresolved());
    assert!(!v.is_valid());
}

#[test]
fn missing_reference_uri_is_not_accepted_as_whole_document_signature() {
    let doc = Document::parse(StringEventReader::from_str(
        "<doc><data>hello world</data></doc>",
    ))
    .unwrap();
    let sig_xml = sign(
        &doc,
        &options(
            doc.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap();
    let missing_uri_sig = sig_xml.replace(r#"<ds:Reference URI="">"#, "<ds:Reference>");
    let missing_uri_sig = resign_signature_value(&missing_uri_sig);
    let signed = format!("<doc><data>hello world</data>{missing_uri_sig}</doc>");
    let signed_doc = Document::parse(StringEventReader::from_str(&signed)).unwrap();
    let _ = verify_first(&signed_doc, &MockCrypto)
        .expect_err("a missing Reference URI is unsupported and must not verify");
}

/// The signer accepts the same reference URI forms the verifier does, including both `xpointer()`
/// child sequences, and round-trips under every canonicalization algorithm.
#[test]
fn xpointer_reference_forms_round_trip_when_signing() {
    for uri in ["#xpointer(/)", "#xpointer(id('d1'))"] {
        for c14n in [
            C14N_1_0,
            C14N_1_0_COMMENTS,
            C14N_1_1_COMMENTS,
            C14N_EXCLUSIVE_COMMENTS,
        ] {
            let body = r#"<d id="d1"><!-- a comment --><v>1</v></d>"#;
            let doc = Document::parse(StringEventReader::from_str(&(format!("<doc>{body}</doc>"))))
                .unwrap();
            let reference = SignReference::new(uri, DigestMethod::from_uri(SHA))
                .with_enveloped(true)
                .with_canonicalization_method(CanonicalizationMethod::try_from(c14n).unwrap());
            let opts = SigningOptions::default()
                .with_canonicalization_method(CanonicalizationMethod::C14n10)
                .with_signature_method(SignatureMethod::from_uri(SIG))
                .with_references(vec![reference])
                .with_signature_parent(
                    doc.document_element_handle()
                        .map(ElementHandle::as_node)
                        .unwrap(),
                );
            let sig_xml = sign(&doc, &opts, &MockCrypto).unwrap();
            let signed_doc = Document::parse(StringEventReader::from_str(
                &(format!("<doc>{body}{sig_xml}</doc>")),
            ))
            .unwrap();
            assert!(
                verify_first(&signed_doc, &MockCrypto).unwrap().is_valid(),
                "round trip failed for {uri} under {c14n}"
            );
        }
    }
}

/// Comment retention is a property of the reference *form* combined with the algorithm, not of the
/// algorithm alone. Only an `xpointer()` reference under a `#WithComments` algorithm digests a
/// comment; a bare-name reference omits comments no matter which algorithm is named.
///
/// Asserted by digesting two documents differing *only* in comment text: if the comment is in the
/// node-set the digests differ, and if it is not they match.
#[test]
fn only_xpointer_references_digest_comments() {
    let digest_of = |uri: &str, c14n: &str, body: &str| {
        let doc =
            Document::parse(StringEventReader::from_str(&(format!("<doc>{body}</doc>")))).unwrap();
        let reference = SignReference::new(uri, DigestMethod::from_uri(SHA))
            .with_enveloped(true)
            .with_canonicalization_method(CanonicalizationMethod::try_from(c14n).unwrap());
        let opts = SigningOptions::default()
            .with_canonicalization_method(CanonicalizationMethod::C14n10)
            .with_signature_method(SignatureMethod::from_uri(SIG))
            .with_references(vec![reference])
            .with_signature_parent(
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap(),
            );
        let sig = sign(&doc, &opts, &MockCrypto).unwrap();
        let start = sig.find("<ds:DigestValue>").unwrap() + "<ds:DigestValue>".len();
        let end = sig[start..].find("</ds:DigestValue>").unwrap();
        sig[start..start + end].to_string()
    };

    let a = r#"<d id="d1"><!-- AAA --><v>1</v></d>"#;
    let b = r#"<d id="d1"><!-- BBB --><v>1</v></d>"#;
    for (uri, c14n, comment_is_signed) in [
        ("#xpointer(id('d1'))", C14N_1_0_COMMENTS, true),
        ("#xpointer(id('d1'))", C14N_1_0, false),
        ("#d1", C14N_1_0_COMMENTS, false),
        ("#d1", C14N_1_0, false),
    ] {
        assert_eq!(
            digest_of(uri, c14n, a) != digest_of(uri, c14n, b),
            comment_is_signed,
            "wrong comment handling for {uri} under {c14n}"
        );
    }
}

#[test]
fn xpointer_requires_complete_supported_expression_in_signing_and_verification() {
    let mut signed = fixture(r#"<target Id="t"/>"#, &reference("#t", ""));
    seal(&mut signed);
    for uri in [
        "#xpointer(id('t')/child)",
        "#xpointer(id('t')",
        "#xpointer(id('t','other'))",
        "#xpointer(id('t') extra)",
        "#xpointer(id('t')))",
    ] {
        let mut doc = Document::parse(StringEventReader::from_str(
            &(signed.to_xml_string().unwrap()),
        ))
        .unwrap();
        doc.edit(named(&doc, "Reference"))
            .unwrap()
            .into_element()
            .unwrap()
            .set_attribute("URI", uri)
            .unwrap();
        sign_info(&mut doc);
        let SignatureStep::Crypto(CryptoRequest::Verify(request)) =
            dsig::verify_first(&doc).unwrap()
        else {
            panic!("authenticate before resolving URI");
        };
        assert_eq!(fnv1a(request.data()), request.signature());
        assert!(request.provide(true).is_err(), "{uri}");
        let options = SigningOptions::default()
            .with_signature_parent(
                doc.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap(),
            )
            .with_references(vec![SignReference::new(uri, DigestMethod::Sha256)]);
        assert!(dsig::sign(&doc, options).is_err(), "{uri}");
    }
    for uri in [
        "#xpointer(id('t'))",
        "#xpointer(id(\"t\"))",
        "#xpointer( id( 't' ) )",
    ] {
        let mut doc = fixture(r#"<target Id="t"/>"#, &reference(uri, ""));
        seal(&mut doc);
        assert_eq!(
            verify_first(&doc, &MockCrypto).unwrap().references()[0].anchor(),
            Some(named(&doc, "target"))
        );
    }
}
