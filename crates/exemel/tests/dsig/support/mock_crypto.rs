//! Strict deterministic mock crypto providers shared across DSIG integration tests.
//!
//! Every shared provider explicitly validates algorithm URIs and rejects unknown algorithms,
//! preventing silent algorithm-routing bugs from passing undetected.
#![expect(clippy::unwrap_used, reason = "test helpers")]

use crate::c14n_collected::CollectCanonicalization as _;
use crate::dsig_crypto::CryptoProvider;
use crate::dsig_real_crypto::{
    DIGEST_SHA1, DIGEST_SHA256, SIGNATURE_DSA_SHA1, SIGNATURE_HMAC_SHA1, SIGNATURE_RSA_SHA1,
    SIGNATURE_RSA_SHA256, sha256,
};
use crate::legacy_dom::{LegacyNavigator, LegacyNavigatorExt};
use crate::support::algorithms::SIGNATURE_ECDSA_SHA256;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use core::cell::RefCell;
use exemel::c14n::CanonicalizationEngine;
use exemel::c14n::CanonicalizationMode;
use exemel::dom::Document;
use exemel::dom::ElementHandle;
use exemel::dom::NavigatorExt;
use exemel::dom::NodeHandle;
use exemel::dsig::{
    CanonicalizationMethod, DigestMethod, SignReference, SignatureMethod, SigningOptions,
};
use exemel::stream::adapters::StringEventReader;
use sha1::{Digest as _, Sha1};

pub(crate) const SHA: &str = "http://example.test/digest";
pub(crate) const SIG: &str = "http://example.test/signature";

const ALLOWED_DIGEST_URIS: &[&str] = &[
    SHA,
    "urn:test:digest",
    "urn:test:dig",
    "urn:test-digest",
    "urn:dig",
    DIGEST_SHA1,
    DIGEST_SHA256,
];

const ALLOWED_SIGNATURE_URIS: &[&str] = &[
    SIG,
    "urn:test:signature",
    "urn:test:sig",
    "urn:test-signature",
    "urn:sig",
    SIGNATURE_HMAC_SHA1,
    SIGNATURE_DSA_SHA1,
    SIGNATURE_RSA_SHA1,
    SIGNATURE_RSA_SHA256,
    SIGNATURE_ECDSA_SHA256,
];

fn is_allowed_digest(algorithm: &str) -> bool {
    ALLOWED_DIGEST_URIS.contains(&algorithm)
}

fn is_allowed_signature(algorithm: &str) -> bool {
    ALLOWED_SIGNATURE_URIS.contains(&algorithm)
}

/// Strict deterministic FNV-1a provider that accepts only the explicit test and W3C algorithm
/// URIs registered in this harness, rejecting any unknown algorithm URI.
pub(crate) struct MockCrypto;

impl CryptoProvider for MockCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        is_allowed_digest(algorithm).then(|| fnv1a(data))
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        is_allowed_signature(algorithm).then(|| fnv1a(data))
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        is_allowed_signature(algorithm) && fnv1a(data) == signature
    }
}

/// Deterministic FNV-1a provider restricted to caller-specified digest and signature URIs.
pub(crate) struct StrictFnvCrypto<'a> {
    digests: &'a [&'a str],
    signatures: &'a [&'a str],
}

impl<'a> StrictFnvCrypto<'a> {
    pub(crate) const fn new(digests: &'a [&'a str], signatures: &'a [&'a str]) -> Self {
        Self {
            digests,
            signatures,
        }
    }
}

impl CryptoProvider for StrictFnvCrypto<'_> {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        self.digests.contains(&algorithm).then(|| fnv1a(data))
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        self.signatures.contains(&algorithm).then(|| fnv1a(data))
    }

    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        self.signatures.contains(&algorithm) && fnv1a(data) == signature
    }
}

/// Declines every digest and signature algorithm.
pub(crate) struct RejectingCrypto;

impl CryptoProvider for RejectingCrypto {
    fn digest(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn sign(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn verify(&self, _algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        false
    }
}

/// Accepts allowed signature algorithms but declines every digest algorithm.
pub(crate) struct NoDigestCrypto;

impl CryptoProvider for NoDigestCrypto {
    fn digest(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        is_allowed_signature(algorithm).then(|| fnv1a(data))
    }

    fn verify(&self, algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        is_allowed_signature(algorithm)
    }
}

/// Computes digests for allowed digest URIs, but fails signature verification.
pub(crate) struct RejectVerifyCrypto;

impl CryptoProvider for RejectVerifyCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        is_allowed_digest(algorithm).then(|| fnv1a(data))
    }

