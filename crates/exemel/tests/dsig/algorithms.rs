//! Algorithm URIs and how they reach the crypto provider.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use crate::dsig_crypto::{CryptoProvider, sign, verify_first};
use crate::dsig_real_crypto::{HmacSha256Crypto, RsaSha256Crypto, SIGNATURE_HMAC_SHA256};
use crate::support::mock_crypto::{MockCrypto, fnv1a};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use core::cell::RefCell;
use core::error;
use core::str;
use exemel::ErrorCategory;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NodeHandle;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, KeyInfoReference, RetrievalMethod, SignReference,
    SignatureMethod, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;
use exemel::{Error, Position};

const GOOD_SIG: &str = "urn:test:sig-strong";

const GOOD_DIGEST: &str = "urn:test:dig-strong";

const WEAK_SIG: &str = "urn:test:sig-md5";

const WEAK_DIGEST: &str = "urn:test:dig-md5";

/// A provider that implements exactly one signature algorithm and one digest algorithm, and
/// declines every other URI — which is what a real provider does. It also records every call, so a
/// test can assert *which* algorithm reached *which* method rather than only that a verdict came
/// back.
#[derive(Default)]
struct Discriminating {
    calls: RefCell<Vec<(&'static str, String)>>,
}

impl Discriminating {
    fn calls(&self, method: &str) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .filter(|(m, _)| *m == method)
            .map(|(_, alg)| alg.clone())
            .collect()
    }
}

impl CryptoProvider for Discriminating {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        self.calls
            .borrow_mut()
            .push(("digest", algorithm.to_owned()));
        (algorithm == GOOD_DIGEST).then(|| fnv1a(data))
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        self.calls.borrow_mut().push(("sign", algorithm.to_owned()));
        (algorithm == GOOD_SIG).then(|| fnv1a(data))
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        self.calls
            .borrow_mut()
            .push(("verify", algorithm.to_owned()));
        algorithm == GOOD_SIG && fnv1a(data) == signature
    }
}

/// Accepts everything, so a signature can be *produced* over an algorithm the verifying provider
/// will later refuse. Modelling the attacker's side, not the verifier's.
struct Permissive;

impl CryptoProvider for Permissive {
    fn digest(&self, _algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        Some(fnv1a(data))
    }

    fn sign(&self, _algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        Some(fnv1a(data))
    }

    fn verify(&self, _algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        fnv1a(data) == signature
    }
}

fn options(sig_alg: &str, digest_alg: &str, parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(sig_alg))
        .with_references(vec![SignReference::new(
            "#x",
            DigestMethod::from_uri(digest_alg),
        )])
        .with_signature_parent(parent)
}

