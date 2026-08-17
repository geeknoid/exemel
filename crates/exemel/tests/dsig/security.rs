//! Known-XML-exploit regression suite for XML Signatures.
//!
//! Uses a deterministic **non-cryptographic** mock provider (FNV-1a) so the XML-side security
//! properties are exercised independently of real cryptography:
//!
//! * tampering with signed content invalidates the signature (integrity),
//! * a signature-wrapping (XSW) attack that duplicates the referenced `id` cannot resolve, so it
//!   cannot smuggle attacker content past a valid signature,
//! * external `Reference` URIs are refused (no SSRF / remote dereference),
//! * an unsupported / weak algorithm the provider declines is rejected rather than silently
//!   accepted as valid.

#![expect(
    clippy::unwrap_used,
    clippy::assertions_on_result_states,
    reason = "test code"
)]

#[cfg(feature = "dsig-xslt")]
use crate::dsig_crypto::TRANSFORM_XSLT;
#[cfg(feature = "dsig-xslt")]
use crate::dsig_crypto::verify_first_with_xslt;
use crate::dsig_crypto::{CryptoProvider, DSIG_NS, sign, verify_first};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::C14N_1_0;
use crate::support::mock_crypto::{MockCrypto, NoDigestCrypto, RejectingCrypto, fnv1a};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use exemel::ErrorCategory;
use exemel::c14n::CanonicalizationEngine;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeHandle;
use exemel::dsig;
use exemel::dsig::TransformBudget;
use exemel::dsig::VerificationOptions;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
};
use exemel::stream::ReaderOptions;
use exemel::stream::adapters::StringEventReader;

/// Recompute the `SignatureValue` over the document's `SignedInfo` so the signature authenticates.
///
/// Needed whenever a test edits `SignedInfo`: reference dereferencing runs **only after** the
/// signature has been authenticated, so an edited-but-unresigned document never reaches it.
fn reauthenticate(xml: &str) -> String {
    let doc = Document::parse(StringEventReader::from_str(xml)).unwrap();
    let signed_info = doc
        .cursor_descendants(doc.root_handle().as_node())
        .find(|&n| doc.namespace_uri(n) == Some(DSIG_NS) && doc.local_name(n) == Some("SignedInfo"))
        .expect("ds:SignedInfo");
    let octets = CanonicalizationEngine::builder()
        .build()
        .collect_subtree(NavigatorExt::node(&doc, signed_info).expect("retained source node"))
        .into_bytes();
    let open = xml.find("<ds:SignatureValue>").unwrap() + "<ds:SignatureValue>".len();
    let close = xml.find("</ds:SignatureValue>").unwrap();
    format!(
        "{}{}{}",
        &xml[..open],
        STANDARD.encode(fnv1a(&octets)),
        &xml[close..]
    )
}

fn replace_c14n_transform(signed: &str, transform: &str) -> String {
    let original = format!(r#"<ds:Transform Algorithm="{C14N_1_0}"></ds:Transform>"#);
    assert!(
        signed.contains(&original),
        "expected the signed reference transform"
    );
    reauthenticate(&signed.replacen(&original, transform, 1))
}

fn options(uri: &str, parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri("urn:test:sig"))
        .with_references(vec![SignReference::new(
            uri,
            DigestMethod::from_uri("urn:test:dig"),
        )])
        .with_signature_parent(parent)
}