    fn sign(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn verify(&self, _algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        false
    }
}

/// Strict phase-2 test provider: accepts signature verification only for allowed signature URIs
/// (so reference dereferencing and transform chains execute), and answers allowed digest URIs
/// with either real SHA-1/SHA-256 or a configured constant byte vector for placeholder fixtures.
pub(crate) struct StrictAcceptingCrypto {
    constant_digest: Option<(u8, usize)>,
}

impl StrictAcceptingCrypto {
    /// Compute real SHA-1 (for `xmldsig#sha1`) and SHA-256 (for `xmlenc#sha256`) digests.
    pub(crate) const fn real_digests() -> Self {
        Self {
            constant_digest: None,
        }
    }

    /// Return `vec![byte; len]` for allowed digest URIs (for fixtures carrying placeholder digests).
    pub(crate) const fn with_constant_digest(byte: u8, len: usize) -> Self {
        Self {
            constant_digest: Some((byte, len)),
        }
    }
}

impl CryptoProvider for StrictAcceptingCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        match self.constant_digest {
            Some((byte, len)) => is_allowed_digest(algorithm).then(|| vec![byte; len]),
            None => match algorithm {
                DIGEST_SHA1 => Some(Sha1::digest(data).to_vec()),
                DIGEST_SHA256 => Some(sha256(data).to_vec()),
                _ => None,
            },
        }
    }

    fn sign(&self, algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        self.constant_digest
            .filter(|_| is_allowed_signature(algorithm))
            .map(|(byte, _)| vec![byte.wrapping_add(1)])
    }

    fn verify(&self, algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        is_allowed_signature(algorithm)
    }
}

/// Strict SHA-1 provider that records every canonicalized reference payload presented for
/// digesting and computes its real SHA-1 digest, rejecting unknown algorithm URIs.
#[derive(Default)]
pub(crate) struct CapturingSha1Crypto {
    seen: RefCell<Vec<Vec<u8>>>,
}

impl CapturingSha1Crypto {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn captured(&self) -> Vec<Vec<u8>> {
        self.seen.borrow().clone()
    }
}

impl CryptoProvider for CapturingSha1Crypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        if algorithm != DIGEST_SHA1 {
            return None;
        }
        self.seen.borrow_mut().push(data.to_vec());
        Some(Sha1::digest(data).to_vec())
    }

    fn sign(&self, _algorithm: &str, _data: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn verify(&self, algorithm: &str, _data: &[u8], _signature: &[u8]) -> bool {
        is_allowed_signature(algorithm)
    }
}

pub(crate) fn fnv1a(data: &[u8]) -> Vec<u8> {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h.to_be_bytes().to_vec()
}

/// A strict provider for the XML Signature 1.1 algorithm URIs used by the regression tests,
/// using real FIPS 180-4 SHA-256 for digests and rejecting all other algorithm URIs.
pub(crate) struct XmlDsig11MockCrypto;

impl CryptoProvider for XmlDsig11MockCrypto {
    fn digest(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == DIGEST_SHA256).then(|| sha256(data).to_vec())
    }
    fn sign(&self, algorithm: &str, data: &[u8]) -> Option<Vec<u8>> {
        (algorithm == SIGNATURE_ECDSA_SHA256).then(|| fnv1a(data))
    }
    fn verify(&self, algorithm: &str, data: &[u8], signature: &[u8]) -> bool {
        algorithm == SIGNATURE_ECDSA_SHA256 && fnv1a(data) == signature
    }
}

pub(crate) fn options(parent: NodeHandle) -> SigningOptions {
    SigningOptions::default()
        .with_canonicalization_method(CanonicalizationMethod::C14n10)
        .with_signature_method(SignatureMethod::from_uri(SIG))
        .with_references(vec![
            SignReference::new("", DigestMethod::from_uri(SHA)).with_enveloped(true),
        ])
        .with_signature_parent(parent)
}

pub(crate) fn resign_signature_value(sig_xml: &str) -> String {
    let sig_doc = Document::parse(StringEventReader::from_str(sig_xml)).unwrap();
    let sig = sig_doc
        .document_element_handle()
        .map(ElementHandle::as_node)
        .unwrap();
    let signed_info = sig_doc
        .child_elements(sig)
        .map(|element| element.as_node().handle())
        .find(|&n| sig_doc.local_name(n) == Some("SignedInfo"))
        .unwrap();
    let si_octets = (CanonicalizationEngine::builder()
        .mode(CanonicalizationMode::InclusiveXml10)
        .build())
    .collect_subtree(NavigatorExt::node(&sig_doc, signed_info).expect("retained source node"))
    .into_bytes();
    let replacement = STANDARD.encode(fnv1a(&si_octets));
    let start_tag = "<ds:SignatureValue>";
    let end_tag = "</ds:SignatureValue>";
    let start = sig_xml.find(start_tag).unwrap() + start_tag.len();
    let end = sig_xml.find(end_tag).unwrap();
    format!("{}{}{}", &sig_xml[..start], replacement, &sig_xml[end..])
}