fn signed_document(sig_alg: &str, digest_alg: &str, crypto: &dyn CryptoProvider) -> String {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let sig = sign(
        &src,
        &options(
            sig_alg,
            digest_alg,
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        crypto,
    )
    .unwrap();
    format!(r#"<doc><data id="x">GOOD</data>{sig}</doc>"#)
}

#[test]
fn signature_method_the_provider_declines_does_not_verify() {
    // Signed by a provider that accepts anything, verified by one that implements only GOOD_SIG.
    let xml = signed_document(WEAK_SIG, GOOD_DIGEST, &Permissive);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    let crypto = Discriminating::default();
    let verdict = verify_first(&doc, &crypto).unwrap();

    assert!(
        !verdict.is_valid(),
        "a signature over an algorithm the provider refuses must not be valid"
    );
    assert_eq!(
        crypto.calls("verify"),
        vec![WEAK_SIG.to_owned()],
        "the refused algorithm must be the one offered to the provider"
    );
}

#[test]
fn digest_method_the_provider_declines_does_not_verify() {
    let xml = signed_document(GOOD_SIG, WEAK_DIGEST, &Permissive);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    let crypto = Discriminating::default();
    // A declined DigestMethod is reported as an error rather than as an invalid verdict -- the two
    // refusal paths differ in shape, but both fail closed, and this pins which is which.
    let outcome = verify_first(&doc, &crypto);
    match outcome {
        Err(e) => assert!(
            format!("{e}").contains("DigestMethod"),
            "the error must name the refused algorithm's role: {e}"
        ),
        Ok(v) => assert!(
            !v.is_valid(),
            "a reference digested with an algorithm the provider refuses must not be valid"
        ),
    }
    assert_eq!(crypto.calls("digest"), vec![WEAK_DIGEST.to_owned()]);
}

#[test]
fn signature_and_digest_uris_reach_the_methods_they_name() {
    // Both algorithms are ones the provider implements, so this round-trips -- and the recorded
    // calls pin the routing. Swapping the two URIs at the call sites leaves every other test in
    // the crate green, because every other double ignores its algorithm argument and answers
    // regardless.
    let xml = signed_document(GOOD_SIG, GOOD_DIGEST, &Permissive);
    let doc = Document::parse(StringEventReader::from_str(&xml)).unwrap();

    let crypto = Discriminating::default();
    let verdict = verify_first(&doc, &crypto).unwrap();
    assert!(verdict.is_valid(), "expected a valid verdict: {verdict:?}");

    assert_eq!(
        crypto.calls("verify"),
        vec![GOOD_SIG.to_owned()],
        "SignatureMethod must be the URI handed to verify()"
    );
    assert_eq!(
        crypto.calls("digest"),
        vec![GOOD_DIGEST.to_owned()],
        "DigestMethod must be the URI handed to digest()"
    );
}

#[test]
fn standard_digest_uris_reach_the_provider_unchanged() {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let parent = src
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    for method in [
        DigestMethod::Sha224,
        DigestMethod::Sha256,
        DigestMethod::Sha384,
        DigestMethod::Sha512,
    ] {
        let crypto = Discriminating::default();
        sign(&src, &options(GOOD_SIG, method.as_str(), parent), &crypto).unwrap_err();
        assert_eq!(crypto.calls("digest"), vec![method.as_str().to_owned()]);
    }
}

#[test]
fn signing_routes_the_same_two_uris_to_the_same_two_methods() {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();
    let crypto = Discriminating::default();
    let out = sign(
        &src,
        &options(
            GOOD_SIG,
            GOOD_DIGEST,
            src.document_element_handle()
                .map(ElementHandle::as_node)
                .unwrap(),
        ),
        &crypto,
    );
    assert!(out.is_ok(), "signing with implemented algorithms must work");

    assert_eq!(crypto.calls("sign"), vec![GOOD_SIG.to_owned()]);
    assert_eq!(crypto.calls("digest"), vec![GOOD_DIGEST.to_owned()]);
}

#[test]
fn signing_fails_when_the_provider_declines_the_requested_algorithm() {
    let src = Document::parse(StringEventReader::from_str(
        r#"<doc><data id="x">GOOD</data></doc>"#,
    ))
    .unwrap();

    let crypto = Discriminating::default();
    assert!(
        sign(
            &src,
            &options(
                WEAK_SIG,
                GOOD_DIGEST,
                src.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            ),
            &crypto
        )
        .is_err(),
        "a declined signature algorithm must not produce a signature"
    );

    let crypto = Discriminating::default();
    assert!(
        sign(
            &src,
            &options(
                GOOD_SIG,
                WEAK_DIGEST,
                src.document_element_handle()
                    .map(ElementHandle::as_node)
                    .unwrap()
            ),
            &crypto
        )
        .is_err(),
        "a declined digest algorithm must not produce a signature"
    );
}

#[test]
fn string_inputs_and_algorithm_uri_views_accept_owned_and_borrowed_values() {
    let digest = DigestMethod::from_uri(String::from(DigestMethod::Sha256.as_str()));
    let signature = SignatureMethod::from_uri(String::from("urn:signature"));
    assert_eq!(digest, DigestMethod::Sha256);
    assert_eq!(signature.as_ref(), "urn:signature");
    assert_eq!(digest.as_ref(), DigestMethod::Sha256.as_str());
    assert_eq!(
        CanonicalizationMethod::Exclusive.as_ref(),
        CanonicalizationMethod::Exclusive.as_str()
    );
    let retrieval =
        RetrievalMethod::new(String::from("#key")).with_type_uri(String::from("urn:format"));
    assert_eq!(retrieval.uri(), "#key");
    assert_eq!(retrieval.type_uri(), Some("urn:format"));
    assert_eq!(KeyInfoReference::new(String::from("#info")).uri(), "#info");
}

#[test]
fn rsa_sha256_adapter_matches_an_openssl_checked_signature() {
    // RSASSA-PKCS1-v1_5 SHA-256("abc"), independently checked with OpenSSL dgst -sha256.
    let expected_hex = concat!(
        "6c38d9c0a72f3e48853618426a32ce94f79536196703438886548fcdd3cafcce",
        "46f287b396d2a54b1f044dcf4f554e16b34c748d7726333b5e0e555f92566b4e",
        "125225981355b4585cbdb76b46974995ac04f4deaeb47baf4f08f632025804bd3",
        "3d95f4d092bd698b61f2c0b4e1f093bd6079a939c9fa634f639f30a6c30093c",
    );
    let expected: Vec<u8> = expected_hex
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    let crypto = RsaSha256Crypto::test_keypair();
    let algorithm = SignatureMethod::RsaSha256.as_str();
    assert_eq!(crypto.sign(algorithm, b"abc").unwrap(), expected);
    assert!(crypto.verify(algorithm, b"abc", &expected));
    assert!(!crypto.verify(algorithm, b"abd", &expected));
    assert!(!crypto.verify(SignatureMethod::EcdsaSha1.as_str(), b"abc", &expected));
    let mut corrupted = expected;
    corrupted[63] ^= 1;
    assert!(!crypto.verify(algorithm, b"abc", &corrupted));
}

#[test]
fn real_sha256_and_rsa_sha256_sign_verify_and_detect_tampering() {
    let source = r#"<doc><payload Id="p">authentic payload</payload></doc>"#;
    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::Exclusive)
        .with_signature_method(SignatureMethod::RsaSha256)
        .with_references(vec![
            SignReference::new("#p", DigestMethod::Sha256)
                .with_canonicalization_method(CanonicalizationMethod::Exclusive),
        ])
        .with_signature_parent(parent);
    let crypto = RsaSha256Crypto::test_keypair();
    let signature = sign(&doc, &opts, &crypto).unwrap();
    let signed_xml = source.replace("</doc>", &format!("{signature}</doc>"));

    let signed_doc = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();
    let verdict = verify_first(&signed_doc, &crypto).unwrap();
    assert!(verdict.signature_valid(), "real RSA-SHA256 must verify");
    assert!(verdict.references_valid(), "real SHA-256 digest must match");
    assert!(verdict.is_valid());

    // Tampering with signed payload invalidates the SHA-256 reference digest while SignedInfo
    // remains cryptographically intact.
    let tampered_payload = signed_xml.replace("authentic payload", "tampered payload");
    let tampered_doc = Document::parse(StringEventReader::from_str(&tampered_payload)).unwrap();
    let tampered_verdict = verify_first(&tampered_doc, &crypto).unwrap();
    assert!(tampered_verdict.signature_valid());
    assert!(!tampered_verdict.references_valid());
    assert!(!tampered_verdict.is_valid());

    // Flipping a single byte in <ds:SignatureValue> must fail RSA-SHA256 verification.
    let start_tag = "<ds:SignatureValue>";
    let end_tag = "</ds:SignatureValue>";
    let start = signed_xml.find(start_tag).unwrap() + start_tag.len();
    let end = signed_xml.find(end_tag).unwrap();
    let mut sig_bytes = Engine::decode(&STANDARD, &signed_xml[start..end]).unwrap();
    sig_bytes[0] ^= 0x01;
    let corrupted_b64 = Engine::encode(&STANDARD, &sig_bytes);
    let corrupted_xml = format!(
        "{}{}{}",
        &signed_xml[..start],
        corrupted_b64,
        &signed_xml[end..]
    );
    let corrupted_doc = Document::parse(StringEventReader::from_str(&corrupted_xml)).unwrap();
    let corrupted_verdict = verify_first(&corrupted_doc, &crypto).unwrap();
    assert!(
        !corrupted_verdict.signature_valid(),
        "corrupting one bit of RSA-SHA256 SignatureValue must fail verification"
    );
    assert!(!corrupted_verdict.is_valid());
}

#[test]
fn real_hmac_sha256_sign_verify_and_reject_wrong_key() {
    let source = r#"<doc><item Id="i">message</item></doc>"#;
    let doc = Document::parse(StringEventReader::from_str(source)).unwrap();
    let parent = doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let opts = SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIGNATURE_HMAC_SHA256))
        .with_references(vec![SignReference::new("#i", DigestMethod::Sha256)])
        .with_signature_parent(parent);
    let signer = HmacSha256Crypto::new(b"hmac-sha256-test-secret");
    let signature = sign(&doc, &opts, &signer).unwrap();
    let signed_xml = source.replace("</doc>", &format!("{signature}</doc>"));
    let signed_doc = Document::parse(StringEventReader::from_str(&signed_xml)).unwrap();

    assert!(verify_first(&signed_doc, &signer).unwrap().is_valid());
    let wrong_key = HmacSha256Crypto::new(b"different-secret");
    let failed = verify_first(&signed_doc, &wrong_key).unwrap();
    assert!(!failed.signature_valid());
    assert!(!failed.is_valid());
}