/// Sign `<data id="x">` and return a document with the `<ds:Signature>` embedded as a sibling.
fn signed_document(inner: &str) -> String {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let sig = sign(
        &src,
        &options(
            "#x",
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap();
    format!(r#"<doc><data id="x">{inner}</data>{sig}</doc>"#)
}

#[test]
fn valid_signature_round_trips() {
    let doc = Document::parse(StringEventReader::from_str(&signed_document("GOOD"))).unwrap();
    assert!(verify_first(&doc, &MockCrypto).unwrap().is_valid());
}

#[test]
fn authenticated_base64_canonicalization_prohibits_dtds() {
    let payload = STANDARD.encode("<!DOCTYPE r [<!ENTITY x 'expanded'>]><r>&x;</r>");
    let transforms = format!(
        "<ds:Transform Algorithm='{}'/><ds:Transform Algorithm='{C14N_1_0}'/>",
        crate::dsig_crypto::TRANSFORM_BASE64,
    );
    let xml = replace_c14n_transform(&signed_document(&payload), &transforms);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let error = verify_first(&doc, &MockCrypto).unwrap_err();
    assert!(error.is_dtd_prohibited(), "{error}");
    let error =
        crate::dsig_crypto::verify_first_with_options(&doc, &MockCrypto, TransformBudget::new(8))
            .unwrap_err();
    assert_eq!(error.category(), ErrorCategory::ResourceLimit);
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn authenticated_base64_xslt_prohibits_dtds() {
    let payload = STANDARD.encode("<!DOCTYPE r [<!ENTITY x 'expanded'>]><r>&x;</r>");
    let transforms = format!(
        "<ds:Transform Algorithm='{}'/><ds:Transform Algorithm='{TRANSFORM_XSLT}'>\
         <xsl:stylesheet xmlns:xsl='http://www.w3.org/1999/XSL/Transform' version='1.0'>\
         <xsl:template match='/'><ok/></xsl:template></xsl:stylesheet></ds:Transform>",
        crate::dsig_crypto::TRANSFORM_BASE64,
    );
    let xml = replace_c14n_transform(&signed_document(&payload), &transforms);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let error = verify_first_with_xslt(&doc, &MockCrypto, TransformBudget::default()).unwrap_err();
    assert!(error.is_dtd_prohibited(), "{error}");
}

#[test]
fn authenticated_xpath_evaluation_error_is_not_an_empty_selection() {
    let signed = signed_document("GOOD");
    let empty_digest = STANDARD.encode(fnv1a(b""));
    let start = signed.find("<ds:DigestValue>").unwrap() + "<ds:DigestValue>".len();
    let end = signed.find("</ds:DigestValue>").unwrap();
    let signed = format!("{}{empty_digest}{}", &signed[..start], &signed[end..]);
    let with_predicate = |predicate: &str| {
        let transform = format!(
            "<ds:Transform Algorithm=\"{}\">\
             <ds:XPath>{predicate}</ds:XPath></ds:Transform>",
            crate::dsig_crypto::TRANSFORM_XPATH
        );
        assert!(signed.contains("<ds:Transforms>"));
        reauthenticate(&signed.replacen(
            "<ds:Transforms>",
            &format!("<ds:Transforms>{transform}"),
            1,
        ))
    };

    let empty = Document::parse(StringEventReader::from_str(&with_predicate("false()"))).unwrap();
    let verdict = verify_first(&empty, &MockCrypto).unwrap();
    assert!(
        verdict.is_valid(),
        "the reference digest authenticates the empty node-set: {verdict:?}"
    );

    let invalid =
        Document::parse(StringEventReader::from_str(&with_predicate("$undefined"))).unwrap();
    let error = verify_first(&invalid, &MockCrypto).unwrap_err();
    assert!(
        error.to_string().contains("unbound variable"),
        "expected an actionable XPath error, got {error}"
    );
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn authenticated_xslt_work_is_bounded_even_without_output() {
    let signed = signed_document(&"<item/>".repeat(256));
    let transform = format!(
        "<ds:Transform Algorithm=\"{TRANSFORM_XSLT}\">\
         <xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">\
         <xsl:output method=\"text\"/>\
         <xsl:template match=\"/\">\
         <xsl:for-each select=\"/*/*\"><xsl:if test=\"false()\"><never/></xsl:if></xsl:for-each>\
         </xsl:template></xsl:stylesheet></ds:Transform>"
    );
    let xml = replace_c14n_transform(&signed, &transform);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    let error = verify_first_with_xslt(&doc, &MockCrypto, TransformBudget::new(256)).unwrap_err();
    assert!(
        error.to_string().contains("budget"),
        "expected in-flight XSLT budget error, got {error}"
    );
    let result = verify_first_with_xslt(&doc, &MockCrypto, TransformBudget::new(1_000_000))
        .expect("the authenticated stylesheet completes with sufficient budget");
    assert!(result.signature_valid());
}

#[test]
#[cfg(feature = "dsig-xslt")]
fn authenticated_xslt_output_is_bounded() {
    let signed = signed_document("<item/>");
    let transform = format!(
        "<ds:Transform Algorithm=\"{TRANSFORM_XSLT}\">\
         <xsl:stylesheet xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\" version=\"1.0\">\
         <xsl:output method=\"text\"/>\
         <xsl:template match=\"/\"><xsl:value-of select=\"'{}'\"/></xsl:template>\
         </xsl:stylesheet></ds:Transform>",
        "x".repeat(4096)
    );
    let xml = replace_c14n_transform(&signed, &transform);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
    let error = verify_first_with_xslt(&doc, &MockCrypto, TransformBudget::new(256)).unwrap_err();
    assert!(
        error.to_string().contains("budget"),
        "expected an XSLT output budget error, got {error}"
    );
}

#[test]
fn tampering_with_signed_content_invalidates_the_signature() {
    let doc = Document::parse(StringEventReader::from_str(&signed_document("EVIL"))).unwrap();
    let v = verify_first(&doc, &MockCrypto).unwrap();
    assert!(!v.is_valid());
    assert!(!v.references_valid(), "digest mismatch must be detected");
}

#[test]
fn signature_wrapping_duplicate_id_cannot_resolve() {
    // XSW: inject a second element carrying the signed element's `id`. Reference resolution must
    // refuse the now-ambiguous id rather than silently digest the wrong element — so the wrapped
    // (attacker) content can never ride a valid signature.
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let sig = sign(
        &src,
        &options(
            "#x",
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &MockCrypto,
    )
    .unwrap();
    let wrapped = format!(r#"<doc><data id="x">GOOD</data><data id="x">EVIL</data>{sig}</doc>"#);
    let doc = Document::parse(StringEventReader::from_str(&wrapped)).unwrap();
    assert!(
        verify_first(&doc, &MockCrypto).is_err(),
        "duplicate signed id must not resolve"
    );
}

#[test]
fn external_reference_uri_is_refused_when_signing() {
    // No remote/local dereference of a Reference URI (SSRF / file disclosure).
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    assert!(
        sign(
            &src,
            &options(
                "http://169.254.169.254/",
                src.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            ),
            &MockCrypto
        )
        .is_err()
    );
    assert!(
        sign(
            &src,
            &options(
                "file:///etc/passwd",
                src.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            ),
            &MockCrypto
        )
        .is_err()
    );
}

#[test]
fn external_reference_uri_is_refused_when_verifying() {
    // An external Reference URI is never dereferenced (SSRF / file disclosure). Verification does
    // not fetch it and does not treat it as verified: the reference is flagged unresolved and the
    // overall verdict `is_valid()` is false, so a signature carrying one is never accepted.
    let doc_xml = reauthenticate(
        &signed_document("GOOD").replace(r##"URI="#x""##, r#"URI="http://169.254.169.254/""#),
    );
    let doc = Document::parse(StringEventReader::from_str(&doc_xml)).unwrap();
    let v = verify_first(&doc, &MockCrypto).expect("external ref is skipped, not an error");
    assert!(
        v.external_references_unresolved(),
        "external Reference URI must be reported as unresolved, not dereferenced"
    );
    assert!(
        !v.is_valid(),
        "a signature with an unresolved external reference must not be considered valid"
    );
}

#[test]
fn unsupported_or_weak_algorithm_is_rejected_not_silently_accepted() {
    // A provider that declines the SignatureMethod never authenticates the signature, so the
    // result is a failed verification — never a "valid" one.
    let doc = Document::parse(StringEventReader::from_str(&signed_document("GOOD"))).unwrap();
    let v = verify_first(&doc, &RejectingCrypto).unwrap();
    assert!(!v.signature_valid());
    assert!(!v.is_valid());
    assert_eq!(v.references(), []);

    // A provider that authenticates but declines the DigestMethod is a hard error: a reference
    // that cannot be digested must never be silently treated as verified.
    assert!(verify_first(&doc, &NoDigestCrypto).is_err());
}

fn metadata_sig_xml(digest_val: &str, sig_val: &str, key_info: &str) -> String {
    format!(
        concat!(
            r#"<root><item Id="x">ok</item>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#,
            r#"<ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x">"##,
            r#"<ds:DigestMethod Algorithm="urn:dig"/>"#,
            r#"<ds:DigestValue>{digest_val}</ds:DigestValue>"#,
            r#"</ds:Reference>"#,
            r#"</ds:SignedInfo>"#,
            r#"<ds:SignatureValue>{sig_val}</ds:SignatureValue>"#,
            r#"{key_info}"#,
            r#"</ds:Signature></root>"#,
        ),
        digest_val = digest_val,
        sig_val = sig_val,
        key_info = key_info,
    )
}

#[test]
fn oversized_signature_metadata_leaves_fail_with_resource_limit_before_verify() {
    use core::cell::Cell;

    struct CountingCrypto(Cell<usize>);
    impl CryptoProvider for CountingCrypto {
        fn digest(&self, _alg: &str, data: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(fnv1a(data))
        }
        fn sign(&self, _alg: &str, data: &[u8]) -> Option<Vec<u8>> {
            self.0.set(self.0.get() + 1);
            Some(fnv1a(data))
        }
        fn verify(&self, _alg: &str, _data: &[u8], _sig: &[u8]) -> bool {
            self.0.set(self.0.get() + 1);
            true
        }
    }

    let huge_b64 = "A".repeat((1 << 20) + 4);
    let cases = [
        metadata_sig_xml(&huge_b64, "AAAA", ""),
        metadata_sig_xml("AAAA", &huge_b64, ""),
        metadata_sig_xml(
            "AAAA",
            "AAAA",
            &format!(
                "<ds:KeyInfo><ds:X509Data><ds:X509Certificate>{huge_b64}</ds:X509Certificate></ds:X509Data></ds:KeyInfo>"
            ),
        ),
        metadata_sig_xml(
            "AAAA",
            "AAAA",
            &format!("<ds:KeyInfo><ds:KeyName>{huge_b64}</ds:KeyName></ds:KeyInfo>"),
        ),
    ];

    let reader_opts = ReaderOptions::default()
        .with_max_text_len((1 << 21) + 64)
        .with_max_document_size((1 << 22) + 64);

    for xml in cases {
        let doc =
            Document::parse(StringEventReader::from_str_with_options(&xml, &reader_opts)).unwrap();
        let crypto = CountingCrypto(Cell::new(0));
        let err = verify_first(&doc, &crypto).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
        assert_eq!(crypto.0.get(), 0);
    }

    // Child elements inside binary metadata leaves must also be rejected before verification.
    for xml in [
        metadata_sig_xml("AA<bad/>AA", "AAAA", ""),
        metadata_sig_xml("AAAA", "AA<bad/>AA", ""),
        metadata_sig_xml(
            "AAAA",
            "AAAA",
            "<ds:KeyInfo><ds:X509Data><ds:X509Certificate>AA<bad/>AA</ds:X509Certificate></ds:X509Data></ds:KeyInfo>",
        ),
    ] {
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let crypto = CountingCrypto(Cell::new(0));
        let err = verify_first(&doc, &crypto).unwrap_err();
        assert_eq!(err.category(), ErrorCategory::InvalidInput, "{err}");
        assert_eq!(crypto.0.get(), 0);
    }

    // Pre-auth metadata bytes must be charged against operation_budget in verify_all_with_options.
    let cert_b64 = "A".repeat(4096);
    let budgeted_xml = metadata_sig_xml(
        "AAAA",
        "AAAA",
        &format!(
            "<ds:KeyInfo><ds:X509Data><ds:X509Certificate>{cert_b64}</ds:X509Certificate></ds:X509Data></ds:KeyInfo>"
        ),
    );
    let doc = Document::parse(StringEventReader::from_str(&budgeted_xml)).unwrap();
    let opts = VerificationOptions::new().with_operation_budget(TransformBudget::new(500));
    let err = dsig::verify_all_with_options(&doc, &opts).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
}

#[test]
fn signed_info_c14n11_xml_base_chain_is_bounded_before_verify() {
    use core::fmt::Write as _;

    let seg = "a/".repeat(250);
    // 2,200 ancestors * 500 bytes > 1 MiB of ancestor xml:base, collapsing via `../` on SignedInfo.
    let mut xml = String::new();
    let depth = 2200;
    for _ in 0..depth {
        let _ = write!(xml, r#"<w xml:base="{seg}">"#);
    }
    xml.push_str(concat!(
        r#"<item Id="x">ok</item>"#,
        r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#,
        r#"<ds:SignedInfo>"#,
        r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2006/12/xml-c14n11"/>"#,
        r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
        r##"<ds:Reference URI="#x">"##,
        r#"<ds:DigestMethod Algorithm="urn:dig"/>"#,
        r#"<ds:DigestValue>AAAA</ds:DigestValue>"#,
        r#"</ds:Reference>"#,
        r#"</ds:SignedInfo>"#,
        r#"<ds:SignatureValue>AAAA</ds:SignatureValue>"#,
        r#"</ds:Signature>"#,
    ));
    for _ in 0..depth {
        xml.push_str("</w>");
    }
    let reader_opts = ReaderOptions::default()
        .with_max_depth(depth + 64)
        .with_max_document_size(4 * (1 << 20));
    let doc =
        Document::parse(StringEventReader::from_str_with_options(&xml, &reader_opts)).unwrap();
    let err = dsig::verify_first(&doc).unwrap_err();
    assert_eq!(err.category(), ErrorCategory::ResourceLimit, "{err}");
}

#[test]
fn method_and_transform_elements_fail_closed_on_unrecognized_children() {
    let cases = [
        // CanonicalizationMethod: InclusiveNamespaces on inclusive C14N 1.0
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/TR/2001/REC-xml-c14n-20010315">"#,
            r#"<ec:InclusiveNamespaces xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#" PrefixList="p"/>"#,
            r#"</ds:CanonicalizationMethod>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // CanonicalizationMethod: unrecognized child on exclusive C14N
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#">"#,
            r#"<other:Param xmlns:other="urn:other"/>"#,
            r#"</ds:CanonicalizationMethod>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // DigestMethod: unrecognized child parameter
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"><ds:Param/></ds:DigestMethod><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // Transforms: non-ds:Transform child
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/><other:Extra xmlns:other="urn:other"/></ds:Transforms><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // Transform: InclusiveNamespaces on C14N 1.1
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2006/12/xml-c14n11"><ec:InclusiveNamespaces xmlns:ec="http://www.w3.org/2001/10/xml-exc-c14n#" PrefixList="p"/></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // Transform: child on enveloped-signature
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#enveloped-signature"><ds:Extra/></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
        // Transform: child on base64
        concat!(
            r#"<ds:CanonicalizationMethod Algorithm="http://www.w3.org/2001/10/xml-exc-c14n#"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms><ds:Transform Algorithm="http://www.w3.org/2000/09/xmldsig#base64"><ds:Extra/></ds:Transform></ds:Transforms><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
        ),
    ];

    for signed_info_body in cases {
        let xml = format!(
            concat!(
                r#"<root><item Id="x">ok</item>"#,
                r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#,
                r#"<ds:SignedInfo>{body}</ds:SignedInfo>"#,
                r#"<ds:SignatureValue>AAAA</ds:SignatureValue>"#,
                r#"</ds:Signature></root>"#,
            ),
            body = signed_info_body,
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let err = dsig::verify_first(&doc).unwrap_err();
        assert_eq!(
            err.category(),
            ErrorCategory::UnsupportedFeature,
            "expected UnsupportedFeature for {signed_info_body}, got {err}"
        );
    }
}

#[test]
fn unauthenticated_signed_info_metadata_and_transform_cap_are_enforced_before_crypto() {
    // 1. Over-long transform chain (> 32) must be rejected immediately during parsing before
    //    returning any CryptoRequest::Verify step.
    let transforms = format!(r#"<ds:Transform Algorithm="{C14N_1_0}"/>"#).repeat(33);
    let over_transforms_xml = format!(
        concat!(
            r#"<root><item Id="x">ok</item>"#,
            r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#,
            r#"<ds:SignedInfo>"#,
            r#"<ds:CanonicalizationMethod Algorithm="{c14n}"/>"#,
            r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
            r##"<ds:Reference URI="#x"><ds:Transforms>{transforms}</ds:Transforms>"##,
            r#"<ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"#,
            r#"</ds:SignedInfo><ds:SignatureValue>AAAA</ds:SignatureValue></ds:Signature></root>"#,
        ),
        c14n = C14N_1_0,
        transforms = transforms,
    );
    let doc = Document::parse(StringEventReader::from_str(&over_transforms_xml)).unwrap();
    let err = dsig::verify_first(&doc).expect_err("33 transforms must fail pre-auth before crypto");
    assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    assert!(
        err.to_string().contains("too many transforms"),
        "unexpected error: {err}"
    );

    // 2. Large unauthenticated SignedInfo descendants, long algorithm URI, and padded
    //    SignatureMethod whitespace must debit operation_budget before reaching crypto.
    let padding = " ".repeat(2048);
    let long_alg = format!("urn:{}", "a".repeat(2048));
    let many_nodes = "<extra/>".repeat(512);
    let cases = [
        format!(
            concat!(
                r#"<ds:CanonicalizationMethod Algorithm="{long_alg}"/>"#,
                r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
                r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
            ),
            long_alg = long_alg,
        ),
        format!(
            concat!(
                r#"<ds:CanonicalizationMethod Algorithm="{c14n}"/>"#,
                r#"<ds:SignatureMethod Algorithm="urn:sig">{padding}</ds:SignatureMethod>"#,
                r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
            ),
            c14n = C14N_1_0,
            padding = padding,
        ),
        format!(
            concat!(
                r#"<ds:CanonicalizationMethod Algorithm="{c14n}"/>"#,
                r#"<ds:SignatureMethod Algorithm="urn:sig"/>"#,
                r##"<ds:Reference URI="#x"><ds:DigestMethod Algorithm="urn:dig"/><ds:DigestValue>AAAA</ds:DigestValue></ds:Reference>"##,
                r#"<other:Noise xmlns:other="urn:noise">{many_nodes}</other:Noise>"#,
            ),
            c14n = C14N_1_0,
            many_nodes = many_nodes,
        ),
    ];
    let opts = VerificationOptions::new().with_operation_budget(TransformBudget::new(256));
    for signed_info_body in cases {
        let xml = format!(
            concat!(
                r#"<root><item Id="x">ok</item>"#,
                r#"<ds:Signature xmlns:ds="http://www.w3.org/2000/09/xmldsig#">"#,
                r#"<ds:SignedInfo>{body}</ds:SignedInfo>"#,
                r#"<ds:SignatureValue>AAAA</ds:SignatureValue>"#,
                r#"</ds:Signature></root>"#,
            ),
            body = signed_info_body,
        );
        let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();
        let err = dsig::verify_all_with_options(&doc, &opts)
            .expect_err("uncharged SignedInfo metadata must fail pre-auth before crypto");
        assert_eq!(err.category(), ErrorCategory::ResourceLimit);
    }
}

use crate::c14n_collected::CollectCanonicalization as _;