#[test]
fn shared_mock_crypto_rejects_unknown_algorithm_uris() {
    assert!(MockCrypto.digest("urn:unknown:digest", b"data").is_none());
    assert!(MockCrypto.sign("urn:unknown:sig", b"data").is_none());
    assert!(!MockCrypto.verify("urn:unknown:sig", b"data", &fnv1a(b"data")));
}

#[test]
fn canonicalization_uris_return_canonical_errors_and_propagate() {
    fn canonical_error<E: error::Error + Send + Sync>() {}
    fn convert(uri: &str) -> Result<&'static str, Error> {
        let method = CanonicalizationMethod::try_from(uri)?;
        Ok(method.as_str())
    }
    canonical_error::<<CanonicalizationMethod as TryFrom<&str>>::Error>();
    for (uri, expected) in [
        (
            "http://www.w3.org/TR/2001/REC-xml-c14n-20010315",
            CanonicalizationMethod::C14n10,
        ),
        (
            "http://www.w3.org/TR/2001/REC-xml-c14n-20010315#WithComments",
            CanonicalizationMethod::C14n10Comments,
        ),
        (
            "http://www.w3.org/2006/12/xml-c14n11",
            CanonicalizationMethod::C14n11,
        ),
        (
            "http://www.w3.org/2006/12/xml-c14n11#WithComments",
            CanonicalizationMethod::C14n11Comments,
        ),
        (
            "http://www.w3.org/2001/10/xml-exc-c14n#",
            CanonicalizationMethod::Exclusive,
        ),
        (
            "http://www.w3.org/2001/10/xml-exc-c14n#WithComments",
            CanonicalizationMethod::ExclusiveComments,
        ),
    ] {
        assert_eq!(CanonicalizationMethod::try_from(uri).unwrap(), expected);
        assert_eq!(convert(uri).unwrap(), uri);
        assert_eq!(expected.as_str(), uri);
    }
    let error = convert("urn:unsupported").unwrap_err();
    assert_eq!(error.category(), ErrorCategory::UnsupportedFeature);
    assert_eq!(
        error.context(),
        Some("unsupported canonicalization algorithm")
    );
    assert_eq!(error.position(), Position::START);
}

#[cfg(feature = "dsig")]
#[test]
fn canonicalization_algorithm_choices_round_trip() {
    use exemel::c14n::CanonicalizationMode;
    use exemel::dsig::CanonicalizationMethod;
    for mode in [
        CanonicalizationMode::InclusiveXml10,
        CanonicalizationMode::InclusiveXml11,
        CanonicalizationMode::Exclusive,
    ] {
        assert!(!CanonicalizationMethod::from_mode(mode).comments());
        for comments in [false, true] {
            let method = CanonicalizationMethod::from_mode(mode).with_comments(comments);
            assert_eq!(method.mode(), mode);
            assert_eq!(method.comments(), comments);
            let toggled = method.with_comments(!comments);
            assert_eq!(toggled.mode(), mode);
            assert_eq!(toggled.comments(), !comments);
            assert_eq!(
                CanonicalizationMethod::try_from(method.as_str()).unwrap(),
                method
            );
        }
    }
}

#[test]
fn algorithm_enums_display_their_canonical_uris() {
    for method in [
        CanonicalizationMethod::C14n10,
        CanonicalizationMethod::C14n10Comments,
        CanonicalizationMethod::C14n11,
        CanonicalizationMethod::C14n11Comments,
        CanonicalizationMethod::Exclusive,
        CanonicalizationMethod::ExclusiveComments,
    ] {
        assert_eq!(method.to_string(), method.as_str());
    }
    for method in [
        DigestMethod::Sha256,
        DigestMethod::Sha384,
        DigestMethod::Sha512,
        DigestMethod::from_uri("urn:custom:digest"),
    ] {
        assert_eq!(method.to_string(), method.as_str());
    }
    for method in [
        SignatureMethod::RsaSha256,
        SignatureMethod::RsaSha512,
        SignatureMethod::EcdsaSha256,
        SignatureMethod::from_uri("urn:custom:signature"),
    ] {
        assert_eq!(method.to_string(), method.as_str());
    }
}
